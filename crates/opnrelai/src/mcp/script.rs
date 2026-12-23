//! The inside of code mode: runs one Starlark script, in a process of its own.
//!
//! Starlark cannot reach files or the network, and has limits on time and memory. But a script can
//! still crash the interpreter, for example with very deep nesting. So the gateway starts itself
//! again for every script, without any secrets, and talks to it in lines of JSON.
use super::Object;
use allocative::Allocative;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use starlark::{
    any::ProvidesStaticType,
    environment::{Globals, GlobalsBuilder, LibraryExtension, Module},
    eval::{Arguments, Evaluator},
    starlark_module, starlark_simple_value,
    syntax::{AstModule, Dialect},
    values::{
        Heap, NoSerialize, StarlarkValue, Value, ValueLike, dict::DictRef, list::UnpackList, none::NoneOr,
        starlark_value, structs::AllocStruct, tuple::UnpackTuple,
    },
};
use std::{
    cell::RefCell,
    fmt,
    io::{BufRead, Write, stdin, stdout},
    sync::LazyLock,
};

/// The argument that makes the binary run a script.
pub const COMMAND: &str = "run-script";

const MAX_HEAP: usize = 64 << 20;
/// For what the interpreter does not count itself.
const MAX_MEMORY: u64 = 256 << 20;
const MAX_CPU_SECONDS: u64 = 10;
const MAX_PRINTED: usize = 20_000;

/// Words that cannot be names.
const RESERVED: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except",
    "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "load", "nonlocal", "not", "or", "pass",
    "raise", "return", "try", "while", "with", "yield", "True", "False", "None", "result",
];

#[derive(Serialize, Deserialize)]
pub struct Job {
    pub code: String,
    pub servers: Vec<JobServer>,
}

#[derive(Serialize, Deserialize)]
pub struct JobServer {
    pub name: String,
    pub tools: Vec<JobTool>,
}

#[derive(Serialize, Deserialize)]
pub struct JobTool {
    pub name: String,
    /// In the order that unnamed arguments fill them.
    pub params: Vec<String>,
    pub required: usize,
}

/// A call to a tool, by its place in the job.
#[derive(Serialize, Deserialize)]
pub struct Ask {
    pub server: usize,
    pub tool: usize,
    pub arguments: Object,
}

#[derive(Serialize, Deserialize)]
pub struct Outcome {
    pub ok: bool,
    /// What the tool returned, or what went wrong.
    pub value: Json,
}

#[derive(Serialize, Deserialize)]
pub enum Say {
    /// Run these at the same time and answer with a list of `Outcome`.
    Call(Vec<Ask>),
    Done(Done),
}

#[derive(Serialize, Deserialize)]
pub struct Done {
    pub result: Json,
    pub printed: String,
    pub error: Option<String>,
}

pub fn is_identifier(name: &str) -> bool {
    !RESERVED.contains(&name)
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Whether a server of this name would hide something built in.
pub fn is_builtin(name: &str) -> bool {
    GLOBALS.names().any(|n| n.as_str() == name)
}

/// The whole life of a script's process.
pub fn run() -> anyhow::Result<()> {
    use rustix::process::{Resource, Rlimit, setrlimit};
    for (what, limit) in [(Resource::As, MAX_MEMORY), (Resource::Cpu, MAX_CPU_SECONDS), (Resource::Core, 0)] {
        setrlimit(what, Rlimit { current: Some(limit), maximum: Some(limit) })?;
    }
    let mut line = String::new();
    stdin().lock().read_line(&mut line)?;
    let done = evaluate(serde_json::from_str(&line)?, &|asks| {
        say(&Say::Call(asks))?;
        let mut line = String::new();
        stdin().lock().read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    });
    say(&Say::Done(done))
}

fn say(what: &Say) -> anyhow::Result<()> {
    let mut out = stdout().lock();
    serde_json::to_writer(&mut out, what)?;
    out.write_all(b"\n")?;
    Ok(out.flush()?)
}

type Caller<'a> = &'a dyn Fn(Vec<Ask>) -> anyhow::Result<Vec<Outcome>>;

/// What built-in functions can get at.
#[derive(ProvidesStaticType)]
struct Host<'a> {
    call: Caller<'a>,
}

#[derive(Default)]
struct Printed(RefCell<String>);

impl starlark::PrintHandler for Printed {
    fn println(&self, text: &str) -> starlark::Result<()> {
        let mut all = self.0.borrow_mut();
        if all.len() < MAX_PRINTED {
            all.extend(text.chars().take(MAX_PRINTED));
            all.push('\n');
            if all.len() >= MAX_PRINTED {
                all.push_str("(the rest is left out)\n");
            }
        }
        Ok(())
    }
}

