//! The MCP gateway. Clients and servers can each speak any supported version of the protocol: up to
//! 2025-11-25 that means a handshake and a session, and from 2026-07-28 every request stands alone.
//! Messages are handled as plain JSON, so fields we do not know about survive the trip.
pub mod admin;
pub mod catalog;
pub mod codemode;
pub mod oauth;
pub mod script;
pub mod serve;
pub mod upstream;

use crate::crypto::Vault;
use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use http::{HeaderName, HeaderValue};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub type Object = Map<String, Value>;

/// The version without sessions.
pub const MODERN: &str = "2026-07-28";
/// Versions that start with a handshake, newest first.
pub const LEGACY: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
pub const SUPPORTED: [&str; 4] = [MODERN, LEGACY[0], LEGACY[1], LEGACY[2]];

pub const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
pub const META_CLIENT: &str = "io.modelcontextprotocol/clientInfo";
pub const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
pub const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";
pub const META_LOG_LEVEL: &str = "io.modelcontextprotocol/logLevel";
pub const META_SUBSCRIPTION: &str = "io.modelcontextprotocol/subscriptionId";

pub const VERSION_HEADER: HeaderName = HeaderName::from_static("mcp-protocol-version");
pub const SESSION_HEADER: HeaderName = HeaderName::from_static("mcp-session-id");
pub const METHOD_HEADER: HeaderName = HeaderName::from_static("mcp-method");
pub const NAME_HEADER: HeaderName = HeaderName::from_static("mcp-name");

/// Codes the protocol defines.
pub mod code {
    pub const INVALID_REQUEST: i64 = -32600;
    pub const NO_METHOD: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL: i64 = -32603;
    pub const HEADER_MISMATCH: i64 = -32020;
    pub const MISSING_CAPABILITY: i64 = -32021;
    pub const UNSUPPORTED_VERSION: i64 = -32022;
    /// Only before 2026-07-28.
    pub const OLD_NO_RESOURCE: i64 = -32002;
    pub const OLD_URL_NEEDED: i64 = -32042;
}

/// Between a server's name and a tool's, where the tools of several servers are listed together.
pub const SEPARATOR: &str = "__";

/// The Postgres channel on which nodes tell each other things.
pub const CHANNEL: &str = "opnrelai_mcp";

pub fn us() -> Value {
    json!({ "name": "opnrelai", "title": "OpnRelAI", "version": env!("CARGO_PKG_VERSION") })
}

/// How we identify ourselves to a server.
pub enum Auth {
    None,
    Headers(Vec<(HeaderName, HeaderValue)>),
    /// One OAuth account for everyone.
    Shared,
    /// Everyone's own OAuth account.
    Personal,
}

pub struct Server {
    pub id: Uuid,
    /// None when every org may use it.
    pub org_id: Option<Uuid>,
    pub name: String,
    pub url: String,
    pub auth: Auth,
    pub forward_headers: Vec<HeaderName>,
    /// None until it has been reached.
    pub version: Option<String>,
    pub capabilities: Value,
    pub instructions: Option<String>,
    /// Clients get four tools to find and run the others with, see `codemode`.
    pub code_mode: bool,
    /// Only the ones that are switched on.
    pub tools: Vec<Tool>,
}

#[derive(sqlx::FromRow)]
pub struct ServerRow {
    pub id: Uuid,
    pub org_id: Option<Uuid>,
    pub name: String,
    pub url: String,
    pub auth: String,
    pub headers_enc: Option<Vec<u8>>,
    pub forward_headers: Vec<String>,
    pub disabled_tools: Vec<String>,
    pub code_mode: bool,
    pub version: Option<String>,
    pub capabilities: Value,
    pub instructions: Option<String>,
}

#[derive(sqlx::FromRow)]
pub struct ToolRow {
    pub server_id: Uuid,
    pub definition: String,
}

