//! Code mode. A client sees four tools instead of everything a server has: three to look up what
//! there is, and one that runs a script which calls it. Definitions and results in between then
//! stay out of the model's context. The four are named as in Bifrost, so prompts work with both.
use super::{
    Object, Server, Tool,
    script::{Ask, COMMAND, Done, Job, JobServer, JobTool, Outcome, Say, is_builtin, is_identifier},
    serve::Visit,
    upstream::Reply,
};
use crate::{
    logs::Entry,
    record::Capture,
    relay::{Log, describe_headers},
    snapshot::Api,
};
use anyhow::{Context, Result};
use bytes::Bytes;
use futures_util::{StreamExt, stream};
use http::StatusCode;
use serde_json::{Value, json};
use std::{
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::Semaphore,
};
use uuid::Uuid;

const LIST: &str = "listToolFiles";
const READ: &str = "readToolFile";
const DOCS: &str = "getToolDocs";
const RUN: &str = "executeToolCode";

const MAX_TIME: Duration = Duration::from_secs(120);
const MAX_CALLS: usize = 200;
const AT_ONCE: usize = 10;
/// Keeps what a script says to us within reason, and what it answers to the model.
const MAX_LINE: u64 = 16 << 20;
const MAX_ANSWER: usize = 100_000;
/// Scripts on this node at the same time. Others wait.
static SLOTS: Semaphore = Semaphore::const_new(16);

/// A server as scripts see it: its name and those of its tools made fit for code.
struct Module {
    name: String,
    server: Arc<Server>,
    tools: Vec<(String, usize)>,
}

impl Module {
    fn tools(&self) -> impl Iterator<Item = (&str, &Tool)> {
        self.tools.iter().map(|(name, i)| (name.as_str(), &self.server.tools[*i]))
    }

    fn size(&self) -> String {
        if self.tools.len() == 1 { "1 tool".into() } else { format!("{} tools", self.tools.len()) }
    }
}

/// Server names have no underscores, so an underscore in front cannot clash with another server.
fn module_name(server: &str) -> String {
    let name = server.replace('-', "_");
    if is_identifier(&name) && !is_builtin(&name) { name } else { format!("_{name}") }
}

fn function_names(names: impl IntoIterator<Item = (usize, String)>) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for (i, raw) in names {
        let mut name: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        if !is_identifier(&name) {
            name.insert(0, '_');
        }
        let first = name.clone();
        let mut n = 2;
        while out.iter().any(|(taken, _)| *taken == name) {
            name = format!("{first}_{n}");
            n += 1;
        }
        out.push((name, i));
    }
    out
}

/// Arguments in the order they are shown: the required ones first. The number says how many.
fn params(schema: &Value) -> (Vec<(&String, &Value)>, usize) {
    let required = |name: &str| schema["required"].as_array().is_some_and(|r| r.iter().any(|x| x == name));
    let all = schema["properties"].as_object();
    let (mut needed, rest): (Vec<_>, Vec<_>) = all.into_iter().flatten().partition(|(name, _)| required(name));
    let count = needed.len();
    needed.extend(rest);
    (needed, count)
}

/// A JSON schema as a short type. `depth` is how many levels of fields to show.
fn kind(schema: &Value, root: &Value, depth: usize) -> String {
    let join = |list: Vec<String>| {
        let mut seen: Vec<String> = Vec::new();
        list.into_iter().for_each(|k| {
            if !seen.contains(&k) {
                seen.push(k)
            }
        });
        if seen.is_empty() || seen.len() > 12 { "any".to_owned() } else { seen.join(" | ") }
    };
    if let Some(path) = schema["$ref"].as_str().and_then(|r| r.strip_prefix('#')) {
        // A definition can contain itself, so following one uses up a level.
        return match root.pointer(path) {
            Some(found) if depth > 0 => kind(found, root, depth - 1),
            _ => "any".into(),
        };
    }
    if let Some(values) = schema["enum"].as_array() {
        return join(values.iter().map(Value::to_string).collect());
    }
    if let Some(value) = schema.get("const") {
        return value.to_string();
    }
    if let Some(options) = schema["anyOf"].as_array().or(schema["oneOf"].as_array()) {
        return join(options.iter().map(|o| kind(o, root, depth)).collect());
    }
    if let Some(types) = schema["type"].as_array() {
        let one = |t: &Value| {
            let mut s = schema.clone();
            s["type"] = t.clone();
            kind(&s, root, depth)
        };
        return join(types.iter().map(one).collect());
    }
    match schema["type"].as_str() {
        Some("string") => "str".into(),
        Some("integer") => "int".into(),
        Some("number") => "float".into(),
        Some("boolean") => "bool".into(),
        Some("null") => "None".into(),
        Some("array") => match schema.get("items") {
            Some(items) => format!("list[{}]", kind(items, root, depth)),
            None => "list".into(),
        },
        Some("object") => {
            let (fields, needed) = params(schema);
            if depth == 0 || fields.is_empty() || fields.len() > 40 {
                return "dict".into();
            }
            let field = |(i, (name, s)): (usize, (&String, &Value))| {
                format!("{name}{}: {}", if i < needed { "" } else { "?" }, kind(s, root, depth - 1))
            };
            format!("{{{}}}", fields.into_iter().enumerate().map(field).collect::<Vec<_>>().join(", "))
        }
        _ => "any".into(),
    }
}

