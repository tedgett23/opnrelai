//! Converts between OpenAI Chat Completions and Anthropic Messages, so either kind of client can
//! use either kind of provider. Requests that already match the provider never come through here.
use crate::{pricing::Model, sse};
use serde_json::{Map, Value, json};

type Result<T, E = String> = std::result::Result<T, E>;

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn kind(v: &Value) -> &str {
    text(&v["type"])
}

fn present<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.get(key).filter(|v| !v.is_null())
}

/// `data:image/png;base64,AAAA` as its type and payload.
fn data_url(url: &str) -> Option<(&str, &str)> {
    url.strip_prefix("data:")?.split_once(";base64,")
}

// ---- Requests: chat to messages ----

/// `known` is what the catalog says about the model, if it is there.
pub fn chat_to_messages(req: &Value, model: &str, known: Option<&Model>) -> Result<Value> {
    if req["n"].as_u64().is_some_and(|n| n > 1) {
        return Err("`n` greater than 1 is not supported by this model's provider".into());
    }
    let mut system = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    // Tool results and user text that follow each other belong in a single user turn.
    let mut add = |role: &str, blocks: Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        match messages.last_mut() {
            Some(m) if m["role"] == role => m["content"].as_array_mut().unwrap().extend(blocks),
            _ => messages.push(json!({ "role": role, "content": blocks })),
        }
    };
    for m in list(&req["messages"]) {
        match text(&m["role"]) {
            "system" | "developer" => system.extend(blocks_from_chat(&m["content"])?),
            "user" => add("user", blocks_from_chat(&m["content"])?),
            "assistant" => {
                let mut blocks = blocks_from_chat(&m["content"])?;
                for call in list(&m["tool_calls"]) {
                    let args = text(&call["function"]["arguments"]);
                    let input: Value = if args.trim().is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(args).map_err(|_| "a tool call's `arguments` are not valid JSON")?
                    };
                    blocks.push(json!({ "type": "tool_use", "id": call["id"], "name": call["function"]["name"], "input": input }));
                }
                add("assistant", blocks);
            }
            "tool" => {
                let content = blocks_from_chat(&m["content"])?;
                add(
                    "user",
                    vec![json!({ "type": "tool_result", "tool_use_id": m["tool_call_id"], "content": content })],
                );
            }
            other => {
                return Err(format!("messages with the role `{other}` are not supported by this model's provider"));
            }
        }
    }

    let stream = req["stream"] == true;
    let limit = known.and_then(|k| k.max_output);
    // Required here but optional for chat clients. Long unstreamed replies risk timing out.
    let max_tokens = present(req, "max_completion_tokens").or(present(req, "max_tokens")).cloned();
    let default = limit.unwrap_or(8192).min(if stream { 64_000 } else { 16_000 });
    let mut out = Map::new();
    out.insert("model".into(), model.into());
    out.insert("max_tokens".into(), max_tokens.unwrap_or_else(|| default.into()));
    if !system.is_empty() {
        out.insert("system".into(), system.into());
    }
    out.insert("messages".into(), messages.into());
    if stream {
        out.insert("stream".into(), true.into());
    }
    if let Some(stop) = present(req, "stop") {
        let stop = if stop.is_string() { json!([stop]) } else { stop.clone() };
        out.insert("stop_sequences".into(), stop);
    }
    // Newer models reject these outright, and a sampling preference is not worth failing over.
    if known.is_some_and(|k| !k.no_sampling) {
        if let Some(t) = req["temperature"].as_f64() {
            out.insert("temperature".into(), t.min(1.0).into());
        } else if let Some(p) = present(req, "top_p") {
            out.insert("top_p".into(), p.clone());
        }
    }
    let mut output = Map::new();
    if known.is_some_and(|k| k.effort)
        && let Some(e) = req["reasoning_effort"].as_str()
    {
        let e = if matches!(e, "none" | "minimal") { "low" } else { e };
        output.insert("effort".into(), e.into());
    }
    if req["response_format"]["type"] == "json_schema" {
        let schema = &req["response_format"]["json_schema"]["schema"];
        output.insert("format".into(), json!({ "type": "json_schema", "schema": schema }));
    }
    if !output.is_empty() {
        out.insert("output_config".into(), output.into());
    }
    if let Some(user) = present(req, "user") {
        out.insert("metadata".into(), json!({ "user_id": user }));
    }

    let mut tools = Vec::new();
    for t in list(&req["tools"]) {
        if kind(t) != "function" {
            return Err(format!("tools of type `{}` are not supported by this model's provider", kind(t)));
        }
        let f = &t["function"];
        let schema = present(f, "parameters").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
        let mut tool = json!({ "name": f["name"], "input_schema": schema });
        for key in ["description", "strict"] {
            if let Some(v) = present(f, key) {
                tool[key] = v.clone();
            }
        }
        tools.push(tool);
    }
    if !tools.is_empty() {
        out.insert("tools".into(), tools.into());
        let mut choice = match &req["tool_choice"] {
            Value::String(s) if s == "none" => json!({ "type": "none" }),
            Value::String(s) if s == "required" => json!({ "type": "any" }),
            Value::Object(o) if o.contains_key("function") => json!({ "type": "tool", "name": o["function"]["name"] }),
            _ => json!({ "type": "auto" }),
        };
        if req["parallel_tool_calls"] == false && choice["type"] != "none" {
            choice["disable_parallel_tool_use"] = true.into();
        }
        out.insert("tool_choice".into(), choice);
    }
    Ok(out.into())
}

