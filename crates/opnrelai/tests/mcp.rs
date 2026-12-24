//! End-to-end tests of the MCP gateway. `rmcp`, the official Rust SDK, plays clients and servers of
//! every version, so our own idea of the protocol is checked against someone else's. Servers written
//! by hand cover what it does not do.
mod common;

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Form, State},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use common::*;
use futures_util::StreamExt;
use http::{HeaderMap, Method, StatusCode};
use rmcp::{
    ClientHandler, ClientLifecycleMode, ClientServiceExt, ErrorData, RoleClient, RoleServer, ServerHandler,
    model::*,
    service::{NotificationContext, RequestContext, RunningService},
    transport::{
        StreamableHttpClientTransport,
        streamable_http_client::StreamableHttpClientTransportConfig,
        streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        },
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{sleep, timeout};

const MODERN: &str = "2026-07-28";
const VERSIONS: [&str; 4] = [MODERN, "2025-11-25", "2025-06-18", "2025-03-26"];

fn version(v: &str) -> ProtocolVersion {
    serde_json::from_value(json!(v)).unwrap()
}

// ---- A server and a client from the official SDK ----

#[derive(Clone)]
struct Toolbox(Vec<ProtocolVersion>);

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Name {
    name: String,
}
rmcp::elicit_safe!(Name);

fn text(t: impl Into<String>) -> CallToolResponse {
    CallToolResult::success(vec![ContentBlock::text(t.into())]).into()
}

impl ServerHandler for Toolbox {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions("Add with care")
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Owned(self.0.clone())
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tool = |name: &str, properties: Value| json!({ "name": name, "description": name, "inputSchema": { "type": "object", "properties": properties } });
        let number = json!({ "type": "integer" });
        let tools = json!({ "tools": [
            tool("add", json!({ "a": number, "b": number })), tool("greet", json!({})), tool("count", json!({}))
        ] });
        Ok(serde_json::from_value(tools).unwrap())
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let arguments = Value::from(request.arguments.clone().unwrap_or_default());
        match &*request.name {
            "add" => Ok(text((arguments["a"].as_i64().unwrap() + arguments["b"].as_i64().unwrap()).to_string())),
            "greet" if self.0[0] == version(MODERN) => {
                let Some(answers) = &request.input_responses else {
                    let ask = json!({ "resultType": "input_required", "requestState": "s 1", "inputRequests": { "who": {
                        "method": "elicitation/create",
                        "params": { "mode": "form", "message": "Who?", "requestedSchema": { "type": "object", "properties": { "name": { "type": "string" } } } },
                    } } });
                    let ask: InputRequiredResult = serde_json::from_value(ask).unwrap();
                    return Ok(ask.into());
                };
                assert_eq!(request.request_state.as_deref(), Some("s 1"));
                Ok(text(format!("Hello {}", answers["who"]["content"]["name"].as_str().unwrap())))
            }
            "greet" => match context.peer.elicit::<Name>("Who?").await {
                Ok(Some(n)) => Ok(text(format!("Hello {}", n.name))),
                other => Ok(text(format!("nobody: {}", other.is_err()))),
            },
            "count" => {
                let token = context.meta.get_progress_token().expect("a progress token");
                for i in 1..=3 {
                    context
                        .peer
                        .notify_progress(ProgressNotificationParam::new(token.clone(), i.into()))
                        .await
                        .unwrap();
                }
                Ok(text("counted"))
            }
            other => Err(ErrorData::invalid_params(format!("no {other}"), None)),
        }
    }
}

async fn toolbox(versions: &[&str]) -> String {
    let versions: Vec<_> = versions.iter().map(|v| version(v)).collect();
    let service: StreamableHttpService<Toolbox, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(Toolbox(versions.clone())),
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
    format!("{}/mcp", serve(Router::new().route_service("/mcp", service)).await)
}

#[derive(Clone, Default)]
struct Person {
    version: ProtocolVersion,
    progress: Arc<Mutex<Vec<f64>>>,
}

impl ClientHandler for Person {
    fn get_info(&self) -> ClientConfig {
        let mut c = ClientConfig::default();
        c.protocol_version = self.version.clone();
        c.capabilities = ClientCapabilities::builder().enable_elicitation().build();
        c
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        assert_eq!(serde_json::to_value(request).unwrap()["message"], "Who?");
        Ok(ElicitResult::new(ElicitationAction::Accept).with_content(json!({ "name": "Ann" })))
    }

    async fn on_progress(&self, p: ProgressNotificationParam, _: NotificationContext<RoleClient>) {
        self.progress.lock().unwrap().push(p.progress);
    }
}

async fn connect(url: String, key: &str, v: &str) -> (Person, RunningService<RoleClient, Person>) {
    let person = Person { version: version(v), ..Default::default() };
    let transport =
        StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(url).auth_header(key));
    let mode = if v == MODERN {
        ClientLifecycleMode::Discover { preferred_versions: vec![version(v)] }
    } else {
        ClientLifecycleMode::Initialize
    };
    let client = person.clone().serve_with_lifecycle(transport, mode).await.unwrap_or_else(|e| panic!("{v}: {e:?}"));
    (person, client)
}

async fn call(c: &RunningService<RoleClient, Person>, name: &str, arguments: Value) -> Value {
    let params: CallToolRequestParams =
        serde_json::from_value(json!({ "name": name, "arguments": arguments })).unwrap();
    serde_json::to_value(c.call_tool(params).await.unwrap_or_else(|e| panic!("{name}: {e:?}"))).unwrap()
}

impl Node {
    async fn mcp(&self, name: &str, url: &str, extra: Value) -> Value {
        let mut body = json!({ "name": name, "url": url, "auth": "none" });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        self.ok("POST", "/mcp/servers", body).await
    }

    /// Sends a message by hand, and returns the status, headers and first message of the answer.
    async fn say(&self, path: &str, key: &str, headers: &[(&str, &str)], body: Value) -> (u16, HeaderMap, Value) {
        let mut req =
            self.http.post(format!("{}{path}", self.url)).header("x-opnrelai-key", key).body(body.to_string());
        for (n, v) in headers {
            req = req.header(*n, *v);
        }
        let res = req.send().await.unwrap();
        let (status, headers) = (res.status().as_u16(), res.headers().clone());
        let text = res.text().await.unwrap();
        let json = text.lines().find_map(|l| l.strip_prefix("data: ")).unwrap_or(&text);
        (status, headers, serde_json::from_str(json).unwrap_or(Value::Null))
    }

    async fn rpc(&self, path: &str, key: &str, headers: &[(&str, &str)], method: &str, params: Value) -> Value {
        let body = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params });
        self.say(path, key, headers, body).await.2
    }

    /// Starts a session and returns its id.
    async fn hello(&self, path: &str, key: &str, v: &str, capabilities: Value) -> String {
        let params = json!({ "protocolVersion": v, "capabilities": capabilities, "clientInfo": { "name": "t", "version": "1" } });
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": params });
        let (status, headers, said) = self.say(path, key, &[], body).await;
        assert_eq!((status, &said["result"]["protocolVersion"]), (200, &json!(v)), "{said}");
        headers["mcp-session-id"].to_str().unwrap().into()
    }
}