/// One tool as a line of code, with a comment.
fn signature(name: &str, tool: &Tool) -> String {
    let schema = tool.schema("inputSchema").unwrap_or(&Value::Null);
    let (list, needed) = params(schema);
    let mut parts = Vec::new();
    let mut odd = Vec::new();
    for (i, (param, s)) in list.into_iter().enumerate() {
        let kind = kind(s, schema, 1);
        if is_identifier(param) {
            parts.push(format!("{param}: {kind}{}", if i < needed { "" } else { " = None" }));
        } else {
            odd.push(format!("{}: {kind}{}", json!(param), if i < needed { "" } else { " (optional)" }));
        }
    }
    let returns = tool.schema("outputSchema").map_or("any".into(), |s| kind(s, s, 3));
    let mut out = format!("def {name}({}) -> {returns}", parts.join(", "));
    let about = tool.description().split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = about.chars().take(160).collect();
    if !short.is_empty() {
        out += &format!("\n    # {short}{}", if short.len() < about.len() { "…" } else { "" });
    }
    if !odd.is_empty() {
        out += &format!("\n    # Pass these as **{{name: value}}: {}", odd.join(", "));
    }
    out
}

/// What a tool returned, as a script would want it.
fn plain(reply: Reply) -> Outcome {
    let mut result = match reply {
        Ok(r) => r,
        Err(e) => return Outcome { ok: false, value: e["message"].as_str().unwrap_or("The server failed").into() },
    };
    let failed = result["isError"] == true;
    let items = result["content"].as_array_mut().map(std::mem::take).unwrap_or_default();
    let texts: Option<Vec<&str>> =
        items.iter().map(|i| i["text"].as_str().filter(|_| i["type"] == "text")).collect::<Option<_>>();
    if failed {
        let text = items.iter().filter_map(|i| i["text"].as_str()).collect::<Vec<_>>().join("\n");
        let text = if text.is_empty() { "The tool reported an error".into() } else { text };
        return Outcome { ok: false, value: text.into() };
    }
    let value = match (result.get_mut("structuredContent").filter(|s| !s.is_null()), texts) {
        (Some(s), _) => s.take(),
        (None, Some(texts)) => {
            let text = texts.join("\n");
            // Many servers send JSON as text. Anything else stays as it is, numbers included.
            let data = text.trim_start().starts_with(['{', '[']).then(|| serde_json::from_str(&text).ok()).flatten();
            data.unwrap_or(Value::String(text))
        }
        (None, None) => items.into(),
    };
    Outcome { ok: true, value }
}

fn said(text: impl Into<String>, failed: bool) -> Value {
    let mut out = json!({ "content": [{ "type": "text", "text": text.into() }] });
    if failed {
        out["isError"] = true.into();
    }
    out
}

/// What the model gets to read after a script.
fn report(done: &Done) -> String {
    let mut parts = Vec::new();
    if let Some(e) = &done.error {
        parts.push(format!("The script failed.\n{e}"));
    }
    if !done.printed.is_empty() {
        let title = if done.error.is_none() && done.result.is_null() { "" } else { "Printed:\n" };
        parts.push(format!("{title}{}", done.printed.trim_end()));
    }
    match &done.result {
        Value::Null if !parts.is_empty() => {}
        Value::Null => parts.push("The script finished without a result. End it with `return value`".into()),
        Value::String(s) => parts.push(s.clone()),
        v => parts.push(v.to_string()),
    }
    let text = parts.join("\n\n");
    match text.char_indices().nth(MAX_ANSWER) {
        Some((end, _)) => format!(
            "{}\n\n(Cut off here: the answer has {} characters. Return only the parts that matter)",
            &text[..end],
            text.chars().count()
        ),
        None => text,
    }
}