fn blocks_from_chat(content: &Value) -> Result<Vec<Value>> {
    if let Some(s) = content.as_str() {
        // Empty text blocks are rejected.
        return Ok(if s.is_empty() { vec![] } else { vec![json!({ "type": "text", "text": s })] });
    }
    let mut out = Vec::new();
    for part in list(content) {
        let mut block = match kind(part) {
            "text" if text(&part["text"]).is_empty() => continue,
            "text" => json!({ "type": "text", "text": part["text"] }),
            "refusal" => json!({ "type": "text", "text": part["refusal"] }),
            "image_url" => {
                let url = text(&part["image_url"]["url"]);
                let source = match data_url(url) {
                    Some((media, data)) => json!({ "type": "base64", "media_type": media, "data": data }),
                    None => json!({ "type": "url", "url": url }),
                };
                json!({ "type": "image", "source": source })
            }
            "file" => match data_url(text(&part["file"]["file_data"])) {
                Some((media, data)) => {
                    json!({ "type": "document", "source": { "type": "base64", "media_type": media, "data": data } })
                }
                None => return Err("files must be sent inline as `file_data` for this model's provider".into()),
            },
            other => return Err(format!("`{other}` content is not supported by this model's provider")),
        };
        if let Some(c) = present(part, "cache_control") {
            block["cache_control"] = c.clone();
        }
        out.push(block);
    }
    Ok(out)
}

// ---- Requests: messages to chat ----