fn evaluate(job: Job, call: Caller) -> Done {
    let dialect = Dialect { enable_f_strings: true, enable_load: false, ..Dialect::Extended };
    let parse = |code: String| AstModule::parse("script", code, &dialect);
    let failed = |e: starlark::Error, printed: String| {
        let text = e.to_string();
        let error = match hint(&text) {
            Some(h) => format!("{}\n\nHint: {h}", text.trim_end()),
            None => text.trim_end().into(),
        };
        Done { result: Json::Null, printed, error: Some(error) }
    };
    // The interpreter only takes `return` inside a function, while scripts often end with one.
    let has_block_text = job.code.contains("\"\"\"") || job.code.contains("'''");
    let ast = match parse(job.code.clone()) {
        Ok(ast) => ast,
        // Indenting would change text that spans lines.
        Err(e) if has_block_text || !e.to_string().contains("`return`") => return failed(e, String::new()),
        Err(e) => match parse(in_function(&job.code)) {
            Ok(ast) => ast,
            Err(_) => return failed(e, String::new()),
        },
    };
    let (printed, host) = (Printed::default(), Host { call });
    let ran = Module::with_temp_heap(|module| {
        let heap = module.heap();
        for (s, server) in job.servers.into_iter().enumerate() {
            let label = server.name.clone();
            let tools = server.tools.into_iter().enumerate().map(|(t, tool)| {
                let label = format!("{label}.{}", tool.name);
                let JobTool { name, params, required } = tool;
                (name, ToolFn { server: s, tool: t, label, params, required })
            });
            module.set(&server.name, heap.alloc(AllocStruct(tools.collect::<Vec<_>>())));
        }
        let mut eval = Evaluator::new(&module);
        eval.extra = Some(&host);
        eval.set_print_handler(&printed);
        eval.set_max_heap_size(MAX_HEAP)?;
        let last = eval.eval_module(ast, &GLOBALS)?;
        let value = module.get("result").unwrap_or(last);
        Ok(value.to_json_value().unwrap_or_else(|_| value.to_str().into()))
    });
    let printed = printed.0.into_inner();
    match ran {
        Ok(result) => Done { result, printed, error: None },
        Err(e) => failed(e, printed),
    }
}

fn in_function(code: &str) -> String {
    let mut out = String::from("def script():\n");
    for line in code.lines() {
        out.extend(["    ", line, "\n"]);
    }
    out + "result = script()\n"
}

/// What to write instead, for the Python that models try most.
fn hint(error: &str) -> Option<&'static str> {
    let has = |parts: &[&str]| parts.iter().all(|p| error.contains(p));
    Some(if has(&["keyword `try`"]) || has(&["keyword `except`"]) {
        "Starlark has no try. Use try_call(server.tool, name=value), which returns {\"ok\", \"value\", \"error\"}"
    } else if has(&["keyword `while`"]) {
        "Starlark has no while. Use `for i in range(1000):` with `break`"
    } else if has(&["keyword `import`"]) || has(&["keyword `from`"]) {
        "Nothing can be imported. json, sum, round and similar are already there"
    } else if has(&["keyword `is`"]) {
        "Use == and != instead of `is`"
    } else if has(&["keyword `raise`"]) || has(&["keyword `assert`"]) {
        "Use fail(\"message\")"
    } else if has(&["keyword `class`"]) {
        "Use a dict, or struct(a=1)"
    } else if has(&["keyword `async`"]) || has(&["keyword `await`"]) {
        "Tools return their value directly. Use parallel([(server.tool, {\"name\": value})]) to run several at once"
    } else if has(&["f-string", "`:`"]) || has(&["symbol ':'", "f-string"]) {
        "f-strings take no format after a colon. Use round(x, 2) and str()"
    } else if has(&["keyword 'for'"]) {
        "Write a list, such as sum([x for x in xs]). There are no generators"
    } else if has(&["not associative"]) {
        "Write `a < b and b < c`"
    } else if has(&["symbol '**'"]) {
        "Use pow(a, b) for powers, and a | b to merge dicts"
    } else if has(&["(iter)", "`string`"]) {
        "Use text.elems() to go through characters"
    } else if has(&["`return`", "outside"]) {
        "Set `result = value` instead"
    } else {
        return None;
    })
}