impl Visit {
    fn modules(&self) -> Vec<Module> {
        let named = |server: Arc<Server>| {
            let allowed = server.tools.iter().enumerate().filter(|(_, t)| self.may_use(&server, t));
            let tools = function_names(allowed.map(|(i, t)| (i, t.name.clone())));
            Module { name: module_name(&server.name), tools, server }
        };
        self.servers().into_iter().filter(|s| s.code_mode).map(named).collect()
    }

    pub(super) fn has_code_mode(&self) -> bool {
        self.servers().iter().any(|s| s.code_mode)
    }

    /// How to address a server from a script, for its instructions.
    pub(super) fn code_heading(server: &Server) -> String {
        format!("# Using {} in {RUN}", module_name(&server.name))
    }

    pub(super) fn code_tools(&self) -> Vec<Value> {
        let modules = self.modules();
        let names = modules.iter().map(|m| format!("{} ({})", m.name, m.size())).collect::<Vec<_>>().join(", ");
        let example = modules.first().map_or("server", |m| &m.name);
        let text = |about: &str| json!({ "type": "string", "description": about });
        let reads = json!({ "readOnlyHint": true, "openWorldHint": false });
        let tool = |name: &str, about: String, properties: Value, hints: &Value| {
            let required: Vec<&String> = properties.as_object().into_iter().flat_map(|p| p.keys()).collect();
            json!({
                "name": name,
                "description": about,
                "inputSchema": { "type": "object", "properties": properties, "required": required },
                "annotations": hints,
            })
        };
        vec![
            tool(
                LIST,
                format!(
                    "Lists the files that describe the tools of each MCP server. Connected: {names}. Start here, then use {READ}, then {RUN}."
                ),
                json!({}),
                &reads,
            ),
            tool(
                READ,
                format!("Shows the signature and a short description of every tool of one server, to call from {RUN}."),
                json!({ "fileName": text(&format!("A file from {LIST}, such as servers/{example}.pyi")) }),
                &reads,
            ),
            tool(
                DOCS,
                format!("Shows the full description and schema of one tool, for when {READ} does not say enough."),
                json!({ "server": text(&format!("The server, such as {example}")), "tool": text("The tool's name") }),
                &reads,
            ),
            tool(
                RUN,
                format!(
                    "Runs a Starlark script that calls tools of these servers: {names}. Do as much as you can in one \
                     script: call several tools, filter and combine what they return, and return only what matters.\n\n\
                     This is Starlark, not Python. It looks similar but is smaller:\n\
                     - Call tools as {example}.tool_name(argument=value). They return their value directly. Get the exact \
                     names and arguments from {READ} first.\n\
                     - End with `return value`. print() works too.\n\
                     - A failing tool stops the script. To go on instead, use try_call({example}.tool_name, argument=value), \
                     which returns {{\"ok\": bool, \"value\": any, \"error\": str}}.\n\
                     - parallel([({example}.tool_name, {{\"argument\": value}}), ...]) runs calls at the same time and \
                     returns a list like that, in order.\n\
                     - There is no import, try, while, class, async, `is`, `**` or generator, and no format after a colon \
                     in f-strings. Use `== None`, `for i in range(n)`, pow(a, b), round(x, 2) and sum([x for x in xs]).\n\
                     - json.loads and json.dumps are built in. There are no files and no network, nothing is kept between \
                     scripts, and a script may take up to {} seconds and {MAX_CALLS} calls.",
                    MAX_TIME.as_secs()
                ),
                json!({ "code": text("The script") }),
                &json!({ "readOnlyHint": false, "destructiveHint": true, "openWorldHint": true }),
            ),
        ]
    }