/// `openai` is set for OpenAI itself, which has renamed or restricted some settings that other
/// compatible servers still expect in their original form.
pub fn messages_to_chat(req: &Value, model: &str, openai: bool, known: Option<&Model>) -> Result<Value> {
    let mut messages = Vec::new();
    let system = plain_text(&req["system"]);
    if !system.is_empty() {
        messages.push(json!({ "role": "system", "content": system }));
    }
    for m in list(&req["messages"]) {
        let content = match &m["content"] {
            Value::String(s) => vec![json!({ "type": "text", "text": s })],
            other => list(other).to_vec(),
        };
        match text(&m["role"]) {
            "system" => messages.push(json!({ "role": "system", "content": plain_text(&m["content"]) })),
            "assistant" => {
                let calls: Vec<Value> = content
                    .iter()
                    .filter(|b| kind(b) == "tool_use")
                    .map(|b| {
                        let function = json!({ "name": b["name"], "arguments": b["input"].to_string() });
                        json!({ "id": b["id"], "type": "function", "function": function })
                    })
                    .collect();
                // Thinking stays behind: it is signed for the model that wrote it.
                let said = plain_text(&m["content"]);
                let mut out =
                    json!({ "role": "assistant", "content": if said.is_empty() { Value::Null } else { said.into() } });
                if !calls.is_empty() {
                    out["tool_calls"] = calls.into();
                } else if out["content"].is_null() {
                    continue;
                }
                messages.push(out);
            }
            "user" => {
                let mut parts = Vec::new();
                for b in &content {
                    if kind(b) != "tool_result" {
                        parts.push(part_from_block(b)?);
                        continue;
                    }
                    let mut result = plain_text(&b["content"]);
                    if b["is_error"] == true {
                        result = format!("Error: {result}");
                    }
                    messages.push(json!({ "role": "tool", "tool_call_id": b["tool_use_id"], "content": result }));
                    // Tool messages hold text only, so pictures follow as user content.
                    for image in list(&b["content"]).iter().filter(|c| kind(c) == "image") {
                        parts.push(part_from_block(image)?);
                    }
                }
                // Servers with simpler chat templates only take a plain string.
                let only_text = parts.iter().all(|p| kind(p) == "text");
                if only_text && !parts.is_empty() {
                    let joined: Vec<_> = parts.iter().map(|p| text(&p["text"])).collect();
                    messages.push(json!({ "role": "user", "content": joined.join("\n\n") }));
                } else if !parts.is_empty() {
                    messages.push(json!({ "role": "user", "content": parts }));
                }
            }
            other => return Err(format!("unknown message role `{other}`")),
        }
    }

    let mut out = Map::new();
    out.insert("model".into(), model.into());
    out.insert("messages".into(), messages.into());
    if let Some(n) = present(req, "max_tokens") {
        out.insert(if openai { "max_completion_tokens" } else { "max_tokens" }.into(), n.clone());
    }
    if req["stream"] == true {
        out.insert("stream".into(), true.into());
        out.insert("stream_options".into(), json!({ "include_usage": true }));
    }
    if let Some(stop) = present(req, "stop_sequences") {
        out.insert("stop".into(), stop.clone());
    }
    if !known.is_some_and(|k| k.no_sampling) {
        for key in ["temperature", "top_p"] {
            if let Some(v) = present(req, key) {
                out.insert(key.into(), v.clone());
            }
        }
    }
    if known.is_some_and(|k| k.effort)
        && let Some(e) = req["output_config"]["effort"].as_str()
    {
        out.insert("reasoning_effort".into(), if e == "max" { "xhigh" } else { e }.into());
    }
    if req["output_config"]["format"]["type"] == "json_schema" {
        let schema = &req["output_config"]["format"]["schema"];
        let format =
            json!({ "type": "json_schema", "json_schema": { "name": "output", "strict": true, "schema": schema } });
        out.insert("response_format".into(), format);
    }

    let mut tools = Vec::new();
    for t in list(&req["tools"]) {
        if !matches!(kind(t), "" | "custom") {
            return Err(format!("the `{}` tool only works with Anthropic models", kind(t)));
        }
        let mut f = json!({ "name": t["name"], "parameters": t["input_schema"] });
        for key in ["description", "strict"] {
            if let Some(v) = present(t, key) {
                f[key] = v.clone();
            }
        }
        tools.push(json!({ "type": "function", "function": f }));
    }
    if !tools.is_empty() {
        out.insert("tools".into(), tools.into());
        let choice = match kind(&req["tool_choice"]) {
            "any" => "required".into(),
            "none" => "none".into(),
            "tool" => json!({ "type": "function", "function": { "name": req["tool_choice"]["name"] } }),
            _ => "auto".into(),
        };
        out.insert("tool_choice".into(), choice);
        if req["tool_choice"]["disable_parallel_tool_use"] == true {
            out.insert("parallel_tool_calls".into(), false.into());
        }
    }
    Ok(out.into())
}

/// The text of a string or a list of blocks.
fn plain_text(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.into();
    }
    let parts: Vec<_> = list(content).iter().filter(|b| kind(b) == "text").map(|b| text(&b["text"])).collect();
    parts.join("\n\n")
}

fn part_from_block(b: &Value) -> Result<Value> {
    let source = &b["source"];
    let inline = || format!("data:{};base64,{}", text(&source["media_type"]), text(&source["data"]));
    Ok(match (kind(b), kind(source)) {
        ("text", _) => json!({ "type": "text", "text": b["text"] }),
        ("image", "base64") => json!({ "type": "image_url", "image_url": { "url": inline() } }),
        ("image", "url") => json!({ "type": "image_url", "image_url": { "url": source["url"] } }),
        ("document", "text") => json!({ "type": "text", "text": source["data"] }),
        ("document", "base64") => {
            let name = present(b, "title").cloned().unwrap_or_else(|| "document.pdf".into());
            json!({ "type": "file", "file": { "filename": name, "file_data": inline() } })
        }
        (other, _) => return Err(format!("this `{other}` content only works with Anthropic models")),
    })
}