#[derive(Debug, ProvidesStaticType, NoSerialize, Allocative)]
struct ToolFn {
    server: usize,
    tool: usize,
    label: String,
    params: Vec<String>,
    required: usize,
}
starlark_simple_value!(ToolFn);

impl fmt::Display for ToolFn {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "<tool {}>", self.label)
    }
}

impl ToolFn {
    fn ask<'v>(
        &self,
        unnamed: impl IntoIterator<Item = Value<'v>>,
        named: impl IntoIterator<Item = (String, Value<'v>)>,
    ) -> anyhow::Result<Ask> {
        let mut arguments = Object::new();
        for (i, value) in unnamed.into_iter().enumerate() {
            let Some(name) = self.params.get(i) else {
                anyhow::bail!("{} takes at most {} arguments", self.label, self.params.len());
            };
            arguments.insert(name.clone(), value.to_json_value()?);
        }
        for (name, value) in named {
            if arguments.insert(name.clone(), value.to_json_value()?).is_some() {
                anyhow::bail!("{} got `{name}` twice", self.label);
            }
        }
        // None is how signatures show that an argument was left out. Servers may not take a null.
        let optional = self.params.get(self.required..).unwrap_or_default();
        arguments.retain(|name, value| !(value.is_null() && optional.contains(name)));
        Ok(Ask { server: self.server, tool: self.tool, arguments })
    }
}

#[starlark_value(type = "tool")]
impl<'v> StarlarkValue<'v> for ToolFn {
    fn invoke(
        &self,
        _me: Value<'v>,
        args: &Arguments<'v, '_>,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> starlark::Result<Value<'v>> {
        let heap = eval.heap();
        let named = args.names_map()?;
        let named = named.iter().map(|(k, v)| (k.as_str().to_owned(), *v));
        let ask = self.ask(args.positions(heap)?.collect::<Vec<_>>(), named)?;
        let outcome = call(eval, vec![ask])?.remove(0);
        if !outcome.ok {
            let why = outcome.value.as_str().unwrap_or("it failed").to_owned();
            return Err(starlark::Error::new_other(anyhow::anyhow!("{} failed: {why}", self.label)));
        }
        Ok(heap.alloc(outcome.value))
    }
}

fn call(eval: &Evaluator, asks: Vec<Ask>) -> anyhow::Result<Vec<Outcome>> {
    let host = eval.extra.and_then(|e| e.downcast_ref::<Host>()).expect("set before the script starts");
    let expected = asks.len();
    let outcomes = (host.call)(asks)?;
    anyhow::ensure!(outcomes.len() == expected, "an answer is missing");
    Ok(outcomes)
}

fn tool<'v>(value: Value<'v>) -> anyhow::Result<&'v ToolFn> {
    value.downcast_ref::<ToolFn>().ok_or_else(|| {
        anyhow::anyhow!("expected a tool without calling it, such as server.tool, but got {}", value.get_type())
    })
}

/// The same shape for both functions that report failures instead of stopping.
fn report(o: Outcome) -> Json {
    let (value, error) = if o.ok { (o.value, Json::Null) } else { (Json::Null, o.value) };
    serde_json::json!({ "ok": o.ok, "value": value, "error": error })
}

fn pairs<'v>(dict: &DictRef<'v>) -> anyhow::Result<Vec<(String, Value<'v>)>> {
    let name = |k: Value| k.unpack_str().map(str::to_owned).ok_or_else(|| anyhow::anyhow!("names must be strings"));
    dict.iter().map(|(k, v)| Ok((name(k)?, v))).collect()
}