#[tokio::test]
async fn every_client_version_works_with_every_server_version() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let (_, key) = n.add_key().await;
    for v in VERSIONS {
        let made = n.mcp(&format!("v{v}"), &toolbox(&[v]).await, json!({})).await;
        assert_eq!((&made["warning"], &made["server"]["version"]), (&Value::Null, &json!(v)));
        assert_eq!(made["server"]["tool_count"], 3);
    }
    let checks = VERSIONS.iter().flat_map(|c| VERSIONS.iter().map(move |s| (*c, *s))).map(|(c, s)| {
        let (url, key) = (format!("{}/mcp/v{s}", n.url), &key);
        async move {
            let what = format!("client {c}, server {s}");
            let (person, client) = connect(url, key, c).await;
            let info = client.peer_info().unwrap();
            assert_eq!((info.protocol_version.as_str(), info.instructions.as_deref()), (c, Some("Add with care")));
            let tools = client.list_all_tools().await.unwrap();
            assert_eq!(tools.iter().map(|t| &*t.name).collect::<Vec<_>>(), ["add", "count", "greet"], "{what}");
            assert_eq!(call(&client, "add", json!({ "a": 2, "b": 40 })).await["content"][0]["text"], "42", "{what}");
            assert_eq!(call(&client, "count", json!({})).await["content"][0]["text"], "counted", "{what}");
            timeout(Duration::from_secs(2), async {
                while *person.progress.lock().unwrap() != [1.0, 2.0, 3.0] {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{what}: progress was {:?}", person.progress.lock().unwrap()));
            // Questions only work when both sides ask them the same way.
            let greeting = call(&client, "greet", json!({})).await;
            let said = greeting["content"][0]["text"].as_str().unwrap();
            match (c == MODERN, s == MODERN) {
                (true, true) | (false, false) => assert_eq!(said, "Hello Ann", "{what}"),
                (true, false) => assert_eq!(said, "nobody: true", "{what}"),
                (false, true) => assert!(said.contains("needs input") && greeting["isError"] == true, "{what}: {said}"),
            }
            client.cancel().await.unwrap();
        }
    });
    futures_util::future::join_all(checks).await;

    // All of them together.
    for v in VERSIONS {
        let (_, client) = connect(format!("{}/mcp", n.url), &key, v).await;
        assert_eq!(client.list_all_tools().await.unwrap().len(), 12);
        for s in VERSIONS {
            let r = call(&client, &format!("v{s}__add"), json!({ "a": 1, "b": 1 })).await;
            assert_eq!(r["content"][0]["text"], "2");
        }
        client.cancel().await.unwrap();
    }
    db.drop().await;
}

// ---- Servers written by hand ----

type Seen = Arc<Mutex<Vec<(Method, HeaderMap, Value)>>>;

/// A server that answers however the test says, and remembers what it was sent.
async fn server(reply: impl Fn(&HeaderMap, &Value) -> Response + Clone + Send + Sync + 'static) -> (String, Seen) {
    let seen = Seen::default();
    let handler = {
        let seen = seen.clone();
        move |method: Method, headers: HeaderMap, body: Bytes| {
            let body: Value = serde_json::from_slice(&body).unwrap_or_default();
            seen.lock().unwrap().push((method, headers.clone(), body.clone()));
            let res = reply(&headers, &body);
            async move { res }
        }
    };
    (format!("{}/mcp", serve(Router::new().fallback(handler)).await), seen)
}

fn result(body: &Value, result: Value) -> Response {
    Json(json!({ "jsonrpc": "2.0", "id": body["id"], "result": result })).into_response()
}

fn tools(names: &[&str]) -> Value {
    let list: Vec<_> = names.iter().map(|n| json!({ "name": n, "inputSchema": { "type": "object" } })).collect();
    json!({ "tools": list })
}

/// An older server with sessions. Every session it has ever had stays valid until `forget`.
#[derive(Clone, Default)]
struct Old {
    sessions: Arc<Mutex<Vec<String>>>,
}

impl Old {
    async fn start(&self, call: impl Fn(&Value) -> Response + Clone + Send + Sync + 'static) -> (String, Seen) {
        let me = self.clone();
        server(move |headers, body| {
            let session = headers.get("mcp-session-id").map(|s| s.to_str().unwrap().to_owned());
            if body["method"] == "initialize" {
                let mut all = me.sessions.lock().unwrap();
                all.push(format!("session-{}", uuid::Uuid::now_v7()));
                let caps = json!({ "tools": {}, "prompts": {}, "resources": { "subscribe": true } });
                let hello = json!({ "protocolVersion": "2025-06-18", "capabilities": caps, "serverInfo": { "name": "old", "version": "1" } });
                return ([("mcp-session-id", all.last().unwrap().clone())], result(body, hello)).into_response();
            }
            let Some(session) = session else {
                return (StatusCode::BAD_REQUEST, "Bad Request: No valid session ID provided").into_response();
            };
            if !me.sessions.lock().unwrap().contains(&session) {
                return StatusCode::NOT_FOUND.into_response();
            }
            match body["method"].as_str() {
                Some("tools/list") => result(body, tools(&["who", "slow"])),
                Some("tools/call") => call(body),
                Some("prompts/list") => result(body, json!({ "prompts": [{ "name": "p" }] })),
                Some("resources/read") => {
                    let e = json!({ "code": -32002, "message": "Resource not found" });
                    Json(json!({ "jsonrpc": "2.0", "id": body["id"], "error": e })).into_response()
                }
                _ => StatusCode::ACCEPTED.into_response(),
            }
        })
        .await
    }

    fn count(&self) -> usize {
        self.sessions.lock().unwrap().len()
    }
}

fn calls(seen: &Seen, method: &str) -> Vec<(HeaderMap, Value)> {
    let seen = seen.lock().unwrap();
    seen.iter().filter(|(_, _, b)| b["method"] == method).map(|(_, h, b)| (h.clone(), b.clone())).collect()
}

fn text_of<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers[name].to_str().unwrap()
}

async fn until(what: &str, check: impl AsyncFn() -> bool) {
    let wait = async {
        while !check().await {
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(Duration::from_secs(5), wait).await.unwrap_or_else(|_| panic!("never happened: {what}"));
}

const BOTH: (&str, &str) = ("accept", "application/json, text/event-stream");

#[tokio::test]
async fn sessions_belong_to_every_node() {
    let db = Db::new().await;
    let (a, b) = tokio::join!(db.node(KEY_A), db.node(KEY_A));
    let (mut a, b) = (a.unwrap(), b.unwrap());
    a.setup().await;
    let old = Old::default();
    let (url, seen) = old
        .start(|body| {
            if body["params"]["name"] == "slow" {
                // Never answers.
                let body = Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>());
                return ([("content-type", "text/event-stream")], body).into_response();
            }
            result(body, json!({ "content": [{ "type": "text", "text": "ok" }], "vendorField": { "kept": true } }))
        })
        .await;
    let made = a.mcp("old", &url, json!({})).await;
    assert_eq!(made["warning"], Value::Null, "{made}");
    let after_sync = old.count();
    let (_, key) = a.add_key().await;
    until("the other node has the key", async || {
        b.say("/mcp/old", &key, &[], json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).await.0 == 200
    })
    .await;

    // One client session, one session with the server, whichever node is asked.
    let session = a.hello("/mcp/old", &key, "2025-11-25", json!({})).await;
    let headers = [("mcp-session-id", session.as_str()), ("mcp-protocol-version", "2025-11-25"), BOTH];
    for n in [&a, &b, &a, &b] {
        let r = n.rpc("/mcp/old", &key, &headers, "tools/call", json!({ "name": "who", "arguments": {} })).await;
        assert_eq!((&r["id"], &r["result"]["vendorField"]["kept"]), (&json!(7), &json!(true)), "{r}");
    }
    assert_eq!(old.count(), after_sync + 1);
    let used: std::collections::HashSet<_> =
        calls(&seen, "tools/call").iter().map(|(h, _)| h["mcp-session-id"].to_str().unwrap().to_owned()).collect();
    assert_eq!(used.len(), 1);
    assert_eq!(calls(&seen, "tools/call")[0].0["mcp-protocol-version"], "2025-06-18", "the server's version, not ours");

    // Other features of a single server come through, and errors fit the client's version.
    let r = b.rpc("/mcp/old", &key, &headers, "prompts/list", json!({})).await;
    assert_eq!(r["result"]["prompts"][0]["name"], "p");
    let r = b.rpc("/mcp/old", &key, &headers, "resources/read", json!({ "uri": "x:y" })).await;
    assert_eq!(r["error"]["code"], -32002);
    let r = b.rpc("/mcp", &key, &[], "prompts/list", json!({})).await;
    assert_eq!(r["error"]["code"], -32601);

    // A server that restarted has forgotten the session. The client never notices.
    old.sessions.lock().unwrap().clear();
    for n in [&b, &a] {
        let r = n.rpc("/mcp/old", &key, &headers, "tools/call", json!({ "name": "who" })).await;
        assert_eq!(r["result"]["content"][0]["text"], "ok", "{r}");
    }
    assert_eq!(old.count(), 1, "both nodes moved to the same new session");

    // A call is cancelled on the node that runs it, though the request came to the other.
    let ask = json!({ "jsonrpc": "2.0", "id": "long", "method": "tools/call", "params": { "name": "slow" } });
    let cancel = json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": "long" } });
    let running = a.say("/mcp/old", &key, &headers, ask);
    let stopping = async {
        until("the slow call started", async || {
            calls(&seen, "tools/call").iter().any(|c| c.1["params"]["name"] == "slow")
        })
        .await;
        assert_eq!(b.say("/mcp/old", &key, &headers, cancel).await.0, 202);
    };
    timeout(Duration::from_secs(5), async { tokio::join!(running, stopping) }).await.expect("the call went on");
    until("the server was told", async || !calls(&seen, "notifications/cancelled").is_empty()).await;
    let slow = calls(&seen, "tools/call").into_iter().find(|c| c.1["params"]["name"] == "slow").unwrap().1;
    assert_eq!(calls(&seen, "notifications/cancelled")[0].1["params"]["requestId"], slow["id"]);

    // Sessions are only for the key that opened them, and can be closed.
    let (_, other) = a.add_key().await;
    let (status, ..) =
        a.say("/mcp/old", &other, &headers, json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).await;
    assert_eq!(status, 404);
    let end = b.http.delete(format!("{}/mcp/old", b.url)).header("x-opnrelai-key", &key);
    let end = end.header("mcp-session-id", &session).send().await.unwrap();
    assert_eq!(end.status(), 204);
    let last = old.sessions.lock().unwrap().last().unwrap().clone();
    until("the server's session was closed", async || {
        seen.lock().unwrap().iter().any(|(m, h, _)| *m == Method::DELETE && h["mcp-session-id"] == last.as_str())
    })
    .await;

    // The oldest version may send several messages at once.
    let session = a.hello("/mcp/old", &key, "2025-03-26", json!({})).await;
    let batch = json!([
        { "jsonrpc": "2.0", "id": 1, "method": "ping" },
        { "jsonrpc": "2.0", "method": "notifications/initialized" },
        { "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "who" } },
    ]);
    let (_, _, r) = a.say("/mcp/old", &key, &[("mcp-session-id", &session)], batch).await;
    assert_eq!((r.as_array().unwrap().len(), &r[1]["result"]["content"][0]["text"]), (2, &json!("ok")));
    db.drop().await;
}

/// The parameters and headers of a request in the version without sessions.
fn modern(params: Value) -> Value {
    let mut p = params;
    p["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientCapabilities": {},
        "traceparent": "00-abc",
    });
    p
}

#[tokio::test]
async fn follows_the_rules_of_the_newest_version() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let current = Arc::new(Mutex::new("Region"));
    let (url, seen) = server({
        let current = current.clone();
        move |headers, body| {
            if headers.get("mcp-protocol-version").is_none_or(|v| v != MODERN) {
                return StatusCode::BAD_REQUEST.into_response();
            }
            let mark = *current.lock().unwrap();
            match body["method"].as_str().unwrap_or_default() {
                "server/discover" => result(body, json!({
                    "resultType": "complete", "supportedVersions": [MODERN], "capabilities": { "tools": {} }, "ttlMs": 0, "cacheScope": "public"
                })),
                "tools/list" if body["params"]["cursor"].is_null() => result(body, json!({ "resultType": "complete", "nextCursor": "2", "tools": [
                    { "name": "find", "inputSchema": { "type": "object", "properties": { "region": { "type": "string", "x-mcp-header": mark } } } },
                    { "name": "broken", "inputSchema": { "type": "object", "properties": { "r": { "type": "array", "x-mcp-header": "R" } } } },
                ] })),
                "tools/list" => result(body, tools(&["second page"])),
                _ if body["params"]["name"] == "find" && !headers.contains_key(format!("mcp-param-{mark}")) => {
                    let e = json!({ "code": -32020, "message": "Header mismatch" });
                    (StatusCode::BAD_REQUEST, Json(json!({ "jsonrpc": "2.0", "id": body["id"], "error": e }))).into_response()
                }
                _ => result(body, json!({ "resultType": "complete", "content": [], "structuredContent": [1] })),
            }
        }
    })
    .await;
    n.mcp("new", &url, json!({})).await;
    let (_, key) = n.add_key().await;
    let h = |method: &'static str| vec![("mcp-protocol-version", MODERN), ("mcp-method", method), BOTH];

    let r = n.rpc("/mcp", &key, &h("server/discover"), "server/discover", modern(json!({}))).await["result"].clone();
    assert!(r["supportedVersions"].as_array().unwrap().contains(&json!(MODERN)));
    assert_eq!((&r["resultType"], &r["cacheScope"]), (&json!("complete"), &json!("private")));
    let r = n.rpc("/mcp", &key, &h("tools/list"), "tools/list", modern(json!({}))).await["result"].clone();
    let names: Vec<_> = r["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["new__find", "new__second page"], "tools that break the rules are left out");
    assert!(!r.to_string().contains("x-mcp-header") && r["ttlMs"].as_u64().unwrap() > 0);

    // Headers the server needs are made from the arguments, and again after they change.
    let ask = modern(json!({ "name": "new__find", "arguments": { "region": "Zürich" } }));
    let mut call = h("tools/call");
    call.push(("mcp-name", "new__find"));
    for mark in ["Region", "Area"] {
        *current.lock().unwrap() = mark;
        let r = n.rpc("/mcp", &key, &call, "tools/call", ask.clone()).await;
        assert_eq!(r["result"]["structuredContent"], json!([1]), "{r}");
        let (headers, body) = calls(&seen, "tools/call").pop().unwrap();
        assert_eq!(headers[format!("mcp-param-{mark}")], "=?base64?WsO8cmljaA==?=");
        assert_eq!((text_of(&headers, "mcp-name"), text_of(&headers, "mcp-method")), ("find", "tools/call"));
        assert!(!headers.contains_key("mcp-session-id"));
        assert_eq!(body["params"]["_meta"]["traceparent"], "00-abc", "unknown metadata is passed on");
    }

    // What the headers say must match, and what is required must be there.
    let send = async |headers: &[(&str, &str)], params: Value| {
        let body = json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": params });
        let (status, _, r) = n.say("/mcp", &key, headers, body).await;
        (status, r["error"]["code"].as_i64().unwrap_or_default())
    };
    assert_eq!(send(&h("tools/call"), ask.clone()).await, (400, -32020), "no name");
    assert_eq!(send(&[&h("tools/list")[..], &[("mcp-name", "new__find")]].concat(), ask.clone()).await, (400, -32020));
    assert_eq!(send(&call[1..], ask.clone()).await, (400, -32020), "no version");
    assert_eq!(send(&call, json!({ "name": "new__find" })).await, (400, -32602), "no metadata");
    let mut future = ask.clone();
    future["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2099-01-01");
    let headers = [("mcp-protocol-version", "2099-01-01"), ("mcp-method", "tools/call"), ("mcp-name", "new__find")];
    assert_eq!(send(&headers, future).await, (400, -32022));
    let (status, _, r) = n
        .say(
            "/mcp",
            &key,
            &h("tasks/get"),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tasks/get", "params": modern(json!({})) }),
        )
        .await;
    assert_eq!((status, &r["error"]["code"]), (404, &json!(-32601)));

    // The gateway keeps strangers out.
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    let (status, headers, _) = n.say("/mcp", "sk-opn-wrong", &[], ping.clone()).await;
    assert_eq!((status, text_of(&headers, "www-authenticate")), (401, "Bearer"));
    assert_eq!(n.say("/mcp", &key, &[("origin", "https://evil.example")], ping.clone()).await.0, 403);
    assert_eq!(n.say("/mcp", &key, &[("origin", &n.url)], ping.clone()).await.0, 200);
    assert_eq!(n.say("/mcp/nope", &key, &[], ping).await.0, 404);
    db.drop().await;
}

#[tokio::test]
async fn rules_limits_and_logs_cover_tools() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let reply = |headers: &HeaderMap, body: &Value| match body["method"].as_str().unwrap_or_default() {
        "initialize" => {
            result(body, json!({ "protocolVersion": "2025-11-25", "capabilities": { "tools": {}, "prompts": {} } }))
        }
        "tools/list" => result(body, tools(&["read_a", "read_b", "write"])),
        "prompts/list" => result(body, json!({ "prompts": [] })),
        "tools/call" => {
            let who = headers.get("x-user").map_or("", |v| v.to_str().unwrap());
            let failed = body["params"]["arguments"]["fail"] == true;
            result(
                body,
                json!({ "content": [{ "type": "text", "text": format!("Secret of {who}") }], "isError": failed }),
            )
        }
        "server/discover" => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        _ => StatusCode::ACCEPTED.into_response(),
    };
    let ((files, seen), (mail, _)) = tokio::join!(server(reply), server(reply));
    let id = n
        .mcp(
            "files",
            &files,
            json!({
                "auth": "headers", "headers": [{ "name": "X-Token", "value": "fixed-secret" }],
                "forward_headers": ["X-User"],
            }),
        )
        .await;
    assert!(!id.to_string().contains("fixed-secret") && id["server"]["header_names"] == json!(["x-token"]), "{id}");
    let id = id["server"]["id"].as_str().unwrap().to_string();
    n.mcp("mail", &mail, json!({})).await;
    assert!(n.ok("GET", "/models", Value::Null).await["tools"].as_array().unwrap().contains(&json!("files/write")));

    let list = async |path: &str, key: &str| -> Vec<String> {
        let r = n.rpc(path, key, &[], "tools/list", json!({})).await;
        r["result"]["tools"].as_array().into_iter().flatten().map(|t| t["name"].as_str().unwrap().into()).collect()
    };
    let team = n.ok("POST", "/teams", json!({ "name": "Support" })).await["id"].as_str().unwrap().to_string();
    let limit = json!([{ "metric": "tool_calls", "period": "month", "amount": 3, "strict": true }]);
    let made = json!({ "name": "k", "team_id": team, "tools": ["files/read_*", "mail/*"], "limits": limit });
    let key = n.ok("POST", "/keys", made).await["secret"].as_str().unwrap().to_string();
    assert_eq!(
        list("/mcp", &key).await,
        ["files__read_a", "files__read_b", "mail__read_a", "mail__read_b", "mail__write"]
    );
    let policy = json!({ "name": "Files", "models": null, "tools": ["files/*"], "teams": [team] });
    n.ok("POST", "/policies", policy).await;
    assert_eq!(list("/mcp", &key).await, ["files__read_a", "files__read_b"], "the policy and the key both have a say");
    assert_eq!(n.say("/mcp/mail", &key, &[], json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).await.0, 404);
    let r = n.rpc("/mcp/files", &key, &[], "prompts/list", json!({})).await;
    assert_eq!(r["error"]["code"], -32601, "prompts need access to the whole server");
    let r = n.rpc("/mcp", &key, &[], "tools/call", json!({ "name": "files__write" })).await;
    assert_eq!(r["error"]["code"], -32602);
    n.ok("PUT", &format!("/mcp/servers/{id}/tools"), json!({ "disabled": ["read_b"] })).await;
    assert_eq!(list("/mcp/files", &key).await, ["read_a"]);

    // Calls carry the fixed header and the forwarded one, and never our key.
    let headers = [("x-user", "ann"), ("cookie", "private")];
    let ask = json!({ "name": "read_a", "arguments": { "path": "Classified" } });
    let r = n.rpc("/mcp/files", &key, &headers, "tools/call", ask.clone()).await;
    assert_eq!(r["result"]["content"][0]["text"], "Secret of ann");
    let sent = calls(&seen, "tools/call")[0].0.clone();
    assert_eq!((text_of(&sent, "x-token"), text_of(&sent, "x-user")), ("fixed-secret", "ann"));
    assert!(!sent.contains_key("cookie") && !sent.contains_key("x-opnrelai-key"));

    let log = n.log(1).await;
    assert_eq!(
        (&log["api"], &log["requested_model"], &log["provider"]),
        (&json!("tools/call"), &json!("files/read_a"), &json!("files"))
    );
    assert_eq!((&log["request"], &log["response"], &log["error"]), (&Value::Null, &Value::Null, &Value::Null));
    n.ok("PATCH", "/settings", json!({ "log_content": true })).await;
    let r =
        n.rpc("/mcp/files", &key, &[], "tools/call", json!({ "name": "read_a", "arguments": { "fail": true } })).await;
    assert_eq!(r["result"]["isError"], true);
    let log = n.log(2).await;
    assert!(
        log["request"].as_str().unwrap().contains("fail") && log["response"].as_str().unwrap().contains("Secret of")
    );
    assert_eq!(log["error"], "The tool reported an error");
    n.rpc("/mcp/files", &key, &[], "tools/call", ask.clone()).await;
    let r = n.rpc("/mcp/files", &key, &[], "tools/call", ask).await["result"].clone();
    assert!(r["isError"] == true && r["content"][0]["text"].as_str().unwrap().contains("3 tool calls"), "{r}");
    assert_eq!(n.log(4).await["status"], 429);

    // Tool calls are not model requests, and are counted apart from them.
    let stats = n.ok("GET", "/stats", Value::Null).await;
    assert_eq!(stats["totals"]["requests"], 0);
    assert_eq!(
        (&stats["tools"][0]["name"], &stats["tools"][0]["calls"], &stats["tools"][0]["errors"]),
        (&json!("files/read_a"), &json!(4), &json!(2))
    );
    for (kind, count) in [("tool", 4), ("model", 0)] {
        assert_eq!(
            n.ok("GET", &format!("/logs?kind={kind}"), Value::Null).await["logs"].as_array().unwrap().len(),
            count
        );
    }

    // Editing keeps a secret that was not typed again. Another address starts afresh.
    let edit = json!({ "headers": [{ "name": "X-Token" }, { "name": "X-More", "value": "2" }] });
    n.ok("PATCH", &format!("/mcp/servers/{id}"), edit).await;
    let (sent, _) = calls(&seen, "tools/list").pop().unwrap();
    assert_eq!((text_of(&sent, "x-token"), text_of(&sent, "x-more")), ("fixed-secret", "2"));
    for (field, bad) in [
        ("url", json!("ftp://x")),
        ("name", json!("Has_Underscore")),
        ("auth", json!("magic")),
        ("forward_headers", json!(["Mcp-Session-Id"])),
        ("forward_headers", json!(["Authorization"])),
    ] {
        assert_eq!(n.api("PATCH", &format!("/mcp/servers/{id}"), json!({ field: bad })).await.0, 400, "{field}");
    }
    let moved = n.ok("PATCH", &format!("/mcp/servers/{id}"), json!({ "url": "http://127.0.0.1:9/mcp" })).await;
    assert!(moved["warning"].as_str().unwrap().contains("Could not reach files") && moved["server"]["tool_count"] == 0);
    db.drop().await;
}

/// Reads messages off a stream as they come.
async fn next(stream: &mut (impl futures_util::Stream<Item = reqwest::Result<Bytes>> + Unpin)) -> Value {
    loop {
        let chunk =
            timeout(Duration::from_secs(5), stream.next()).await.expect("nothing arrived").expect("it ended").unwrap();
        let text = String::from_utf8(chunk.to_vec()).unwrap();
        if let Some(data) = text.lines().find_map(|l| l.strip_prefix("data: ")) {
            return serde_json::from_str(data).unwrap();
        }
    }
}

#[tokio::test]
async fn says_when_the_tools_change() {
    let db = Db::new().await;
    let (a, b) = tokio::join!(db.node(KEY_A), db.node(KEY_A));
    let (mut a, b) = (a.unwrap(), b.unwrap());
    a.setup().await;
    let (id, key) = a.add_key().await;
    until("the other node has the key", async || {
        b.say("/mcp", &key, &[], json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).await.0 == 200
    })
    .await;
    let session = a.hello("/mcp", &key, "2025-11-25", json!({})).await;
    let old = b.http.get(format!("{}/mcp", b.url)).header("x-opnrelai-key", &key).header("mcp-session-id", &session);
    let old = old.header("accept", "text/event-stream").send().await.unwrap();
    assert_eq!((old.status().as_u16(), text_of(old.headers(), "content-type")), (200, "text/event-stream"));
    let ask = json!({ "jsonrpc": "2.0", "id": "sub", "method": "subscriptions/listen", "params": modern(json!({ "notifications": { "toolsListChanged": true, "promptsListChanged": true } })) });
    let new = b.http.post(format!("{}/mcp", b.url)).header("x-opnrelai-key", &key).body(ask.to_string());
    let new =
        new.header("mcp-protocol-version", MODERN).header("mcp-method", "subscriptions/listen").send().await.unwrap();
    let (mut old, mut new) = (old.bytes_stream(), new.bytes_stream());
    let ack = next(&mut new).await;
    assert_eq!(ack["method"], "notifications/subscriptions/acknowledged");
    assert_eq!(ack["params"]["notifications"], json!({ "toolsListChanged": true }), "only what we can deliver");

    a.mcp("late", &toolbox(&["2025-11-25"]).await, json!({})).await;
    assert_eq!(next(&mut old).await["method"], "notifications/tools/list_changed");
    let note = next(&mut new).await;
    assert_eq!(note["method"], "notifications/tools/list_changed");
    assert_eq!(note["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"], "sub");
    // Streams end with the key.
    a.ok("DELETE", &format!("/keys/{id}"), Value::Null).await;
    assert_eq!(next(&mut new).await["id"], "sub");
    assert!(timeout(Duration::from_secs(5), new.next()).await.unwrap().is_none());
    db.drop().await;
}

// ---- Signing in ----

/// An MCP server and its authorization server in one.
#[derive(Clone, Default)]
struct Guarded {
    url: Arc<Mutex<String>>,
    /// Challenges and redirect addresses by code, and the owner of each valid access token.
    codes: Arc<Mutex<HashMap<String, (String, String)>>>,
    access: Arc<Mutex<HashMap<String, String>>>,
    refresh: Arc<Mutex<HashMap<String, String>>>,
    registered: Arc<Mutex<Vec<Value>>>,
    refreshed: Arc<Mutex<usize>>,
}

impl Guarded {
    async fn start(&self) -> String {
        async fn mcp(State(g): State<Guarded>, headers: HeaderMap, body: Bytes) -> Response {
            let base = g.url.lock().unwrap().clone();
            let token = headers.get("authorization").and_then(|a| a.to_str().unwrap().strip_prefix("Bearer "));
            let owner = token.and_then(|t| g.access.lock().unwrap().get(t).cloned());
            let Some(owner) = owner else {
                let ask = format!("Bearer resource_metadata=\"{base}/meta\", scope=\"notes\"");
                return (StatusCode::UNAUTHORIZED, [("www-authenticate", ask)]).into_response();
            };
            let body: Value = serde_json::from_slice(&body).unwrap();
            match body["method"].as_str().unwrap_or_default() {
                "initialize" => {
                    result(&body, json!({ "protocolVersion": "2025-11-25", "capabilities": { "tools": {} } }))
                }
                "tools/list" => result(&body, tools(&["whoami", "admin"])),
                "tools/call" if body["params"]["name"] == "admin" => {
                    let ask = "Bearer error=\"insufficient_scope\", scope=\"notes admin\"";
                    (StatusCode::FORBIDDEN, [("www-authenticate", ask)]).into_response()
                }
                "tools/call" => result(&body, json!({ "content": [{ "type": "text", "text": owner }] })),
                "server/discover" => StatusCode::NOT_FOUND.into_response(),
                _ => StatusCode::ACCEPTED.into_response(),
            }
        }
        async fn token(State(g): State<Guarded>, Form(f): Form<HashMap<String, String>>) -> Response {
            assert_eq!(f["resource"], format!("{}/mcp", g.url.lock().unwrap()));
            assert_eq!(f["client_id"], "registered");
            let bad = (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_grant" })));
            let owner = if f["grant_type"] == "refresh_token" {
                // Each refresh token works once, so using one twice by accident would be noticed.
                *g.refreshed.lock().unwrap() += 1;
                g.refresh.lock().unwrap().remove(&f["refresh_token"])
            } else {
                let found = g.codes.lock().unwrap().remove(&f["code"]);
                found
                    .filter(|(challenge, to)| {
                        *challenge == URL_SAFE_NO_PAD.encode(Sha256::digest(&f["code_verifier"]))
                            && *to == f["redirect_uri"]
                    })
                    .map(|_| f["code"].clone())
            };
            let Some(owner) = owner else { return bad.into_response() };
            let (access, refresh) = (format!("access-{}", uuid::Uuid::now_v7()), format!("r-{}", uuid::Uuid::now_v7()));
            g.access.lock().unwrap().insert(access.clone(), owner.clone());
            g.refresh.lock().unwrap().insert(refresh.clone(), owner);
            Json(
                json!({ "access_token": access, "token_type": "Bearer", "refresh_token": refresh, "expires_in": 3600 }),
            )
            .into_response()
        }
        async fn register(State(g): State<Guarded>, Json(body): Json<Value>) -> Response {
            g.registered.lock().unwrap().push(body);
            (StatusCode::CREATED, Json(json!({ "client_id": "registered", "token_endpoint_auth_method": "none" })))
                .into_response()
        }
        let meta = |State(g): State<Guarded>| async move {
            let base = g.url.lock().unwrap().clone();
            Json(json!({ "resource": format!("{base}/mcp"), "authorization_servers": [format!("{base}/auth")] }))
        };
        let issuer = |State(g): State<Guarded>| async move {
            let base = g.url.lock().unwrap().clone();
            Json(json!({
                "issuer": format!("{base}/auth"), "authorization_endpoint": format!("{base}/authorize?theme=dark"),
                "token_endpoint": format!("{base}/token"), "registration_endpoint": format!("{base}/register"),
                "code_challenge_methods_supported": ["S256"], "authorization_response_iss_parameter_supported": true,
            }))
        };
        let app = Router::new()
            .route("/mcp", post(mcp))
            .route("/meta", get(meta))
            .route("/.well-known/oauth-authorization-server/auth", get(issuer))
            .route("/token", post(token))
            .route("/register", post(register))
            .with_state(self.clone());
        let url = serve(app).await;
        *self.url.lock().unwrap() = url.clone();
        format!("{url}/mcp")
    }

    /// What the browser and the person do: agree, and go back with a code.
    fn agree(&self, url: &str, person: &str) -> HashMap<String, String> {
        let url = reqwest::Url::parse(url).unwrap();
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!((q["theme"].as_str(), q["code_challenge_method"].as_str()), ("dark", "S256"));
        self.codes.lock().unwrap().insert(person.into(), (q["code_challenge"].clone(), q["redirect_uri"].clone()));
        q
    }
}

impl Node {
    async fn start_login(&self, server: &str) -> (u16, Value) {
        let req = self.http.post(format!("{}/api/mcp/connections/{server}", self.url));
        let res = req.header("cookie", &self.cookie).header("origin", &self.url).send().await.unwrap();
        (res.status().as_u16(), serde_json::from_str(&res.text().await.unwrap()).unwrap())
    }

    /// Comes back from signing in, and returns where the browser ends up.
    async fn come_back(&self, state: &str, code: &str, iss: &str) -> String {
        let http = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let mut url = reqwest::Url::parse(&format!("{}/api/mcp/callback", self.url)).unwrap();
        url.query_pairs_mut().extend_pairs([("state", state), ("code", code), ("iss", iss)]);
        let res =
            http.get(url).header("cookie", &self.cookie).header("sec-fetch-site", "cross-site").send().await.unwrap();
        res.headers()["location"].to_str().unwrap().into()
    }

    async fn login(&self, guarded: &Guarded, server: &str, person: &str) -> String {
        let (status, r) = self.start_login(server).await;
        assert_eq!(status, 200, "{r}");
        let q = guarded.agree(r["url"].as_str().unwrap(), person);
        self.come_back(&q["state"], person, &format!("{}/auth", guarded.url.lock().unwrap())).await
    }
}

#[tokio::test]
async fn people_use_their_own_accounts() {
    let db = Db::new().await;
    let (a, b) = tokio::join!(db.node(KEY_A), db.node(KEY_A));
    let (mut a, mut b) = (a.unwrap(), b.unwrap());
    a.setup().await;
    b.cookie = a.cookie.clone();
    let guarded = Guarded::default();
    let made = a.mcp("notes", &guarded.start().await, json!({ "auth": "personal" })).await;
    let id = made["server"]["id"].as_str().unwrap().to_string();
    let (ann, _) = a.person("ann@example.com", "", json!({})).await;
    let (bob, _) = a.person("bob@example.com", "", json!({})).await;
    let own = async |n: &Node| {
        n.ok("POST", "/keys", json!({ "name": "mine", "personal": true })).await["secret"].as_str().unwrap().to_string()
    };
    let (anns, bobs) = (own(&ann).await, own(&bob).await);
    let (_, shared) = a.add_key().await;
    let ask = async |n: &Node, key: &str, tool: &str| {
        let r = n.rpc("/mcp/notes", key, &[], "tools/call", json!({ "name": tool })).await;
        r["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{r}")).to_string()
    };

    let back = ann.login(&guarded, &id, "ann").await;
    assert_eq!(back, "/connections?connected=notes");
    let registered = guarded.registered.lock().unwrap()[0].clone();
    assert_eq!(registered["redirect_uris"], json!([format!("{}/api/mcp/callback", a.url)]));
    assert_eq!(bob.login(&guarded, &id, "bob").await, "/connections?connected=notes");
    assert_eq!(guarded.registered.lock().unwrap().len(), 1, "one registration serves everyone");
    until("the other node knows", async || {
        b.rpc("/mcp/notes", &bobs, &[], "tools/list", json!({})).await["result"]["tools"][1].is_object()
    })
    .await;
    // Everyone acts as themselves, on every node.
    for n in [&a, &b] {
        assert_eq!((ask(n, &anns, "whoami").await, ask(n, &bobs, "whoami").await), ("ann".into(), "bob".into()));
    }
    assert_eq!(a.say("/mcp/notes", &shared, &[], json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).await.0, 404);

    // When a token stops working, both nodes at once still use the refresh token only once.
    guarded.access.lock().unwrap().retain(|_, owner| owner != "ann");
    let all =
        futures_util::future::join_all((0..12).map(|i| ask(if i % 2 == 0 { &a } else { &b }, &anns, "whoami"))).await;
    assert!(all.iter().all(|t| t == "ann"), "{all:?}");
    assert_eq!(*guarded.refreshed.lock().unwrap(), 1);

    // More permission is asked for at the next login.
    assert!(ask(&a, &anns, "admin").await.contains("notes admin"));
    let (_, r) = ann.start_login(&id).await;
    let q = guarded.agree(r["url"].as_str().unwrap(), "ann");
    assert_eq!(q["scope"], "notes admin");
    // An answer is only good for whoever started, from the right server, and once.
    let iss = format!("{}/auth", guarded.url.lock().unwrap());
    assert!(bob.come_back(&q["state"], "ann", &iss).await.contains("failed="));
    assert_eq!(ann.come_back(&q["state"], "ann", &iss).await, "/connections?connected=notes");
    assert!(ann.come_back(&q["state"], "ann", &iss).await.contains("expired"));
    let (_, r) = ann.start_login(&id).await;
    let q = guarded.agree(r["url"].as_str().unwrap(), "ann");
    assert!(ann.come_back(&q["state"], "ann", "https://evil.example").await.contains("different"));

    // Without a working account, the model hears what to do about it.
    guarded.access.lock().unwrap().clear();
    guarded.refresh.lock().unwrap().clear();
    assert!(ask(&b, &anns, "whoami").await.contains("Connections page"));
    let mine = ann.ok("GET", "/mcp/connections", Value::Null).await;
    assert_eq!((&mine[0]["connected"], &mine[0]["broken"]), (&json!(false), &json!(true)));
    ann.ok("DELETE", &format!("/mcp/connections/{id}"), Value::Null).await;
    assert_eq!(ann.ok("GET", "/mcp/connections", Value::Null).await[0]["broken"], false);
    assert_eq!(ann.api("GET", "/mcp/servers", Value::Null).await.0, 403);

    // One account for everyone is an administrator's business.
    let r = a.ok("PATCH", &format!("/mcp/servers/{id}"), json!({ "auth": "shared" })).await;
    assert_eq!(r["server"]["connected"], 0, "accounts do not outlive the way of signing in");
    assert_eq!(ann.start_login(&id).await.0, 403);
    assert_eq!(a.login(&guarded, &id, "robot").await, "/mcp-servers?connected=notes");
    until("the other node has it too", async || b.rpc("/mcp/notes", &shared, &[], "tools/call", json!({ "name": "whoami" })).await["result"]["content"][0]["text"] == "robot").await;
    let actions = a.ok("GET", "/audit?q=notes", Value::Null).await.to_string();
    assert!(actions.contains("mcp.connect") && actions.contains("mcp_server.update") && !actions.contains("access-0"));
    db.drop().await;
}

#[tokio::test]
async fn code_mode_runs_scripts_instead_of_listing_tools() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let reply = |_: &HeaderMap, body: &Value| match body["method"].as_str().unwrap_or_default() {
        "server/discover" => result(
            body,
            json!({ "supportedVersions": [MODERN], "capabilities": { "tools": {}, "prompts": {} }, "instructions": "Be kind" }),
        ),
        "tools/list" => {
            let mut all = tools(&["get-issue", "list", "ask", "remove"]);
            all["tools"][0]["description"] = "Reads one issue".into();
            all["tools"][0]["inputSchema"] =
                json!({ "type": "object", "properties": { "n": { "type": "integer" } }, "required": ["n"] });
            result(body, all)
        }
        "prompts/list" => result(body, json!({ "prompts": [] })),
        "tools/call" => {
            let n = &body["params"]["arguments"]["n"];
            result(
                body,
                match body["params"]["name"].as_str().unwrap() {
                    "get-issue" if *n == 9 => {
                        json!({ "content": [{ "type": "text", "text": "No issue 9" }], "isError": true })
                    }
                    "get-issue" => {
                        json!({ "content": [], "structuredContent": { "n": n, "title": format!("Issue {n}") } })
                    }
                    "ask" => {
                        let ask = json!({ "method": "elicitation/create", "params": { "message": "Who?" } });
                        json!({ "resultType": "input_required", "requestState": "s", "inputRequests": { "who": ask } })
                    }
                    _ => json!({ "content": [{ "type": "text", "text": "[1, 2, 3]" }] }),
                },
            )
        }
        _ => StatusCode::ACCEPTED.into_response(),
    };
    let ((tracker, seen), (mail, _)) = tokio::join!(server(reply), server(reply));
    let made = n.mcp("my-tracker", &tracker, json!({ "code_mode": true })).await;
    let id = made["server"]["id"].as_str().unwrap().to_owned();
    assert_eq!(made["server"]["code_mode"], true);
    assert_eq!(n.mcp("mail", &mail, json!({})).await["server"]["code_mode"], false);
    n.ok("PATCH", "/settings", json!({ "log_content": true })).await;
    let limit = json!([{ "metric": "tool_calls", "period": "month", "amount": 6, "strict": true }]);
    let rules = json!(["my-tracker/get-*", "my-tracker/list", "my-tracker/ask", "mail/list"]);
    let made = n.ok("POST", "/keys", json!({ "name": "k", "tools": rules, "limits": limit })).await;
    let key = made["secret"].as_str().unwrap().to_owned();

    // Four tools stand in for the servers that use it. The others are listed as always.
    let list = async |path: &str, key: &str| -> Vec<String> {
        let r = n.rpc(path, key, &[], "tools/list", json!({})).await;
        r["result"]["tools"].as_array().into_iter().flatten().map(|t| t["name"].as_str().unwrap().into()).collect()
    };
    let four = ["listToolFiles", "readToolFile", "getToolDocs", "executeToolCode"];
    assert_eq!(list("/mcp/my-tracker", &key).await, four);
    assert_eq!(list("/mcp", &key).await, [&four[..], &["mail__list"]].concat());
    assert_eq!(list("/mcp/mail", &key).await, ["list"]);
    let use_it = async |name: &str, arguments: Value| -> (bool, String) {
        let r =
            n.rpc("/mcp/my-tracker", &key, &[], "tools/call", json!({ "name": name, "arguments": arguments })).await;
        let r = &r["result"];
        (r["isError"] == true, r["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{r}")).into())
    };
    assert_eq!(use_it("listToolFiles", json!({})).await, (false, "servers/my_tracker.pyi (3 tools)".into()));
    let (_, file) = use_it("readToolFile", json!({ "fileName": "servers/my_tracker.pyi" })).await;
    assert!(file.contains("def get_issue(n: int) -> any\n    # Reads one issue"), "{file}");
    assert!(!file.contains("remove"), "tools the key may not use are not mentioned");
    let (_, docs) = use_it("getToolDocs", json!({ "server": "my-tracker", "tool": "get-issue" })).await;
    assert!(docs.contains("\"required\":[\"n\"]"), "{docs}");
    assert!(use_it("readToolFile", json!({ "fileName": "mail" })).await.0, "mail does not use code mode");

    // One script, several calls, one answer.
    let run = async |code: &str| use_it("executeToolCode", json!({ "code": code })).await;
    let code = "calls = [(my_tracker.get_issue, {'n': n}) for n in [1, 9]]\n\
                found = [r['value']['title'] if r['ok'] else r['error'] for r in parallel(calls)]\n\
                return found + my_tracker.list()";
    assert_eq!(run(code).await, (false, r#"["Issue 1","No issue 9",1,2,3]"#.into()));
    let log = async |kind: &str| -> Value {
        for _ in 0..100 {
            let all = n.ok("GET", "/logs?kind=tool", Value::Null).await["logs"].as_array().unwrap().clone();
            if let Some(l) = all.iter().find(|l| l["api"] == kind) {
                return n.ok("GET", &format!("/logs/{}", l["id"].as_str().unwrap()), Value::Null).await;
            }
            sleep(Duration::from_millis(50)).await;
        }
        panic!("no log of {kind}");
    };
    let script = log("tools/code").await;
    assert!(script["request"].as_str().unwrap().contains("parallel") && script["error"].is_null(), "{script}");
    let made: Vec<_> = script["calls"].as_array().unwrap().iter().map(|c| c["requested_model"].clone()).collect();
    assert_eq!(made.len(), 3, "{script}");
    assert!(made.contains(&json!("my-tracker/get-issue")) && made.contains(&json!("my-tracker/list")));
    assert_eq!(log("tools/call").await["parent_id"], script["id"]);

    // Nothing gets around the rules from inside a script.
    let (failed, why) = run("my_tracker.remove()").await;
    assert!(failed && why.contains("remove"), "{why}");
    let (failed, why) = run("my_tracker.ask()").await;
    assert!(failed && why.contains("which a script cannot give it"), "{why}");
    let (failed, why) = run("for i in range(5):\n    print(i)\n    my_tracker.list()").await;
    assert!(failed && why.contains("6 tool calls") && why.contains("Printed:\n0\n1\n2"), "{why}");
    assert_eq!(calls(&seen, "tools/call").len(), 6);

    // A script that crashes the interpreter takes nothing else with it, and neither do greedy ones.
    let deep = format!("x = {}1{}", "(".repeat(200_000), ")".repeat(200_000));
    for code in [&deep, "x = 'a' * 2000000000\nlen(x)", "x = []\nfor i in range(100000000):\n  x.append('a' * 1000)"] {
        let (failed, why) = run(code).await;
        assert!(failed && why.to_lowercase().contains("memory"), "{why}");
    }
    assert_eq!(run("1 + 1").await, (false, "2".into()));

    // Clients of the newest version too. Prompts are still there, and so is what the server says.
    let r = n.ok("POST", "/keys", json!({ "name": "all" })).await;
    let whole = r["secret"].as_str().unwrap();
    let (_, client) = connect(format!("{}/mcp/my-tracker", n.url), whole, MODERN).await;
    let r = call(&client, "executeToolCode", json!({ "code": "return my_tracker.get_issue(4)['title']" })).await;
    assert_eq!(r["content"][0]["text"], "Issue 4");
    client.cancel().await.unwrap();
    assert_eq!(n.rpc("/mcp/my-tracker", whole, &[], "prompts/list", json!({})).await["result"]["prompts"], json!([]));
    let hello =
        json!({ "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } });
    let r = n.rpc("/mcp", whole, &[], "initialize", hello).await;
    let said = r["result"]["instructions"].as_str().unwrap();
    assert!(said.contains("# Using my_tracker in executeToolCode") && said.contains("# Tools starting with mail__"));

    // Switched off, everything is listed again.
    n.ok("PATCH", &format!("/mcp/servers/{id}"), json!({ "code_mode": false })).await;
    assert_eq!(list("/mcp/my-tracker", &key).await, ["ask", "get-issue", "list"]);
    db.drop().await;
}

#[tokio::test]
async fn servers_are_given_to_orgs_and_teams() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let named = |tool: &'static str| {
        move |_: &HeaderMap, body: &Value| match body["method"].as_str().unwrap_or_default() {
            "initialize" => result(body, json!({ "protocolVersion": "2025-11-25", "capabilities": { "tools": {} } })),
            "tools/list" => result(body, tools(&[tool])),
            "server/discover" => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            _ => StatusCode::ACCEPTED.into_response(),
        }
    };
    let ((ours, _), (theirs, _)) = tokio::join!(server(named("ours")), server(named("theirs")));
    let org = n.ok("GET", "/orgs", Value::Null).await[0]["id"].clone();
    let team = n.ok("POST", "/teams", json!({ "name": "Team" })).await["id"].as_str().unwrap().to_string();
    let ours_only = json!({ "used_by": { "everyone": false, "orgs": [org] } });
    let id = n.mcp("desk", &ours, ours_only).await["server"]["id"].clone();
    // Only the team may use it.
    let default = n.ok("GET", "/policies", Value::Null).await[0]["id"].as_str().unwrap().to_string();
    n.ok("PUT", &format!("/policies/{default}"), json!({ "name": "Default", "models": null, "tools": [] })).await;
    let policy = json!({ "name": "Desk", "models": null, "tools": ["desk/ours"], "teams": [team] });
    n.ok("POST", "/policies", policy).await;
    let (ann, ann_id) = n.person("ann@example.com", "", json!({})).await;
    let key = ann.ok("POST", "/keys", json!({ "name": "mine", "personal": true })).await["secret"].clone();
    let list =
        async || n.rpc("/mcp", key.as_str().unwrap(), &[], "tools/list", json!({})).await["result"]["tools"].clone();
    let page = async || ann.ok("GET", "/mcp/connections", Value::Null).await;

    assert_eq!((list().await, page().await), (json!([]), json!([])));
    assert_eq!(ann.ok("GET", "/models", Value::Null).await["tools"], json!([]));
    let all = n.ok("GET", "/models", Value::Null).await;
    assert_eq!((&all["tools"], &all["servers"]), (&json!(["desk/ours"]), &json!(["desk"])), "an admin can allow it");
    assert!(all["about"]["desk/ours"].is_string());
    n.ok("PUT", &format!("/teams/{team}/members/{ann_id}"), json!({ "role": "member" })).await;
    assert_eq!((&list().await[0]["name"], &page().await[0]["id"]), (&json!("desk__ours"), &id));

    // One for everyone may have the same name, and the org keeps its own.
    n.mcp("desk", &theirs, json!({})).await;
    assert_eq!((list().await.as_array().unwrap().len(), &list().await[0]["name"]), (1, &json!("desk__ours")));
    let path = format!("/mcp/servers/{}", id.as_str().unwrap());
    let clash = json!({ "used_by": { "everyone": true } });
    assert_eq!(n.api("PATCH", &path, clash).await.0, 409);
    n.ok("PATCH", &path, json!({ "used_by": { "everyone": false } })).await;
    assert_eq!((list().await, page().await), (json!([]), json!([])), "the policy does not name the other one's tool");
    db.drop().await;
}