impl Server {
    pub fn from_row(row: ServerRow, tools: Vec<ToolRow>, vault: &Vault) -> Result<Self> {
        let auth = match row.auth.as_str() {
            "headers" => {
                let sealed = row.headers_enc.context("its headers are missing")?;
                let headers: HashMap<String, String> =
                    serde_json::from_slice(&vault.unseal(&sealed, row.id.as_bytes())?)?;
                let parse = |(n, v): (String, String)| -> Result<_> {
                    let mut value = HeaderValue::from_str(&v)?;
                    value.set_sensitive(true);
                    Ok((n.parse::<HeaderName>()?, value))
                };
                Auth::Headers(headers.into_iter().map(parse).collect::<Result<_>>()?)
            }
            "shared" => Auth::Shared,
            "personal" => Auth::Personal,
            _ => Auth::None,
        };
        let tools = tools
            .into_iter()
            .filter_map(|t| Tool::read(serde_json::from_str(&t.definition).ok()?).ok())
            .filter(|t| !row.disabled_tools.contains(&t.name))
            .collect();
        Ok(Self {
            id: row.id,
            org_id: row.org_id,
            name: row.name,
            url: row.url,
            auth,
            forward_headers: row.forward_headers.iter().filter_map(|h| h.parse().ok()).collect(),
            version: row.version,
            capabilities: row.capabilities,
            instructions: row.instructions,
            code_mode: row.code_mode,
            tools,
        })
    }

    pub fn uses_oauth(&self) -> bool {
        matches!(self.auth, Auth::Shared | Auth::Personal)
    }
}

pub struct Tool {
    pub name: String,
    definition: Object,
    /// Arguments to repeat in a header, as the header's name and the path to the argument.
    headers: Vec<(HeaderName, Vec<String>)>,
}

impl Tool {
    /// Checks a definition as the server sent it. Clients must never see one that breaks the rules.
    pub fn read(definition: Value) -> Result<Self, String> {
        let Value::Object(mut definition) = definition else { return Err("it is not an object".into()) };
        let name = definition
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
            .ok_or("it has no name")?
            .to_owned();
        if definition.get("execution").is_some_and(|e| e["taskSupport"] == "required") {
            return Err("it can only run as a task, which is not supported".into());
        }
        // Tasks are not passed on, so clients must not be told about them.
        definition.remove("execution");
        let schema = definition.get_mut("inputSchema").ok_or("it has no input schema")?;
        if schema["type"] != "object" {
            return Err("its input schema does not describe an object".into());
        }
        let mut headers = Vec::new();
        take_headers(schema, Some(&mut vec![]), &mut headers)?;
        Ok(Self { name, definition, headers })
    }

    /// The definition for a client, under the name it will use.
    pub fn describe(&self, name: String, version: &str) -> Value {
        let mut d = self.definition.clone();
        d.insert("name".into(), name.into());
        // Older clients reject the whole list over an output that is not an object.
        if version != MODERN && d.get("outputSchema").is_some_and(|s| s["type"] != "object") {
            d.remove("outputSchema");
        }
        d.into()
    }

    pub fn title(&self) -> Option<&str> {
        self.definition.get("title").or_else(|| self.definition.get("annotations")?.get("title"))?.as_str()
    }

    pub fn description(&self) -> &str {
        self.definition.get("description").and_then(Value::as_str).unwrap_or_default()
    }

    pub fn schema(&self, key: &str) -> Option<&Value> {
        self.definition.get(key)
    }

    pub fn hints(&self) -> Option<&Value> {
        self.definition.get("annotations")
    }

    /// The headers the server expects with a call.
    fn headers_for(&self, arguments: &Value) -> Vec<(HeaderName, HeaderValue)> {
        self.headers
            .iter()
            .filter_map(|(name, path)| {
                let text = match path.iter().try_fold(arguments, |v, key| v.get(key))? {
                    Value::String(s) => s.clone(),
                    v @ (Value::Bool(_) | Value::Number(_)) => v.to_string(),
                    _ => return None,
                };
                Some((name.clone(), header_value(&text)))
            })
            .collect()
    }
}

