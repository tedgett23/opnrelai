//! The MCP server that clients connect to. `/mcp` offers the tools of every server a key may use,
//! named `server__tool`. `/mcp/{server}` offers one server under its own names, with its prompts and
//! resources too.
use super::{
    Auth, Client, LEGACY, META_CAPABILITIES, META_CLIENT, META_SUBSCRIPTION, META_VERSION, METHOD_HEADER, MODERN,
    NAME_HEADER, Object, SEPARATOR, SESSION_HEADER, SUPPORTED, Server, Tool, VERSION_HEADER, catalog, code, fit_error,
    fit_result, header_text, named_by, tell_nodes,
    upstream::{self, Caller, Fail, Reply},
    us,
};
use crate::{
    limits::Refusal,
    logs::Entry,
    record::Capture,
    relay::{Log, describe_headers, sent_key},
    snapshot::{Api, Snapshot, VirtualKey},
    state::AppState,
};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Path, Request, State},
    response::{IntoResponse, Response},
    routing::any,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use bytes::Bytes;
use futures_util::{future::join_all, stream};
use http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{
    mpsc::{self, Receiver, Sender},
    watch,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// How long a reply may take before we start a stream, which can be kept alive.
const PATIENCE: Duration = Duration::from_secs(5);
const KEEP_ALIVE: Duration = Duration::from_secs(15);
const MAX_BATCH: usize = 100;
/// How long clients may keep a list of tools before asking again.
const LIST_TTL: Duration = Duration::from_secs(60);
const SESSION: &[u8] = b"mcp session";

pub fn router() -> Router<AppState> {
    let all = |State(state): State<AppState>, req: Request| handle(state, None, req);
    let one = |State(state): State<AppState>, Path(name): Path<String>, req: Request| handle(state, Some(name), req);
    Router::new().route("/mcp", any(all)).route("/mcp/{server}", any(one))
}

/// A client's request that got as far as having a valid key.
#[derive(Clone)]
pub(crate) struct Visit {
    pub(super) state: AppState,
    pub(super) snap: Arc<Snapshot>,
    pub(super) key: Arc<VirtualKey>,
    /// To notice when the key stops working.
    token: String,
    /// The server in the address, if there is one.
    one: Option<String>,
    /// The servers to leave it at, on the chat page.
    only: Option<Vec<String>>,
    pub(super) headers: Arc<HeaderMap>,
    client: Client,
    /// Which sessions with servers are this client's.
    scope: String,
    /// The log of the script that makes this request, if one does.
    script: Option<Uuid>,
}

fn failure(id: &Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

fn refuse(status: StatusCode, code: i64, message: impl Into<String>) -> Response {
    (status, Json(failure(&Value::Null, code, message))).into_response()
}

async fn handle(state: AppState, one: Option<String>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let headers = parts.headers;
    // A page someone happens to visit must not reach a gateway on their own network.
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    if let Some(origin) = headers.get(header::ORIGIN) {
        let theirs = origin.to_str().ok().and_then(|o| o.split_once("://")).map(|(_, h)| h);
        if theirs.is_none() || theirs != host {
            return refuse(StatusCode::FORBIDDEN, code::INVALID_REQUEST, "Requests from other sites are not allowed");
        }
    }
    let snap = state.snapshot.load_full();
    let token = sent_key(&headers).unwrap_or_default().to_owned();
    let Some(key) = snap.key(&token).cloned() else {
        let message = "Missing, unknown, disabled or expired OpnRelAI key";
        let mut res = refuse(StatusCode::UNAUTHORIZED, code::INVALID_REQUEST, message);
        res.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return res;
    };
    let version = headers.get(VERSION_HEADER).and_then(|v| v.to_str().ok()).unwrap_or(LEGACY[2]).to_owned();
    let scope = format!("k:{}", key.id.simple());
    let client = Client { version, info: None, capabilities: Object::new() };
    let mut visit =
        Visit { state, snap, key, token, one, only: None, headers: headers.into(), client, scope, script: None };
    if let Some(name) = &visit.one
        && visit.servers().is_empty()
    {
        let message = format!("There is no MCP server called {name}, or this key may not use it");
        return refuse(StatusCode::NOT_FOUND, code::INVALID_REQUEST, message);
    }

    match parts.method {
        Method::POST => {
            let body = match to_bytes(body, visit.state.config.max_body_bytes).await {
                Ok(b) => b,
                Err(_) => {
                    let message = "The request body is too large or could not be read";
                    return refuse(StatusCode::PAYLOAD_TOO_LARGE, code::INVALID_REQUEST, message);
                }
            };
            match serde_json::from_slice::<Value>(&body) {
                Ok(message) => visit.post(message).await,
                Err(e) => refuse(StatusCode::BAD_REQUEST, -32700, format!("Invalid request body: {e}")),
            }
        }
        // Both only exist in versions with sessions.
        Method::GET if visit.client.version != MODERN && accepts(&visit.headers, "text/event-stream") => {
            match visit.resume() {
                Ok(()) => visit.listen(None),
                Err(res) => res,
            }
        }
        Method::DELETE if visit.client.version != MODERN && visit.headers.contains_key(SESSION_HEADER) => {
            match visit.resume() {
                Ok(()) => {
                    upstream::hang_up(&visit.state, &visit.servers(), &visit.caller()).await;
                    StatusCode::NO_CONTENT.into_response()
                }
                Err(res) => res,
            }
        }
        _ => {
            let mut res = refuse(StatusCode::METHOD_NOT_ALLOWED, code::INVALID_REQUEST, "Send MCP messages with POST");
            res.headers_mut().insert(header::ALLOW, HeaderValue::from_static("POST"));
            res
        }
    }
}

/// Whether the client takes this kind of answer. Leaving out the header means anything will do.
fn accepts(headers: &HeaderMap, kind: &str) -> bool {
    let mut all = headers.get_all(header::ACCEPT).iter().filter_map(|v| v.to_str().ok()).peekable();
    let any = kind.split_once('/').map(|(t, _)| format!("{t}/*")).unwrap_or_default();
    all.peek().is_none()
        || all.flat_map(|v| v.split(',')).any(|part| {
            let part = part.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
            part == kind || part == any || part == "*/*"
        })
}

/// The answer to one request: the HTTP status and the message. Null when there is nothing to say.
type Answer = (StatusCode, Value);
type Work = Pin<Box<dyn Future<Output = Answer> + Send>>;

impl Visit {
    /// Someone on the chat page, who has no MCP client. `only` names the servers to use.
    pub(crate) fn on_chat(
        state: AppState,
        snap: Arc<Snapshot>,
        key: Arc<VirtualKey>,
        only: Option<Vec<String>>,
    ) -> Self {
        Self {
            state,
            snap,
            token: String::new(),
            one: None,
            only,
            headers: Arc::default(),
            // An older version, as those servers' retries are then handled here.
            client: Client { version: LEGACY[0].into(), info: None, capabilities: Object::new() },
            scope: format!("c:{}:{}", key.org_id.simple(), key.id.simple()),
            key,
            script: None,
        }
    }

    fn caller(&self) -> Caller {
        Caller {
            scope: self.scope.clone(),
            user: self.key.user_id,
            headers: self.headers.clone(),
            client: self.client.clone(),
            brief: false,
        }
    }

    /// The servers at this address that the key may use at least part of.
    pub(crate) fn servers(&self) -> Vec<Arc<Server>> {
        let usable = |s: &Arc<Server>| {
            let named = self.one.as_ref().is_none_or(|n| *n == s.name)
                && self.only.as_ref().is_none_or(|all| all.contains(&s.name));
            let has_account = !matches!(s.auth, Auth::Personal) || self.key.user_id.is_some();
            named && has_account && (self.whole(s) || self.tools(s).next().is_some())
        };
        self.snap.mcp_for(self.key.org_id).filter(|s| usable(s)).cloned().collect()
    }

    /// Prompts and resources have no rules of their own, so they need access to all of a server.
    fn whole(&self, server: &Server) -> bool {
        self.key.tools.permits(&format!("{}/*", server.name))
    }

    pub(super) fn may_use(&self, server: &Server, tool: &Tool) -> bool {
        self.key.tools.permits(&format!("{}/{}", server.name, tool.name))
    }

    pub(crate) fn tools<'a>(&'a self, server: &'a Server) -> impl Iterator<Item = &'a Tool> {
        server.tools.iter().filter(|t| self.may_use(server, t))
    }

    /// The same visitor, for the calls a script makes. Nobody can be asked anything halfway.
    pub(super) fn scripted(&self, script: Uuid) -> Self {
        let mut visit = self.clone();
        if visit.client.is_modern() {
            visit.client.capabilities = Object::new();
        }
        visit.script = Some(script);
        visit
    }

    pub(crate) fn tool_list(&self) -> Vec<Value> {
        let mut out = if self.has_code_mode() { self.code_tools() } else { vec![] };
        for s in self.servers().into_iter().filter(|s| !s.code_mode) {
            for t in self.tools(&s) {
                let name = if self.one.is_some() { t.name.clone() } else { format!("{}{SEPARATOR}{}", s.name, t.name) };
                out.push(t.describe(name, &self.client.version));
            }
        }
        out
    }

    /// Finds the session named in the headers. It is a sealed description of the client, so every
    /// node can read it and none has to keep it.
    fn resume(&mut self) -> Result<(), Response> {
        if !SUPPORTED.contains(&self.client.version.as_str()) {
            return Err(unsupported(&Value::Null, &self.client.version));
        }
        let Some(sent) = self.headers.get(SESSION_HEADER) else { return Ok(()) };
        let read = || {
            let sealed = URL_SAFE_NO_PAD.decode(sent).ok()?;
            let session: Value = serde_json::from_slice(&self.state.vault.unseal(&sealed, SESSION).ok()?).ok()?;
            (session["key"].as_str()? == self.key.id.to_string()).then_some(session)
        };
        let Some(mut session) = read() else {
            return Err(refuse(StatusCode::NOT_FOUND, code::INVALID_REQUEST, "This session does not exist"));
        };
        self.scope = format!("s:{}", session["id"].as_str().unwrap_or_default());
        self.client = Client {
            version: session["version"].as_str().unwrap_or(LEGACY[2]).into(),
            info: Some(session["client"].take()).filter(Value::is_object),
            capabilities: session["capabilities"].as_object().cloned().unwrap_or_default(),
        };
        Ok(())
    }

    async fn post(mut self, message: Value) -> Response {
        let bad = |why: &str| refuse(StatusCode::BAD_REQUEST, code::INVALID_REQUEST, why);
        let mut message = match message {
            Value::Array(batch) => {
                if let Err(res) = self.resume() {
                    return res;
                }
                if self.client.version != LEGACY[2] || batch.is_empty() || batch.len() > MAX_BATCH {
                    return bad("Send one message at a time");
                }
                return self.batch(batch).await;
            }
            m @ Value::Object(_) => m,
            _ => return bad("A message must be a JSON object"),
        };
        let method = message["method"].as_str().map(str::to_owned);
        let id = message.get("id").cloned();
        if id.as_ref().is_some_and(|id| !id.is_string() && !id.is_number()) {
            return bad("`id` must be a string or a number");
        }
        let params = match message.get_mut("params").map(Value::take) {
            None | Some(Value::Null) => Object::new(),
            Some(Value::Object(p)) => p,
            Some(_) => return bad("`params` must be an object"),
        };
        if method.as_deref() == Some("initialize") {
            return match id {
                Some(id) => self.initialize(&id, &params),
                None => bad("`initialize` needs an `id`"),
            };
        }
        let modern =
            self.client.version == MODERN || params.get("_meta").is_some_and(|m| m.get(META_VERSION).is_some());
        let checked = if modern { self.introduce(&id, method.as_deref(), &params) } else { self.resume() };
        if let Err(res) = checked {
            return res;
        }
        let (Some(method), Some(id)) = (method, id.clone()) else {
            return self.other(message, id, params).await;
        };
        if modern && method == "subscriptions/listen" {
            let wants = params.get("notifications").is_some_and(|n| n["toolsListChanged"] == true);
            return self.listen(Some((id, wants)));
        }
        let (tx, rx) = mpsc::channel(64);
        let (json, sse) = (accepts(&self.headers, "application/json"), accepts(&self.headers, "text/event-stream"));
        let mut work: Work = Box::pin(self.answer(method, id, params, Some(tx)));
        if !modern {
            // In these versions, losing the connection does not mean that the client gave up.
            let running = tokio::spawn(work);
            work = Box::pin(async move {
                running.await.unwrap_or_else(|_| {
                    let message = "Something went wrong. The server log has details";
                    (StatusCode::INTERNAL_SERVER_ERROR, failure(&Value::Null, code::INTERNAL, message))
                })
            });
        }
        respond(work, rx, json, sse).await
    }

    /// Reads who a client is from a request that stands alone, and checks what the headers repeat.
    fn introduce(&mut self, id: &Option<Value>, method: Option<&str>, params: &Object) -> Result<(), Response> {
        let id = id.as_ref().unwrap_or(&Value::Null);
        let bad = |code, why: String| Err((StatusCode::BAD_REQUEST, Json(failure(id, code, why))).into_response());
        let empty = json!({});
        let meta = params.get("_meta").unwrap_or(&empty);
        let Some(version) = meta[META_VERSION].as_str() else {
            return bad(code::INVALID_PARAMS, format!("`_meta` must have {META_VERSION}"));
        };
        let header = |name| self.headers.get(name).and_then(header_text);
        if header(VERSION_HEADER).as_deref() != Some(version) {
            return bad(code::HEADER_MISMATCH, "The MCP-Protocol-Version header does not match the body".into());
        }
        if version != MODERN {
            return Err(unsupported(id, version));
        }
        // Notifications only have a method header.
        if method.is_some() && header(METHOD_HEADER).as_deref() != method {
            return bad(code::HEADER_MISMATCH, "The Mcp-Method header does not match the body".into());
        }
        if let Some(field) = method.and_then(named_by)
            && header(NAME_HEADER).as_deref() != params.get(field).and_then(Value::as_str)
        {
            return bad(code::HEADER_MISMATCH, "The Mcp-Name header does not match the body".into());
        }
        if id.is_null() {
            return Ok(());
        }
        let Some(capabilities) = meta[META_CAPABILITIES].as_object() else {
            return bad(code::INVALID_PARAMS, format!("`_meta` must have {META_CAPABILITIES}"));
        };
        let info = meta.get(META_CLIENT).filter(|i| i.is_object()).cloned();
        self.client = Client { version: MODERN.into(), info, capabilities: capabilities.clone() };
        Ok(())
    }

    /// Starts a session with an older client.
    fn initialize(mut self, id: &Value, params: &Object) -> Response {
        let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or_default();
        let version = if LEGACY.contains(&asked) { asked } else { LEGACY[0] };
        self.client.version = version.into();
        let all = params.get("capabilities").and_then(Value::as_object).cloned().unwrap_or_default();
        let whole = Client { version: version.into(), info: None, capabilities: all };
        // This travels in a header, so only what is needed goes in.
        let info = params.get("clientInfo").unwrap_or(&Value::Null);
        let short = |k: &str| info[k].as_str().map(|s| s.chars().take(100).collect::<String>());
        let session = json!({
            "id": Uuid::now_v7().simple().to_string(),
            "key": self.key.id,
            "version": version,
            "client": { "name": short("name").unwrap_or_default(), "version": short("version").unwrap_or_default() },
            "capabilities": whole.capabilities_for(false),
        });
        let sealed = URL_SAFE_NO_PAD.encode(self.state.vault.seal(session.to_string().as_bytes(), SESSION));
        let mut result = json!({
            "protocolVersion": version,
            "capabilities": self.capabilities(),
            "serverInfo": us(),
        });
        if let Some(text) = self.instructions() {
            result["instructions"] = text.into();
        }
        let mut res = Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response();
        res.headers_mut().insert(SESSION_HEADER, HeaderValue::from_str(&sealed).expect("base64 is a valid header"));
        res
    }

    fn capabilities(&self) -> Value {
        let mut out = json!({ "tools": { "listChanged": true } });
        // One server's other features, except for the parts that need a standing connection to it.
        if self.one.is_some()
            && let Some(s) = self.servers().first().filter(|s| self.whole(s))
        {
            for feature in ["prompts", "resources", "completions"] {
                if s.capabilities.get(feature).is_some() {
                    out[feature] = json!({});
                }
            }
        }
        out
    }

    pub(crate) fn instructions(&self) -> Option<String> {
        let servers = self.servers();
        let mut said = servers.iter().filter_map(|s| Some((s, s.instructions.as_ref()?)));
        if self.one.is_some() {
            return said.next().map(|(_, i)| i.clone());
        }
        let heading = |s: &Server| match s.code_mode {
            true => Self::code_heading(s),
            false => format!("# Tools starting with {}{SEPARATOR}", s.name),
        };
        let parts: Vec<_> = said.map(|(s, i)| format!("{}\n\n{i}", heading(s))).collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// Everything that is not a request: notifications, and answers to a server's questions.
    async fn other(self, mut message: Value, id: Option<Value>, params: Object) -> Response {
        if message["method"] == "notifications/cancelled" && !self.client.is_modern() {
            if let Some(id) = params.get("requestId") {
                // The request may be running on another node.
                let note = json!({ "cancel": self.scope, "id": id.to_string() });
                self.state.mcp.hear(&note.to_string());
                tell_nodes(&self.state.db, note).await;
            }
        } else if message.get("method").is_none() {
            let answers = message.get("result").is_some() || message.get("error").is_some();
            if id.is_none() || !answers || self.client.is_modern() {
                return refuse(StatusCode::BAD_REQUEST, code::INVALID_REQUEST, "This is not a request");
            }
            message.as_object_mut().expect("checked before").shift_remove("params");
            if let Err(f) = upstream::answer(&self.state, &self.servers(), &self.caller(), message).await {
                return refuse(f.status, code::INVALID_REQUEST, f.message);
            }
        }
        StatusCode::ACCEPTED.into_response()
    }

    /// Several messages at once, which only 2025-03-26 has.
    async fn batch(self, batch: Vec<Value>) -> Response {
        let one = |mut m: Value| {
            let visit = self.clone();
            async move {
                let params =
                    m.get_mut("params").and_then(|p| p.as_object_mut().map(std::mem::take)).unwrap_or_default();
                match (m["method"].as_str().map(str::to_owned), m.get("id").cloned()) {
                    (Some(method), Some(id)) => visit.answer(method, id, params, None).await.1,
                    (_, id) => {
                        visit.other(m, id, params).await;
                        Value::Null
                    }
                }
            }
        };
        let answers: Vec<Value> = join_all(batch.into_iter().map(one)).await;
        let answers: Vec<Value> = answers.into_iter().filter(|a| !a.is_null()).collect();
        if answers.is_empty() { StatusCode::ACCEPTED.into_response() } else { Json(answers).into_response() }
    }

    async fn answer(self, method: String, id: Value, params: Object, out: Option<Sender<Value>>) -> Answer {
        let version = self.client.version.clone();
        let stop = CancellationToken::new();
        let _running = (!self.client.is_modern())
            .then(|| Running::new(self.state.clone(), (self.scope.clone(), id.to_string()), stop.clone()));
        let reply = tokio::select! {
            r = self.run(&method, params, out) => r,
            () = stop.cancelled() => return (StatusCode::ACCEPTED, Value::Null),
        };
        match reply {
            Ok(r) => {
                (StatusCode::OK, json!({ "jsonrpc": "2.0", "id": id, "result": fit_result(&method, &version, r) }))
            }
            Err(e) => {
                let e = fit_error(&version, e);
                let status = match e["code"].as_i64() {
                    Some(code::NO_METHOD) if version == MODERN => StatusCode::NOT_FOUND,
                    Some(code::MISSING_CAPABILITY) if version == MODERN => StatusCode::BAD_REQUEST,
                    _ => StatusCode::OK,
                };
                (status, json!({ "jsonrpc": "2.0", "id": id, "error": e }))
            }
        }
    }

    async fn run(self, method: &str, params: Object, out: Option<Sender<Value>>) -> Reply {
        let no_method = || json!({ "code": code::NO_METHOD, "message": format!("{method} is not available here") });
        match method {
            "ping" if !self.client.is_modern() => Ok(json!({})),
            "server/discover" if self.client.is_modern() => {
                let mut result = json!({
                    "supportedVersions": SUPPORTED,
                    "capabilities": self.capabilities(),
                    "ttlMs": LIST_TTL.as_millis() as u64,
                    "cacheScope": "private",
                });
                if let Some(text) = self.instructions() {
                    result["instructions"] = text.into();
                }
                Ok(result)
            }
            "tools/list" => {
                // The whole list always fits on the first page.
                if params.get("cursor").is_some_and(|c| !c.is_null()) {
                    return Err(json!({ "code": code::INVALID_PARAMS, "message": "Unknown cursor" }));
                }
                let visit = self.with_tools().await;
                Ok(json!({ "tools": visit.tool_list(), "ttlMs": LIST_TTL.as_millis() as u64 }))
            }
            "tools/call" => self.with_tools().await.call_tool(params, out).await,
            "prompts/list"
            | "prompts/get"
            | "resources/list"
            | "resources/templates/list"
            | "resources/read"
            | "completion/complete" => {
                let servers = self.servers();
                let server = servers.first().filter(|s| self.one.is_some() && self.whole(s)).ok_or_else(no_method)?;
                let reply = self.ask(server, method, params, out.as_ref()).await;
                reply.unwrap_or_else(|f| Err(json!({ "code": code::INTERNAL, "message": f.message })))
            }
            _ => Err(no_method()),
        }
    }

    /// Some servers only say what they have to someone with credentials of their own. The first
    /// caller who sends them finds out for everyone.
    async fn with_tools(mut self) -> Self {
        let sends = |s: &Server| s.forward_headers.iter().any(|h| self.headers.contains_key(h));
        let unknown: Vec<Uuid> =
            self.servers().iter().filter(|s| s.version.is_none() && sends(s)).map(|s| s.id).collect();
        if !unknown.is_empty() {
            let caller = self.caller();
            let look = unknown.iter().map(|id| catalog::sync(&self.state, *id, Some(&caller)));
            let _ = tokio::time::timeout(Duration::from_secs(15), join_all(look)).await;
            self.snap = self.state.snapshot.load_full();
        }
        self
    }

    /// Sends a request on to a server. `Fail` is for when it could not answer at all.
    async fn ask(
        &self,
        server: &Arc<Server>,
        method: &str,
        mut params: Object,
        out: Option<&Sender<Value>>,
    ) -> Result<Reply, Fail> {
        let caller = self.caller();
        for _ in 0..10 {
            let reply = upstream::request(&self.state, server, &caller, method, &params, out).await?;
            let waits =
                |r: &Value| r["resultType"] == "input_required" && (self.script.is_some() || !self.client.is_modern());
            let Ok(r) = &reply else { return Ok(reply) };
            if !waits(r) {
                return Ok(reply);
            }
            // An older client cannot be asked this way. But servers also use it to be called again.
            let asks = r["inputRequests"].as_object().is_some_and(|q| !q.is_empty());
            if asks || r["requestState"].is_null() {
                break;
            }
            params.insert("requestState".into(), r["requestState"].clone());
        }
        let why = match self.script {
            Some(_) => "needs input, which a script cannot give it",
            None => "needs input that this client cannot give it, because the client uses an older MCP version",
        };
        Err(Fail::new(StatusCode::BAD_GATEWAY, format!("{} {why}", server.name)))
    }

    pub(crate) async fn call_tool(self, params: Object, out: Option<Sender<Value>>) -> Reply {
        let asked = params.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
        if let Some(answer) = self.call_code_tool(&asked, &params).await {
            return Ok(answer);
        }
        let servers = self.servers();
        let found = match (&self.one, asked.split_once(SEPARATOR)) {
            (Some(_), _) => servers.first().map(|s| (s, asked.as_str())),
            (None, Some((server, tool))) => servers.iter().find(|s| s.name == server).map(|s| (s, tool)),
            (None, None) => None,
        };
        let found = found.and_then(|(s, name)| Some((s, self.tools(s).find(|t| t.name == name)?.name.clone())));
        let Some((server, tool)) = found else {
            let message = format!("There is no tool called {asked}, or this key may not use it");
            return Err(json!({ "code": code::INVALID_PARAMS, "message": message }));
        };
        self.perform(server, tool, params, out.as_ref()).await
    }

    /// Calls a tool the key may use, within its limits, and logs it.
    pub(super) async fn perform(
        &self,
        server: &Arc<Server>,
        tool: String,
        mut params: Object,
        out: Option<&Sender<Value>>,
    ) -> Reply {
        let started = Instant::now();
        params.insert("name".into(), tool.clone().into());
        // We never offer to run a tool as a task, so asking for that has no effect.
        params.shift_remove("task");

        let key = &self.key;
        let settings = self.snap.org(key.org_id);
        let arguments = params.get("arguments").map(Value::to_string).unwrap_or_else(|| "{}".into());
        let entry = Entry {
            id: Uuid::now_v7(),
            parent_id: self.script,
            org_id: key.org_id,
            team_id: key.team_id,
            user_id: key.user_id,
            key_id: key.id,
            key_name: key.name.clone(),
            api: Api::Tool,
            requested_model: format!("{}/{tool}", server.name).chars().take(500).collect(),
            provider: Some(server.name.clone()),
            model: Some(tool),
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
            request_bytes: arguments.len(),
            request: settings.log_content.then(|| arguments.into()),
            headers: settings.log_headers.then(|| describe_headers(&self.headers)),
            limits: key.tool_limits.clone(),
            receipt: None,
        };
        let mut log = Log::new(self.state.clone(), started, entry);
        // Problems are told to the model as the tool's result. It can then explain them or try
        // something else, while a protocol error often just ends the conversation.
        let problem = |message: &str| Ok(json!({ "content": [{ "type": "text", "text": message }], "isError": true }));
        if let Err(refusal) = self.state.limits.admit(&key.tool_limits).await {
            let (status, message) = match refusal {
                Refusal::Over { limit, wait } => (StatusCode::TOO_MANY_REQUESTS, limit.describe(wait)),
                Refusal::Unavailable => {
                    let message = "A strict limit applies to this key, and usage cannot be checked right now";
                    (StatusCode::SERVICE_UNAVAILABLE, message.to_owned())
                }
            };
            log.finish(status, Some(message.clone()));
            return problem(&message);
        }
        match self.ask(server, "tools/call", params, out).await {
            Err(f) => {
                log.finish(f.status, Some(f.message.clone()));
                problem(&f.message)
            }
            Ok(reply) => {
                let (body, error) = match &reply {
                    Ok(r) => (r, (r["isError"] == true).then(|| "The tool reported an error".to_owned())),
                    Err(e) => (e, Some(e["message"].as_str().unwrap_or("The server reported an error").to_owned())),
                };
                if settings.log_content {
                    let mut capture = Capture::default();
                    capture.push(Bytes::from(body.to_string()));
                    log.entry().response = Some((Api::Tool, capture));
                }
                log.finish(StatusCode::OK, error);
                reply
            }
        }
    }

    /// A stream that says when the list of tools changes. `request` is the id of the request that
    /// asked for it and whether it wants this, for clients without sessions.
    fn listen(self, request: Option<(Value, bool)>) -> Response {
        let mut queue = VecDeque::new();
        if let Some((id, wants)) = &request {
            let granted = if *wants { json!({ "toolsListChanged": true }) } else { json!({}) };
            queue.push_back(event(&json!({
                "jsonrpc": "2.0",
                "method": "notifications/subscriptions/acknowledged",
                "params": { "_meta": { META_SUBSCRIPTION: id }, "notifications": granted },
            })));
        }
        let listener = Listener {
            seen: self.fingerprint(),
            changes: self.state.changed.subscribe(),
            closing: self.state.closing.clone(),
            visit: self,
            request,
            queue,
            done: false,
        };
        event_stream(stream::unfold(listener, |mut l| async move { l.next().await.map(|b| (b, l)) }))
    }

    fn fingerprint(&self) -> u64 {
        let mut h = DefaultHasher::new();
        Value::from(self.tool_list()).to_string().hash(&mut h);
        h.finish()
    }
}

fn unsupported(id: &Value, version: &str) -> Response {
    let mut body = failure(id, code::UNSUPPORTED_VERSION, "Unsupported protocol version");
    body["error"]["data"] = json!({ "supported": SUPPORTED, "requested": version });
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

/// Forgets how to cancel a request once it is over.
pub(crate) struct Running {
    state: AppState,
    place: (String, String),
}

impl Running {
    /// From now on, `Mcp::hear` can cancel `stop` when it is told of this place.
    pub(crate) fn new(state: AppState, place: (String, String), stop: CancellationToken) -> Self {
        state.mcp.running.lock().unwrap().insert(place.clone(), stop);
        Self { state, place }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.state.mcp.running.lock().unwrap().remove(&self.place);
    }
}

struct Listener {
    visit: Visit,
    request: Option<(Value, bool)>,
    changes: watch::Receiver<i64>,
    closing: CancellationToken,
    seen: u64,
    queue: VecDeque<Bytes>,
    done: bool,
}

impl Listener {
    async fn next(&mut self) -> Option<Bytes> {
        loop {
            if let Some(b) = self.queue.pop_front() {
                return Some(b);
            }
            if self.done {
                return None;
            }
            tokio::select! {
                () = self.closing.cancelled() => self.end(),
                changed = self.changes.changed() => {
                    self.visit.snap = self.visit.state.snapshot.load_full();
                    let key = self.visit.snap.key(&self.visit.token).cloned();
                    let (Some(key), Ok(())) = (key, changed) else {
                        self.end();
                        continue;
                    };
                    self.visit.key = key;
                    let now = self.visit.fingerprint();
                    if now != self.seen && self.request.as_ref().is_none_or(|(_, wants)| *wants) {
                        let mut note = json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" });
                        if let Some((id, _)) = &self.request {
                            note["params"] = json!({ "_meta": { META_SUBSCRIPTION: id } });
                        }
                        self.queue.push_back(event(&note));
                    }
                    self.seen = now;
                }
                () = tokio::time::sleep(KEEP_ALIVE) => return Some(Bytes::from_static(b": keepalive\n\n")),
            }
        }
    }

    fn end(&mut self) {
        self.done = true;
        if let Some((id, _)) = &self.request {
            let mut result = fit_result("", MODERN, json!({}));
            result["_meta"][META_SUBSCRIPTION] = id.clone();
            self.queue.push_back(event(&json!({ "jsonrpc": "2.0", "id": id, "result": result })));
        }
    }
}

fn event(message: &Value) -> Bytes {
    format!("event: message\ndata: {message}\n\n").into()
}

fn event_stream(events: impl stream::Stream<Item = Bytes> + Send + 'static) -> Response {
    let body = Body::from_stream(futures_util::StreamExt::map(events, Ok::<_, std::convert::Infallible>));
    let headers = [
        (header::CONTENT_TYPE, "text/event-stream"),
        (header::CACHE_CONTROL, "no-cache, no-transform"),
        // Otherwise nginx holds events back.
        (header::HeaderName::from_static("x-accel-buffering"), "no"),
    ];
    (headers, body).into_response()
}

/// Answers with plain JSON when that is quick and there is nothing else to say, and with a stream
/// otherwise. The work belongs to the response, so it stops if the client leaves.
async fn respond(mut work: Work, mut rx: Receiver<Value>, json: bool, sse: bool) -> Response {
    let mut queue = VecDeque::new();
    let deadline = tokio::time::sleep(PATIENCE);
    tokio::pin!(deadline);
    let done = loop {
        tokio::select! {
            biased;
            Some(m) = rx.recv() => {
                if sse {
                    queue.push_back(event(&m));
                    break None;
                }
            }
            answer = &mut work => break Some(answer),
            () = &mut deadline, if sse => break None,
        }
    };
    if let Some((status, reply)) = &done {
        while let Ok(m) = rx.try_recv() {
            queue.push_back(event(&m));
        }
        if reply.is_null() {
            return StatusCode::ACCEPTED.into_response();
        }
        if !sse || (json && queue.is_empty()) {
            return (*status, Json(reply)).into_response();
        }
        queue.push_back(event(reply));
    }
    let start = (done.is_none().then_some(work), rx, queue);
    event_stream(stream::unfold(start, |(mut work, mut rx, mut queue)| async move {
        loop {
            if let Some(b) = queue.pop_front() {
                return Some((b, (work, rx, queue)));
            }
            tokio::select! {
                biased;
                Some(m) = rx.recv() => queue.push_back(event(&m)),
                (_, reply) = work.as_mut()? => {
                    work = None;
                    while let Ok(m) = rx.try_recv() {
                        queue.push_back(event(&m));
                    }
                    if !reply.is_null() {
                        queue.push_back(event(&reply));
                    }
                }
                () = tokio::time::sleep(KEEP_ALIVE) => queue.push_back(Bytes::from_static(b": keepalive\n\n")),
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_accept_headers() {
        let h = |v: &str| HeaderMap::from_iter([(header::ACCEPT, HeaderValue::from_str(v).unwrap())]);
        assert!(accepts(&HeaderMap::new(), "text/event-stream"));
        assert!(accepts(&h("application/json, text/event-stream;q=0.5"), "text/event-stream"));
        assert!(accepts(&h("*/*"), "application/json") && accepts(&h("text/*"), "text/event-stream"));
        assert!(!accepts(&h("application/json"), "text/event-stream"));
    }
}