#[starlark_module]
fn functions(builder: &mut GlobalsBuilder) {
    fn try_call<'v>(
        #[starlark(args)] args: UnpackTuple<Value<'v>>,
        #[starlark(kwargs)] kwargs: DictRef<'v>,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<Value<'v>> {
        let mut unnamed = args.items.into_iter();
        let Some(first) = unnamed.next() else { anyhow::bail!("try_call needs a tool") };
        let ask = tool(first)?.ask(unnamed, pairs(&kwargs)?)?;
        let outcome = call(eval, vec![ask])?.remove(0);
        Ok(eval.heap().alloc(report(outcome)))
    }

    fn parallel<'v>(
        #[starlark(require = pos)] calls: UnpackList<Value<'v>>,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> starlark::Result<Value<'v>> {
        let heap = eval.heap();
        let mut asks = Vec::new();
        for c in calls.items {
            let parts: Vec<Value> = c.iterate(heap)?.collect();
            let named = match parts.get(1) {
                Some(d) => {
                    let d = DictRef::from_value(*d)
                        .ok_or_else(|| anyhow::anyhow!("each call is (server.tool, {{\"name\": value}})"))?;
                    pairs(&d)?
                }
                None => vec![],
            };
            let first = parts.first().ok_or_else(|| anyhow::anyhow!("a call is empty"))?;
            asks.push(tool(*first)?.ask([], named)?);
        }
        if asks.is_empty() {
            return Ok(heap.alloc(Json::Array(vec![])));
        }
        let all: Vec<Json> = call(eval, asks)?.into_iter().map(report).collect();
        Ok(heap.alloc(Json::Array(all)))
    }

    fn sum<'v>(
        #[starlark(require = pos)] items: Value<'v>,
        #[starlark(default = 0)] start: i32,
        heap: Heap<'v>,
    ) -> starlark::Result<Value<'v>> {
        let mut total = heap.alloc(start);
        for item in items.iterate(heap)? {
            total = total.add(item, heap)?;
        }
        Ok(total)
    }

    fn round<'v>(
        #[starlark(require = pos)] number: Value<'v>,
        #[starlark(default = NoneOr::None)] ndigits: NoneOr<i32>,
        heap: Heap<'v>,
    ) -> anyhow::Result<Value<'v>> {
        let Some(x) = number.downcast_ref::<starlark::values::float::StarlarkFloat>() else {
            anyhow::ensure!(number.get_type() == "int", "round takes a number, not {}", number.get_type());
            return Ok(number);
        };
        Ok(match ndigits {
            NoneOr::None => heap.alloc(serde_json::json!(x.0.round_ties_even() as i64)),
            NoneOr::Other(n) => heap.alloc(format!("{:.*}", n.clamp(0, 15) as usize, x.0).parse::<f64>()?),
        })
    }

    fn pow<'v>(
        #[starlark(require = pos)] base: Value<'v>,
        #[starlark(require = pos)] exponent: Value<'v>,
        heap: Heap<'v>,
    ) -> anyhow::Result<Value<'v>> {
        let (b, e) = (base.to_json_value()?, exponent.to_json_value()?);
        if let (Some(b), Some(e)) = (b.as_i64(), e.as_u64()) {
            let whole = u32::try_from(e).ok().and_then(|e| b.checked_pow(e));
            return whole.map(|n| heap.alloc(Json::from(n))).ok_or_else(|| anyhow::anyhow!("the result is too big"));
        }
        let (Some(b), Some(e)) = (b.as_f64(), e.as_f64()) else { anyhow::bail!("pow takes two numbers") };
        Ok(heap.alloc(b.powf(e)))
    }
}

#[starlark_module]
fn json(builder: &mut GlobalsBuilder) {
    fn loads<'v>(#[starlark(require = pos)] text: &str, heap: Heap<'v>) -> anyhow::Result<Value<'v>> {
        Ok(heap.alloc(serde_json::from_str::<Json>(text)?))
    }
    fn decode<'v>(#[starlark(require = pos)] text: &str, heap: Heap<'v>) -> anyhow::Result<Value<'v>> {
        Ok(heap.alloc(serde_json::from_str::<Json>(text)?))
    }
    fn dumps<'v>(
        #[starlark(require = pos)] value: Value<'v>,
        #[starlark(default = NoneOr::None)] indent: NoneOr<i32>,
    ) -> anyhow::Result<String> {
        let v = value.to_json_value()?;
        Ok(if matches!(indent, NoneOr::None) { v.to_string() } else { serde_json::to_string_pretty(&v)? })
    }
    fn encode<'v>(#[starlark(require = pos)] value: Value<'v>) -> anyhow::Result<String> {
        Ok(value.to_json_value()?.to_string())
    }
}