    /// Answers a call to one of the four tools. None when it is for something else.
    pub(super) async fn call_code_tool(&self, name: &str, params: &Object) -> Option<Value> {
        if ![LIST, READ, DOCS, RUN].contains(&name) || !self.has_code_mode() {
            return None;
        }
        let empty = Value::Null;
        let arguments = params.get("arguments").unwrap_or(&empty);
        let text = |name: &str| arguments[name].as_str().map(str::trim).filter(|s| !s.is_empty());
        let missing = |what: &str| Some(said(format!("`{what}` is missing"), true));
        let modules = self.modules();
        let find = |asked: &str| {
            let short = asked.trim_start_matches("servers/").trim_end_matches(".pyi");
            modules.iter().find(|m| m.name == short || m.server.name == short).ok_or_else(|| {
                let all: Vec<_> = modules.iter().map(|m| m.name.as_str()).collect();
                said(format!("There is no server called {short}. There are: {}", all.join(", ")), true)
            })
        };
        Some(match name {
            LIST => {
                let line = |m: &Module| format!("servers/{}.pyi ({})", m.name, m.size());
                said(modules.iter().map(line).collect::<Vec<_>>().join("\n"), false)
            }
            READ => {
                let Some(file) = text("fileName") else { return missing("fileName") };
                match find(file) {
                    Err(problem) => problem,
                    Ok(m) => {
                        let mut out = format!("# Call these from {RUN} as {}.name(argument=value)\n", m.name);
                        m.tools().for_each(|(name, t)| out += &format!("\n{}\n", signature(name, t)));
                        said(out, false)
                    }
                }
            }
            DOCS => {
                let (Some(server), Some(tool)) = (text("server"), text("tool")) else {
                    return missing("server` or `tool");
                };
                let m = match find(server) {
                    Ok(m) => m,
                    Err(problem) => return Some(problem),
                };
                match m.tools().find(|(name, t)| *name == tool || t.name == tool) {
                    None => said(format!("{} has no tool called {tool}. {READ} lists them", m.name), true),
                    Some((name, t)) => {
                        let mut out = format!("{}.{name}\n\n{}", m.name, t.description());
                        for (title, key) in [("Arguments", "inputSchema"), ("Returns", "outputSchema")] {
                            if let Some(s) = t.schema(key) {
                                out += &format!("\n\n{title}:\n{s}");
                            }
                        }
                        said(out, false)
                    }
                }
            }
            _ => match arguments["code"].as_str().filter(|c| !c.trim().is_empty()) {
                Some(code) => self.run_code(code, &modules).await,
                None => return missing("code"),
            },
        })
    }

    async fn run_code(&self, code: &str, modules: &[Module]) -> Value {
        let id = Uuid::now_v7();
        let key = &self.key;
        let settings = self.snap.org(key.org_id);
        let request = json!({ "code": code }).to_string();
        let entry = Entry {
            id,
            parent_id: None,
            org_id: key.org_id,
            team_id: key.team_id,
            user_id: key.user_id,
            key_id: key.id,
            key_name: key.name.clone(),
            api: Api::Script,
            requested_model: RUN.into(),
            provider: None,
            model: None,
            status: 0,
            error: None,
            streamed: false,
            latency: Duration::ZERO,
            ttft: None,
            attempts: vec![],
            price: None,
            price_first: false,
            response: None,
            log_content: settings.log_content,
            request_bytes: request.len(),
            request: settings.log_content.then(|| request.into()),
            headers: settings.log_headers.then(|| describe_headers(&self.headers)),
            // Only the calls it makes count.
            limits: Arc::from([]),
            receipt: None,
        };
        let mut log = Log::new(self.state.clone(), Instant::now(), entry);
        let visit = self.scripted(id);
        let done = match tokio::time::timeout(MAX_TIME, visit.converse(code, modules)).await {
            Ok(Ok(done)) => done,
            Ok(Err(e)) => {
                tracing::warn!("a code mode script could not run: {e:#}");
                stopped("The script could not be run. The server log has details")
            }
            Err(_) => stopped(&format!("The script was stopped after {} seconds", MAX_TIME.as_secs())),
        };
        let answer = said(report(&done), done.error.is_some());
        if settings.log_content {
            let mut capture = Capture::default();
            capture.push(Bytes::from(answer.to_string()));
            log.entry().response = Some((Api::Script, capture));
        }
        // The whole error quotes the script, which is only saved when content is.
        log.finish(StatusCode::OK, done.error.map(|_| "The script failed".to_owned()));
        answer
    }

    /// Starts a process for the script, and makes the calls it asks for.
    async fn converse(&self, code: &str, modules: &[Module]) -> Result<Done> {
        let _slot = SLOTS.acquire().await?;
        let mut child = Command::new(&self.state.config.runner)
            .arg(COMMAND)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("cannot start a process for it")?;
        let mut input = child.stdin.take().context("no input")?;
        let mut output = BufReader::new(child.stdout.take().context("no output")?);
        let tool = |(name, t): (&str, &Tool)| {
            let (list, required) = params(t.schema("inputSchema").unwrap_or(&Value::Null));
            JobTool { name: name.into(), params: list.into_iter().map(|(n, _)| n.clone()).collect(), required }
        };
        let servers = modules.iter().map(|m| JobServer { name: m.name.clone(), tools: m.tools().map(tool).collect() });
        let mut message = serde_json::to_vec(&Job { code: code.into(), servers: servers.collect() })?;
        let mut calls = 0;
        loop {
            message.push(b'\n');
            // This fails if the script is gone. Reading then says so.
            let _ = input.write_all(&message).await;
            let mut line = Vec::new();
            (&mut output).take(MAX_LINE).read_until(b'\n', &mut line).await?;
            if line.last() != Some(&b'\n') {
                return Ok(stopped(if line.len() as u64 == MAX_LINE {
                    "The script was stopped because it passed on too much data at once"
                } else {
                    "The script was stopped because it used too much memory or time"
                }));
            }
            match serde_json::from_slice(&line)? {
                Say::Done(done) => return Ok(done),
                Say::Call(asks) => {
                    let run = |ask: Ask| {
                        calls += 1;
                        let allowed = calls <= MAX_CALLS;
                        async move {
                            if !allowed {
                                let value = format!("a script can make at most {MAX_CALLS} calls").into();
                                return Outcome { ok: false, value };
                            }
                            let m = &modules[ask.server];
                            let name = m.server.tools[m.tools[ask.tool].1].name.clone();
                            let params = Object::from_iter([("arguments".to_owned(), ask.arguments.into())]);
                            plain(self.perform(&m.server, name, params, None).await)
                        }
                    };
                    let running: Vec<_> = asks.into_iter().map(run).collect();
                    let outcomes: Vec<Outcome> = stream::iter(running).buffered(AT_ONCE).collect().await;
                    message = serde_json::to_vec(&outcomes)?;
                }
            }
        }
    }
}