/// Collects the `x-mcp-header` marks in a schema and removes them. Our clients talk to us, and we
/// send these headers ourselves. `path` is None below anything but plain properties, where a mark
/// is not allowed.
fn take_headers(
    schema: &mut Value,
    mut path: Option<&mut Vec<String>>,
    out: &mut Vec<(HeaderName, Vec<String>)>,
) -> Result<(), String> {
    let map = match schema {
        Value::Array(list) => return list.iter_mut().try_for_each(|s| take_headers(s, None, out)),
        Value::Object(map) => map,
        _ => return Ok(()),
    };
    if let Some(mark) = map.shift_remove("x-mcp-header") {
        let bad = || format!("it has an invalid x-mcp-header: {mark}");
        let name: HeaderName = mark
            .as_str()
            .filter(|m| !m.is_empty())
            .and_then(|m| format!("mcp-param-{m}").parse().ok())
            .ok_or_else(bad)?;
        let simple = matches!(map.get("type").and_then(Value::as_str), Some("string" | "integer" | "boolean"));
        let path = path.as_ref().filter(|p| simple && !p.is_empty()).ok_or_else(bad)?;
        if out.iter().any(|(n, _)| *n == name) {
            return Err(bad());
        }
        out.push((name, path.to_vec()));
    }
    for (key, value) in map {
        match (key.as_str(), value) {
            // Data, not schemas.
            ("default" | "const" | "enum" | "examples", _) => {}
            ("properties", Value::Object(properties)) => {
                for (name, schema) in properties {
                    match path.as_deref_mut() {
                        Some(p) => {
                            p.push(name.clone());
                            take_headers(schema, Some(p), out)?;
                            p.pop();
                        }
                        None => take_headers(schema, None, out)?,
                    }
                }
            }
            // Maps from names to schemas, where a name could be anything.
            ("patternProperties" | "$defs" | "definitions" | "dependentSchemas", Value::Object(schemas)) => {
                schemas.values_mut().try_for_each(|s| take_headers(s, None, out))?;
            }
            (_, value) => take_headers(value, None, out)?,
        }
    }
    Ok(())
}

/// Text as a header value, encoded if it could not travel as it is.
pub fn header_value(text: &str) -> HeaderValue {
    let plain = text.bytes().all(|b| matches!(b, b' '..=b'~' | b'\t'))
        && text.trim() == text
        && !(text.starts_with("=?base64?") && text.ends_with("?="));
    let encoded = if plain { text.to_owned() } else { format!("=?base64?{}?=", STANDARD.encode(text)) };
    HeaderValue::from_str(&encoded).expect("only printable ASCII is left")
}

/// The opposite. None when it is not valid.
pub fn header_text(value: &HeaderValue) -> Option<String> {
    let text = value.to_str().ok()?;
    match text.strip_prefix("=?base64?").and_then(|t| t.strip_suffix("?=")) {
        Some(encoded) => String::from_utf8(STANDARD.decode(encoded).ok()?).ok(),
        None => Some(text.into()),
    }
}

/// Which mirrored header a method needs, by the parameter it repeats.
pub fn named_by(method: &str) -> Option<&'static str> {
    match method {
        "tools/call" | "prompts/get" => Some("name"),
        "resources/read" => Some("uri"),
        _ => None,
    }
}

/// Adapts a server's result to what the client's version knows.
pub fn fit_result(method: &str, version: &str, result: Value) -> Value {
    let Value::Object(mut r) = result else { return json!({}) };
    if version == MODERN {
        r.entry("resultType").or_insert("complete".into());
        if method.ends_with("/list") || method == "resources/read" {
            let known = r.get("ttlMs").and_then(Value::as_u64).unwrap_or(0);
            r.insert("ttlMs".into(), known.into());
            // What one key may see is not for anyone else's cache.
            r.insert("cacheScope".into(), "private".into());
        }
        if !r.get("_meta").is_some_and(Value::is_object) {
            r.insert("_meta".into(), json!({}));
        }
        r["_meta"][META_SERVER] = us();
        return r.into();
    }
    for field in ["resultType", "ttlMs", "cacheScope"] {
        r.shift_remove(field);
    }
    if method == "tools/call" {
        if let Some(s) = r.get("structuredContent").filter(|s| !s.is_object()) {
            let text = s.to_string();
            r.shift_remove("structuredContent");
            let list = r.entry("content").or_insert_with(|| json!([]));
            if let Some(list) = list.as_array_mut().filter(|l| l.is_empty()) {
                list.push(json!({ "type": "text", "text": text }));
            }
        }
        r.entry("content").or_insert_with(|| json!([]));
    }
    if version == LEGACY[2] {
        for item in r.get_mut("content").and_then(Value::as_array_mut).into_iter().flatten() {
            if item["type"] == "resource_link" {
                let uri = item["uri"].as_str().unwrap_or_default();
                let name = item["title"].as_str().or(item["name"].as_str()).unwrap_or("Resource");
                *item = json!({ "type": "text", "text": format!("{name}: {uri}") });
            }
        }
    }
    r.into()
}