static GLOBALS: LazyLock<Globals> = LazyLock::new(|| {
    use LibraryExtension::*;
    GlobalsBuilder::extended_by(&[Print, SetType, StructType, Typing, Map, Filter])
        .with(functions)
        .with_namespace("json", json)
        .build()
});

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A server with one tool that returns its arguments and fails when told to.
    fn run(code: &str) -> Done {
        let tool = JobTool { name: "echo".into(), params: vec!["a".into(), "b".into()], required: 1 };
        let servers = vec![JobServer { name: "s".into(), tools: vec![tool] }];
        evaluate(Job { code: code.into(), servers }, &|asks| {
            let one = |a: Ask| match a.arguments.get("fail") {
                Some(why) => Outcome { ok: false, value: why.clone() },
                None => Outcome { ok: true, value: a.arguments.into() },
            };
            Ok(asks.into_iter().map(one).collect())
        })
    }

    #[track_caller]
    fn gives(code: &str, want: Json) {
        let done = run(code);
        assert_eq!((done.result, done.error), (want, None), "{code}");
    }

    #[test]
    fn values_come_back_however_a_script_ends() {
        gives("1 + 1", json!(2));
        gives("result = {'a': [1, 2.5, None, True]}\nprint('x')", json!({ "a": [1, 2.5, null, true] }));
        gives("x = [i for i in range(3)]\nif len(x) > 2:\n    return x\nreturn None", json!([0, 1, 2]));
        gives("for i in range(5):\n  if i == 3:\n    return i", json!(3));
        gives("def f(x):\n    return x * 2\nf(4)", json!(8));
        gives("t = '''a\n  b'''\nresult = t", json!("a\n  b"));
        assert_eq!(run("print('hi', 1)").printed, "hi 1\n");
        assert!(run("print('x' * 100000)\nprint('y')").printed.len() < MAX_PRINTED + 100);
    }

    #[test]
    fn tools_take_arguments_like_functions_do() {
        gives("s.echo(1, b='x')", json!({ "a": 1, "b": "x" }));
        gives("s.echo(a=1, b=None)", json!({ "a": 1 }));
        gives("s.echo(a=None)", json!({ "a": null }));
        gives("s.echo(**{'per-page': 5})", json!({ "per-page": 5 }));
        gives("s.echo(1)['a'] + 1", json!(2));
        for (code, why) in [
            ("s.echo(1, 2, 3)", "at most 2"),
            ("s.echo(1, a=2)", "twice"),
            ("s.other()", "other"),
            ("s.echo(fail='no such issue')", "s.echo failed: no such issue"),
            ("try_call(s.echo(1))", "without calling it"),
        ] {
            let error = run(code).error.unwrap();
            assert!(error.contains(why), "{code}: {error}");
        }
        gives("try_call(s.echo, fail='no')", json!({ "ok": false, "value": null, "error": "no" }));
        gives(
            "[r['value'] or r['error'] for r in parallel([(s.echo, {'a': 1}), (s.echo, {'fail': 'no'})])]",
            json!([{ "a": 1 }, "no"]),
        );
        gives("parallel([])", json!([]));
    }

    #[test]
    fn has_what_models_expect_from_python() {
        gives("sum([1, 2.5])", json!(3.5));
        gives("[round(2.5), round(1.256, 2), round(7)]", json!([2, 1.26, 7]));
        gives("[pow(2, 10), pow(4, 0.5)]", json!([1024, 2.0]));
        gives("json.loads(json.dumps({'a': [1]}))['a']", json!([1]));
        gives("[isinstance('a', str), isinstance(1, str)]", json!([true, false]));
        gives("sorted({'b': 1, 'a': 2}.items(), key=lambda x: x[1])[0][0]", json!("b"));
        gives("len(set([1, 1, 2]))", json!(2));
        gives("{'a': 1} | {'b': 2}", json!({ "a": 1, "b": 2 }));
        gives("d = {'n': 3}\nf\"{d['n']} left\"", json!("3 left"));
    }

    #[test]
    fn python_that_does_not_work_says_what_does() {
        for (code, hint) in [
            ("try:\n  x = 1\nexcept Exception:\n  x = 2", "try_call"),
            ("while True:\n  pass", "range("),
            ("import json", "already there"),
            ("x = None\nx is None", "=="),
            ("raise ValueError('x')", "fail("),
            ("class A:\n  pass", "struct"),
            ("await s.echo(1)", "parallel"),
            ("f'{1.5:.2f}'", "round"),
            ("sum(x for x in [1])", "list"),
            ("1 < 2 < 3", "and"),
            ("2 ** 3", "pow"),
            ("[c for c in 'ab']", "elems"),
            ("x = '''a'''\nreturn x", "result ="),
        ] {
            let error = run(code).error.unwrap();
            assert!(error.split_once("Hint: ").is_some_and(|(_, h)| h.contains(hint)), "{code}: {error}");
        }
    }

    #[test]
    fn knows_which_names_can_be_used() {
        assert!(is_identifier("get_issue2") && is_identifier("_a"));
        assert!(["2fa", "a-b", "", "import", "from", "é"].iter().all(|n| !is_identifier(n)));
        assert!(is_builtin("json") && is_builtin("len") && !is_builtin("github"));
    }
}