// ---- Responses ----

fn finish_reason(stop: &Value) -> &'static str {
    match text(stop) {
        "tool_use" => "tool_calls",
        "max_tokens" | "model_context_window_exceeded" => "length",
        "refusal" => "content_filter",
        _ => "stop",
    }
}

fn stop_reason(finish: &Value) -> &'static str {
    match text(finish) {
        "tool_calls" | "function_call" => "tool_use",
        "length" => "max_tokens",
        "content_filter" => "refusal",
        _ => "end_turn",
    }
}

fn chat_usage(u: &Value) -> Value {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    let (read, written) = (n("cache_read_input_tokens"), n("cache_creation_input_tokens"));
    let prompt = n("input_tokens") + read + written;
    json!({
        "prompt_tokens": prompt, "completion_tokens": n("output_tokens"), "total_tokens": prompt + n("output_tokens"),
        "prompt_tokens_details": { "cached_tokens": read, "cache_write_tokens": written },
    })
}

fn messages_usage(u: &Value) -> Value {
    let cached = u["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0);
    let input = u["prompt_tokens"].as_u64().unwrap_or(0).saturating_sub(cached);
    json!({
        "input_tokens": input, "output_tokens": u["completion_tokens"].as_u64().unwrap_or(0),
        "cache_read_input_tokens": cached, "cache_creation_input_tokens": 0,
    })
}

/// `model` is the name the client asked for.
pub fn messages_response_to_chat(res: &Value, model: &str, now: i64) -> Value {
    let (mut said, mut thought, mut calls) = (String::new(), String::new(), Vec::new());
    for b in list(&res["content"]) {
        match kind(b) {
            "text" => said.push_str(text(&b["text"])),
            "thinking" => thought.push_str(text(&b["thinking"])),
            "tool_use" => {
                let function = json!({ "name": b["name"], "arguments": b["input"].to_string() });
                calls.push(json!({ "id": b["id"], "type": "function", "function": function }));
            }
            _ => {}
        }
    }
    let mut message =
        json!({ "role": "assistant", "content": if said.is_empty() { Value::Null } else { said.into() } });
    if !thought.is_empty() {
        message["reasoning_content"] = thought.into();
    }
    if !calls.is_empty() {
        message["tool_calls"] = calls.into();
    }
    json!({
        "id": res["id"], "object": "chat.completion", "created": now, "model": model,
        "choices": [{ "index": 0, "message": message, "finish_reason": finish_reason(&res["stop_reason"]) }],
        "usage": chat_usage(&res["usage"]),
    })
}

pub fn chat_response_to_messages(res: &Value, model: &str) -> Value {
    let choice = &res["choices"][0];
    let mut content = Vec::new();
    for key in ["content", "refusal"] {
        let said = text(&choice["message"][key]);
        if !said.is_empty() {
            content.push(json!({ "type": "text", "text": said }));
        }
    }
    for call in list(&choice["message"]["tool_calls"]) {
        let input: Value = serde_json::from_str(text(&call["function"]["arguments"])).unwrap_or_else(|_| json!({}));
        content.push(json!({ "type": "tool_use", "id": call["id"], "name": call["function"]["name"], "input": input }));
    }
    json!({
        "id": res["id"], "type": "message", "role": "assistant", "model": model, "content": content,
        "stop_reason": stop_reason(&choice["finish_reason"]), "stop_sequence": null, "usage": messages_usage(&res["usage"]),
    })
}

/// The readable part of a provider's error body, whichever shape it has.
pub fn error_message(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    // Google wraps it in a list.
    let v = v.get(0).unwrap_or(&v);
    let e = v.get("error").unwrap_or(v);
    [&e["message"], e, &v["message"], &v["detail"]].into_iter().find_map(Value::as_str).map(Into::into)
}

// ---- Streams ----

/// Rewrites a provider's event stream as it passes.
pub trait Stream: Send {
    fn event(&mut self, event: &[u8], out: &mut Vec<u8>);
    fn finish(&mut self, _out: &mut Vec<u8>) {}
}

fn emit(out: &mut Vec<u8>, v: &Value) {
    out.extend_from_slice(b"data: ");
    serde_json::to_writer(&mut *out, v).expect("writing to memory cannot fail");
    out.extend_from_slice(b"\n\n");
}

/// Passes everything through except the usage chunk, which we asked for and the client did not.
pub struct HideUsage;

impl Stream for HideUsage {
    fn event(&mut self, event: &[u8], out: &mut Vec<u8>) {
        #[derive(serde::Deserialize)]
        struct Chunk {
            choices: Vec<serde::de::IgnoredAny>,
            usage: Option<serde::de::IgnoredAny>,
        }
        let ours = event.windows(7).any(|w| w == b"\"usage\"")
            && sse::data(event)
                .and_then(|d| serde_json::from_slice::<Chunk>(&d).ok())
                .is_some_and(|c| c.choices.is_empty() && c.usage.is_some());
        if !ours {
            out.extend_from_slice(event);
        }
    }
}

pub struct MessagesToChat {
    model: String,
    created: i64,
    include_usage: bool,
    id: Value,
    usage: Value,
    calls: u64,
    /// The open tool call has not sent any arguments yet.
    bare_call: bool,
    done: bool,
}

impl MessagesToChat {
    pub fn new(model: &str, now: i64, include_usage: bool) -> Self {
        let model = model.into();
        Self {
            model,
            created: now,
            include_usage,
            id: Value::Null,
            usage: json!({}),
            calls: 0,
            bare_call: false,
            done: false,
        }
    }

    fn chunk(&self, choices: Value) -> Value {
        json!({ "id": self.id, "object": "chat.completion.chunk", "created": self.created, "model": self.model, "choices": choices })
    }

    fn delta(&self, out: &mut Vec<u8>, delta: Value, finish: Option<&str>) {
        emit(out, &self.chunk(json!([{ "index": 0, "delta": delta, "finish_reason": finish }])));
    }

    fn arguments(&self, out: &mut Vec<u8>, json: &str) {
        let call = json!({ "index": self.calls - 1, "function": { "arguments": json } });
        self.delta(out, json!({ "tool_calls": [call] }), None);
    }
}

impl Stream for MessagesToChat {
    fn event(&mut self, event: &[u8], out: &mut Vec<u8>) {
        let Some(e) = sse::json(event) else { return };
        match kind(&e) {
            "message_start" => {
                self.id = e["message"]["id"].clone();
                merge(&mut self.usage, &e["message"]["usage"]);
                self.delta(out, json!({ "role": "assistant", "content": "" }), None);
            }
            "content_block_start" if kind(&e["content_block"]) == "tool_use" => {
                let b = &e["content_block"];
                self.calls += 1;
                self.bare_call = true;
                let function = json!({ "name": b["name"], "arguments": "" });
                let call = json!({ "index": self.calls - 1, "id": b["id"], "type": "function", "function": function });
                self.delta(out, json!({ "tool_calls": [call] }), None);
            }
            "content_block_delta" => {
                let d = &e["delta"];
                match kind(d) {
                    "text_delta" => self.delta(out, json!({ "content": d["text"] }), None),
                    "thinking_delta" if !text(&d["thinking"]).is_empty() => {
                        self.delta(out, json!({ "reasoning_content": d["thinking"] }), None);
                    }
                    "input_json_delta" if self.calls > 0 && !text(&d["partial_json"]).is_empty() => {
                        self.bare_call = false;
                        self.arguments(out, text(&d["partial_json"]));
                    }
                    _ => {}
                }
            }
            "content_block_stop" if self.bare_call => {
                // Chat clients parse the arguments, and an empty string is not JSON.
                self.bare_call = false;
                self.arguments(out, "{}");
            }
            "message_delta" => {
                merge(&mut self.usage, &e["usage"]);
                self.delta(out, json!({}), Some(finish_reason(&e["delta"]["stop_reason"])));
            }
            "message_stop" => {
                if self.include_usage {
                    let mut c = self.chunk(json!([]));
                    c["usage"] = chat_usage(&self.usage);
                    emit(out, &c);
                }
                out.extend_from_slice(b"data: [DONE]\n\n");
                self.done = true;
            }
            "error" if !self.done => {
                emit(
                    out,
                    &json!({ "error": { "message": e["error"]["message"], "type": "api_error", "code": e["error"]["type"] } }),
                );
            }
            _ => {}
        }
    }
}

/// Later counts replace earlier ones; fields that are missing or null keep what we had.
pub fn merge(into: &mut Value, from: &Value) {
    if let (Some(into), Some(from)) = (into.as_object_mut(), from.as_object()) {
        for (k, v) in from.iter().filter(|(_, v)| !v.is_null()) {
            into.insert(k.clone(), v.clone());
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Open {
    Text,
    Tool(u64),
}

pub struct ChatToMessages {
    model: String,
    started: bool,
    open: Option<Open>,
    blocks: u64,
    finish: Value,
    usage: Value,
    done: bool,
}

impl ChatToMessages {
    pub fn new(model: &str) -> Self {
        let model = model.into();
        Self { model, started: false, open: None, blocks: 0, finish: Value::Null, usage: json!({}), done: false }
    }

    fn send(out: &mut Vec<u8>, e: &Value) {
        out.extend_from_slice(b"event: ");
        out.extend_from_slice(kind(e).as_bytes());
        out.push(b'\n');
        emit(out, e);
    }

    fn close(&mut self, out: &mut Vec<u8>) {
        if self.open.take().is_some() {
            Self::send(out, &json!({ "type": "content_block_stop", "index": self.blocks - 1 }));
        }
    }

    fn open(&mut self, out: &mut Vec<u8>, what: Open, block: Value) {
        self.close(out);
        Self::send(out, &json!({ "type": "content_block_start", "index": self.blocks, "content_block": block }));
        self.blocks += 1;
        self.open = Some(what);
    }

    fn delta(&self, out: &mut Vec<u8>, delta: Value) {
        Self::send(out, &json!({ "type": "content_block_delta", "index": self.blocks - 1, "delta": delta }));
    }
}

impl Stream for ChatToMessages {
    fn event(&mut self, event: &[u8], out: &mut Vec<u8>) {
        let Some(e) = sse::json(event) else { return };
        if let Some(err) = present(&e, "error") {
            Self::send(out, &json!({ "type": "error", "error": { "type": "api_error", "message": err["message"] } }));
            self.done = true;
            return;
        }
        if !self.started {
            self.started = true;
            let message = json!({
                "id": e["id"], "type": "message", "role": "assistant", "model": self.model, "content": [],
                "stop_reason": null, "stop_sequence": null, "usage": messages_usage(&Value::Null),
            });
            Self::send(out, &json!({ "type": "message_start", "message": message }));
        }
        if let Some(u) = present(&e, "usage") {
            self.usage = u.clone();
        }
        let choice = &e["choices"][0];
        for key in ["content", "refusal"] {
            let said = text(&choice["delta"][key]);
            if !said.is_empty() {
                if self.open != Some(Open::Text) {
                    self.open(out, Open::Text, json!({ "type": "text", "text": "" }));
                }
                self.delta(out, json!({ "type": "text_delta", "text": said }));
            }
        }
        for call in list(&choice["delta"]["tool_calls"]) {
            let index = call["index"].as_u64().unwrap_or(0);
            if self.open != Some(Open::Tool(index)) {
                let block =
                    json!({ "type": "tool_use", "id": call["id"], "name": call["function"]["name"], "input": {} });
                self.open(out, Open::Tool(index), block);
            }
            let args = text(&call["function"]["arguments"]);
            if !args.is_empty() {
                self.delta(out, json!({ "type": "input_json_delta", "partial_json": args }));
            }
        }
        if let Some(f) = present(choice, "finish_reason") {
            self.finish = f.clone();
        }
    }

    // Token counts come after the finish reason, so the closing events wait for the end.
    fn finish(&mut self, out: &mut Vec<u8>) {
        if self.done || !self.started || self.finish.is_null() {
            return;
        }
        self.close(out);
        let delta = json!({ "stop_reason": stop_reason(&self.finish), "stop_sequence": null });
        Self::send(out, &json!({ "type": "message_delta", "delta": delta, "usage": messages_usage(&self.usage) }));
        Self::send(out, &json!({ "type": "message_stop" }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{pricing::known, providers::Kind, record, snapshot::Api};

    fn run(mut s: impl Stream, events: &[Value]) -> Vec<u8> {
        let mut out = Vec::new();
        for e in events {
            s.event(format!("data: {e}\n\n").as_bytes(), &mut out);
        }
        s.finish(&mut out);
        out
    }

    #[test]
    fn chat_request_becomes_messages() {
        let req = json!({
            "messages": [
                { "role": "system", "content": "Be brief" },
                { "role": "user", "content": [{ "type": "text", "text": "Look" }, { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } }] },
                { "role": "assistant", "content": null, "tool_calls": [{ "id": "t1", "type": "function", "function": { "name": "f", "arguments": "{\"a\":1}" } }] },
                { "role": "tool", "tool_call_id": "t1", "content": "42" },
                { "role": "user", "content": "And now?" },
            ],
            "tools": [{ "type": "function", "function": { "name": "f", "description": "d", "parameters": { "type": "object" } } }],
            "tool_choice": "required", "parallel_tool_calls": false, "temperature": 1.5, "reasoning_effort": "high", "stop": "END",
        });
        let old = chat_to_messages(&req, "claude-haiku-4-5", known(Kind::Anthropic, "claude-haiku-4-5")).unwrap();
        assert_eq!(
            old,
            json!({
                "model": "claude-haiku-4-5", "max_tokens": 16000, "system": [{ "type": "text", "text": "Be brief" }],
                "messages": [
                    { "role": "user", "content": [{ "type": "text", "text": "Look" }, { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } }] },
                    { "role": "assistant", "content": [{ "type": "tool_use", "id": "t1", "name": "f", "input": { "a": 1 } }] },
                    { "role": "user", "content": [
                        { "type": "tool_result", "tool_use_id": "t1", "content": [{ "type": "text", "text": "42" }] },
                        { "type": "text", "text": "And now?" },
                    ] },
                ],
                "stop_sequences": ["END"], "temperature": 1.0,
                "tools": [{ "name": "f", "input_schema": { "type": "object" }, "description": "d" }],
                "tool_choice": { "type": "any", "disable_parallel_tool_use": true },
            })
        );
        // A newer model takes effort and refuses temperature.
        let new = chat_to_messages(&req, "claude-opus-5-6", known(Kind::Anthropic, "claude-opus-5-6")).unwrap();
        assert_eq!(new["output_config"], json!({ "effort": "high" }));
        assert!(new.get("temperature").is_none());
        assert!(chat_to_messages(&json!({ "n": 2 }), "m", None).is_err());
    }

    #[test]
    fn messages_request_becomes_chat() {
        let req = json!({
            "system": [{ "type": "text", "text": "Be brief" }], "max_tokens": 100, "stream": true, "temperature": 0.5,
            "messages": [
                { "role": "user", "content": "Hi" },
                { "role": "assistant", "content": [{ "type": "thinking", "thinking": "hm", "signature": "s" }, { "type": "text", "text": "Yes" }, { "type": "tool_use", "id": "t1", "name": "f", "input": { "a": 1 } }] },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "is_error": true, "content": "bad" }, { "type": "text", "text": "Go on" }] },
            ],
            "tools": [{ "name": "f", "input_schema": { "type": "object" } }], "tool_choice": { "type": "any" },
        });
        assert_eq!(
            messages_to_chat(&req, "m", false, None).unwrap(),
            json!({
                "model": "m",
                "messages": [
                    { "role": "system", "content": "Be brief" },
                    { "role": "user", "content": "Hi" },
                    { "role": "assistant", "content": "Yes", "tool_calls": [{ "id": "t1", "type": "function", "function": { "name": "f", "arguments": "{\"a\":1}" } }] },
                    { "role": "tool", "tool_call_id": "t1", "content": "Error: bad" },
                    { "role": "user", "content": "Go on" },
                ],
                "max_tokens": 100, "stream": true, "stream_options": { "include_usage": true }, "temperature": 0.5,
                "tools": [{ "type": "function", "function": { "name": "f", "parameters": { "type": "object" } } }], "tool_choice": "required",
            })
        );
        let server_tool = json!({ "messages": [], "tools": [{ "type": "web_search_20260318", "name": "web_search" }] });
        assert!(messages_to_chat(&server_tool, "m", false, None).is_err());
    }

    fn messages_stream() -> Vec<Value> {
        vec![
            json!({ "type": "message_start", "message": { "id": "msg_1", "role": "assistant", "content": [], "usage": { "input_tokens": 5, "cache_read_input_tokens": 90, "output_tokens": 1 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "hm" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "Hel" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "lo" } }),
            json!({ "type": "content_block_stop", "index": 1 }),
            json!({ "type": "content_block_start", "index": 2, "content_block": { "type": "tool_use", "id": "t1", "name": "f", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "{\"a\"" } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": ":1}" } }),
            json!({ "type": "content_block_stop", "index": 2 }),
            json!({ "type": "content_block_start", "index": 3, "content_block": { "type": "tool_use", "id": "t2", "name": "g", "input": {} } }),
            json!({ "type": "content_block_stop", "index": 3 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 7 } }),
            json!({ "type": "message_stop" }),
        ]
    }

    /// Rebuilding the translated stream must give the same answer as translating the whole response.
    #[test]
    fn messages_stream_becomes_chat() {
        let out = run(MessagesToChat::new("asked", 9, true), &messages_stream());
        assert!(out.ends_with(b"data: [DONE]\n\n"));
        let rebuilt = record::rebuild(Api::Chat, &out).unwrap();
        let message = &rebuilt["choices"][0]["message"];
        assert_eq!(
            *message,
            json!({
                "role": "assistant", "content": "Hello", "reasoning_content": "hm",
                "tool_calls": [
                    { "id": "t1", "type": "function", "function": { "name": "f", "arguments": "{\"a\":1}" } },
                    { "id": "t2", "type": "function", "function": { "name": "g", "arguments": "{}" } },
                ],
            })
        );
        assert_eq!(rebuilt["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(rebuilt["usage"]["prompt_tokens"], 95);
        let raw: Vec<u8> = messages_stream().iter().flat_map(|e| format!("data: {e}\n\n").into_bytes()).collect();
        let whole = messages_response_to_chat(&record::rebuild(Api::Messages, &raw).unwrap(), "asked", 9);
        assert_eq!(whole["choices"][0]["message"], *message);
        assert_eq!(whole["usage"], rebuilt["usage"]);
    }

    #[test]
    fn chat_stream_becomes_messages() {
        let d =
            |delta: Value| json!({ "id": "c1", "choices": [{ "index": 0, "delta": delta, "finish_reason": null }] });
        let events = [
            d(json!({ "role": "assistant", "content": "" })),
            d(json!({ "content": "Hel" })),
            d(json!({ "content": "lo" })),
            d(json!({ "tool_calls": [{ "index": 0, "id": "t1", "function": { "name": "f", "arguments": "" } }] })),
            d(json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "{\"a\":1}" } }] })),
            d(json!({ "tool_calls": [{ "index": 1, "id": "t2", "function": { "name": "g", "arguments": "{}" } }] })),
            json!({ "id": "c1", "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] }),
            json!({ "id": "c1", "choices": [], "usage": { "prompt_tokens": 95, "completion_tokens": 7, "prompt_tokens_details": { "cached_tokens": 90 } } }),
        ];
        let out = run(ChatToMessages::new("asked"), &events);
        let rebuilt = record::rebuild(Api::Messages, &out).unwrap();
        assert_eq!(
            rebuilt["content"],
            json!([
                { "type": "text", "text": "Hello" },
                { "type": "tool_use", "id": "t1", "name": "f", "input": { "a": 1 } },
                { "type": "tool_use", "id": "t2", "name": "g", "input": {} },
            ])
        );
        assert_eq!(rebuilt["stop_reason"], "tool_use");
        assert_eq!(rebuilt["usage"]["input_tokens"], 5);
        assert_eq!(rebuilt["usage"]["cache_read_input_tokens"], 90);
        let raw: Vec<u8> = events.iter().flat_map(|e| format!("data: {e}\n\n").into_bytes()).collect();
        let whole = chat_response_to_messages(&record::rebuild(Api::Chat, &raw).unwrap(), "asked");
        assert_eq!(whole["content"], rebuilt["content"]);
        assert_eq!(whole["usage"], rebuilt["usage"]);
        // A stream that broke off must not look finished.
        let cut = run(ChatToMessages::new("asked"), &events[..3]);
        assert!(!String::from_utf8(cut).unwrap().contains("message_stop"));
    }

    #[test]
    fn hides_only_the_usage_chunk() {
        let keep = json!({ "choices": [{ "delta": { "content": "\"usage\"" } }], "usage": null });
        let drop = json!({ "choices": [], "usage": { "prompt_tokens": 1 } });
        assert_eq!(run(HideUsage, &[keep.clone(), drop]), format!("data: {keep}\n\n").into_bytes());
    }
}