/// The same for an error.
pub fn fit_error(version: &str, mut error: Value) -> Value {
    if version == MODERN {
        match error["code"].as_i64() {
            Some(code::OLD_NO_RESOURCE) => error["code"] = code::INVALID_PARAMS.into(),
            Some(code::OLD_URL_NEEDED) => error["code"] = code::INTERNAL.into(),
            _ => {}
        }
    }
    error
}

/// Who a client says it is and what it can do.
#[derive(Clone)]
pub struct Client {
    pub version: String,
    pub info: Option<Value>,
    pub capabilities: Object,
}

impl Client {
    pub fn is_modern(&self) -> bool {
        self.version == MODERN
    }

    pub fn itself(info: Option<Value>) -> Self {
        Self { version: MODERN.into(), info, capabilities: Object::new() }
    }

    /// What to tell a server the client can do. A server asks for input in a way that depends on the
    /// version, so that only works when both sides use the same way.
    pub fn capabilities_for(&self, modern: bool) -> Object {
        if self.is_modern() != modern {
            return Object::new();
        }
        let passed = ["elicitation", "sampling", "roots"];
        self.capabilities
            .iter()
            .filter(|(k, _)| passed.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}

/// What a node remembers between MCP requests. Other nodes learn from Postgres.
#[derive(Default)]
pub struct Mcp {
    sessions: Mutex<HashMap<(String, Uuid), Arc<upstream::Slot>>>,
    /// Versions noticed since the server was last checked.
    versions: Mutex<HashMap<Uuid, String>>,
    tokens: Mutex<HashMap<(Uuid, Option<Uuid>), oauth::Cached>>,
    /// Calls that can be cancelled, by session and request id.
    running: Mutex<HashMap<(String, String), CancellationToken>>,
}

impl Mcp {
    /// Takes a message from another node, or from this one.
    pub fn hear(&self, payload: &str) {
        let Ok(message) = serde_json::from_str::<Value>(payload) else { return };
        if let (Some(scope), Some(id)) = (message["cancel"].as_str(), message["id"].as_str()) {
            self.cancel(scope, id);
        } else if let Some(server) = message["tokens"].as_str().and_then(|s| s.parse::<Uuid>().ok()) {
            self.tokens.lock().unwrap().retain(|(s, _), _| *s != server);
            self.sessions.lock().unwrap().retain(|(_, s), _| *s != server);
        }
    }

    fn cancel(&self, scope: &str, id: &str) {
        if let Some(t) = self.running.lock().unwrap().get(&(scope.into(), id.into())) {
            t.cancel();
        }
    }

    pub fn forget_tokens(&self) {
        self.tokens.lock().unwrap().clear();
    }

    /// Lets go of what has not been used for an hour. Sessions can still be found in Postgres.
    pub fn sweep(&self) {
        const HOUR: Duration = Duration::from_secs(3600);
        self.sessions.lock().unwrap().retain(|_, s| s.idle() < HOUR);
        self.tokens.lock().unwrap().retain(|_, t| t.read.elapsed() < HOUR);
    }
}

pub async fn tell_nodes(db: &sqlx::PgPool, message: Value) {
    let sent = sqlx::query("select pg_notify($1, $2)").bind(CHANNEL).bind(message.to_string()).execute(db).await;
    if let Err(e) = sent {
        tracing::warn!("could not tell the other nodes: {e}");
    }
}

/// When something happened, for things that are dropped once idle.
fn now() -> Instant {
    Instant::now()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(schema: Value) -> Result<Tool, String> {
        Tool::read(json!({ "name": "t", "inputSchema": schema }))
    }

    #[test]
    fn marked_arguments_become_headers() {
        let t = tool(json!({ "type": "object", "properties": {
            "region": { "type": "string", "x-mcp-header": "Region" },
            "deep": { "type": "object", "properties": { "n": { "type": "integer", "x-mcp-header": "N" } } },
            "x-mcp-header": { "type": "string" },
        }}))
        .unwrap();
        let sent = t.headers_for(&json!({ "region": "Zürich", "deep": { "n": 7 } }));
        let sent: Vec<_> = sent.iter().map(|(n, v)| (n.as_str(), v.to_str().unwrap())).collect();
        assert_eq!(sent, [("mcp-param-region", "=?base64?WsO8cmljaA==?="), ("mcp-param-n", "7")]);
        assert!(t.headers_for(&json!({ "region": null })).is_empty());
        // The client is not asked to do it too, and an argument that only has that name is kept.
        let shown = t.describe("s__t".into(), MODERN);
        assert_eq!(shown["name"], "s__t");
        assert_eq!(shown["inputSchema"]["properties"]["region"], json!({ "type": "string" }));
        assert_eq!(shown["inputSchema"]["properties"]["x-mcp-header"], json!({ "type": "string" }));
    }

    #[test]
    fn tools_that_break_the_rules_are_refused() {
        let mark = |t: &str, h: Value| json!({ "type": t, "x-mcp-header": h });
        for schema in [
            json!({ "type": "string" }),
            json!({ "type": "object", "properties": { "a": mark("number", json!("A")) } }),
            json!({ "type": "object", "properties": { "a": mark("string", json!("")) } }),
            json!({ "type": "object", "properties": { "a": mark("string", json!("a b")) } }),
            json!({ "type": "object", "properties": { "a": mark("string", json!("A")), "b": mark("string", json!("a")) } }),
            json!({ "type": "object", "properties": { "a": { "type": "array", "items": mark("string", json!("A")) } } }),
            json!({ "type": "object", "anyOf": [{ "properties": { "a": mark("string", json!("A")) } }] }),
        ] {
            assert!(tool(schema.clone()).is_err(), "{schema}");
        }
        let task =
            json!({ "name": "t", "inputSchema": { "type": "object" }, "execution": { "taskSupport": "required" } });
        assert!(Tool::read(task).is_err());
    }

    #[test]
    fn header_values_round_trip() {
        for (text, sent) in [
            ("us-west1", "us-west1"),
            (" padded ", "=?base64?IHBhZGRlZCA=?="),
            ("line1\nline2", "=?base64?bGluZTEKbGluZTI=?="),
            ("=?base64?literal?=", "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="),
        ] {
            let v = header_value(text);
            assert_eq!(v, sent);
            assert_eq!(header_text(&v).unwrap(), text);
        }
    }

    #[test]
    fn results_fit_each_version() {
        let link = json!({ "type": "resource_link", "name": "Log", "uri": "file:///log" });
        let new = json!({ "resultType": "complete", "structuredContent": [1, 2], "content": [], "extra": 1 });
        let old = fit_result("tools/call", LEGACY[0], new.clone());
        assert_eq!(old, json!({ "content": [{ "type": "text", "text": "[1,2]" }], "extra": 1 }));
        assert_eq!(fit_result("tools/call", MODERN, new)["structuredContent"], json!([1, 2]));

        let linked = json!({ "content": [link] });
        assert_eq!(fit_result("tools/call", LEGACY[1], linked.clone()), linked);
        assert_eq!(fit_result("tools/call", LEGACY[2], linked.clone())["content"][0]["text"], "Log: file:///log");
        let modern = fit_result("resources/list", MODERN, json!({ "resources": [], "cacheScope": "public" }));
        assert_eq!(
            (&modern["resultType"], &modern["ttlMs"], &modern["cacheScope"]),
            (&json!("complete"), &json!(0), &json!("private"))
        );
        assert_eq!(modern["_meta"][META_SERVER]["name"], "opnrelai");
        assert_eq!(fit_error(MODERN, json!({ "code": -32002 }))["code"], -32602);
        assert_eq!(fit_error(LEGACY[0], json!({ "code": -32002 }))["code"], -32002);
    }

    #[test]
    fn older_clients_do_not_see_outputs_they_cannot_read() {
        let t = Tool::read(
            json!({ "name": "t", "inputSchema": { "type": "object" }, "outputSchema": { "type": "array" } }),
        )
        .unwrap();
        assert!(t.describe("t".into(), LEGACY[0]).get("outputSchema").is_none());
        assert!(t.describe("t".into(), MODERN).get("outputSchema").is_some());
    }
}