fn stopped(why: &str) -> Done {
    Done { result: Value::Null, printed: String::new(), error: Some(why.into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_fit_for_code() {
        for (server, want) in [("github", "github"), ("my-notes", "my_notes"), ("2fa", "_2fa"), ("json", "_json")] {
            assert_eq!(module_name(server), want);
        }
        let names = ["get-issue", "get.issue", "import", "ok"].into_iter().map(str::to_owned).enumerate();
        let names: Vec<String> = function_names(names).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["get_issue", "get_issue_2", "_import", "ok"]);
    }

    #[test]
    fn signatures_say_what_a_call_needs() {
        let t = Tool::read(json!({
            "name": "list",
            "description": "Lists\n  issues.",
            "inputSchema": {
                "type": "object",
                "required": ["repo", "filter"],
                "properties": {
                    "per-page": { "type": "integer" },
                    "state": { "enum": ["open", "closed"] },
                    "repo": { "type": "string" },
                    "filter": { "$ref": "#/$defs/F" },
                    "labels": { "type": ["array", "null"], "items": { "type": "string" } },
                },
                "$defs": { "F": { "type": "object", "properties": { "f": { "$ref": "#/$defs/F" } } } },
            },
            "outputSchema": { "type": "object", "required": ["items"], "properties": {
                "items": { "type": "array", "items": { "type": "object", "properties": { "n": { "type": "integer" } } } },
            } },
        }))
        .unwrap();
        assert_eq!(
            signature("list", &t),
            "def list(repo: str, filter: dict, state: \"open\" | \"closed\" = None, \
             labels: list[str] | None = None) -> {items: list[{n?: int}]}\n    # Lists issues.\n    \
             # Pass these as **{name: value}: \"per-page\": int (optional)"
        );
    }

    #[test]
    fn results_become_plain_values() {
        let text = |t: &str| json!({ "content": [{ "type": "text", "text": t }] });
        let ok = |r: Value| {
            let o = plain(Ok(r));
            assert!(o.ok);
            o.value
        };
        assert_eq!(ok(text("{\"a\": 1}")), json!({ "a": 1 }));
        assert_eq!(ok(text("007")), json!("007"));
        assert_eq!(ok(text("[not json")), json!("[not json"));
        assert_eq!(ok(json!({ "content": [], "structuredContent": { "b": 2 } })), json!({ "b": 2 }));
        let image = json!([{ "type": "image", "data": "x" }]);
        assert_eq!(ok(json!({ "content": image })), image);
        let mut bad = text("No issue");
        bad["isError"] = true.into();
        let o = plain(Ok(bad));
        assert_eq!((o.ok, o.value), (false, json!("No issue")));
        assert_eq!(plain(Err(json!({ "code": 1, "message": "gone" }))).value, "gone");
    }

    #[test]
    fn long_answers_are_cut() {
        let done = |result: Value, printed: &str, error: Option<&str>| {
            report(&Done { result, printed: printed.into(), error: error.map(Into::into) })
        };
        assert_eq!(done(json!([1]), "", None), "[1]");
        assert_eq!(done(Value::Null, "hi\n", None), "hi");
        assert_eq!(done(Value::Null, "hi\n", Some("bad")), "The script failed.\nbad\n\nPrinted:\nhi");
        assert!(done(Value::Null, "", None).contains("return value"));
        assert!(done(json!("é".repeat(MAX_ANSWER + 1)), "", None).contains("100001 characters"));
    }
}
