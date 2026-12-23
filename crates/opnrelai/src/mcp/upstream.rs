//! Our side as a client of MCP servers.
use super::{
    Auth, Client, LEGACY, META_CAPABILITIES, META_CLIENT, META_LOG_LEVEL, META_VERSION, METHOD_HEADER, MODERN,
    NAME_HEADER, Object, SESSION_HEADER, Server, VERSION_HEADER, catalog, code, header_value, named_by, now, oauth, us,
};
use crate::{
    relay::holds_our_key,
    sse::{self, Splitter},
    state::AppState,
};
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::mpsc::Sender;
use uuid::Uuid;

const MAX_REPLY: usize = 64 * 1024 * 1024;
const LAST_EVENT: HeaderName = HeaderName::from_static("last-event-id");
/// How often to pick up a stream again that the server closed before it was done.
const MAX_RESUMES: u32 = 100;

/// On whose behalf a server is called.
#[derive(Clone)]
pub struct Caller {
    /// Requests with the same scope share a session, on servers that have those.
    pub scope: String,
    /// Whose OAuth account to use on servers where everyone has their own.
    pub user: Option<Uuid>,
    /// What the caller sent, for headers that are passed on.
    pub headers: Arc<HeaderMap>,
    pub client: Client,
    /// The session is over after this, so no other node needs to know about it.
    pub brief: bool,
}

/// Why a server gave no answer. The message is for the caller.
#[derive(Debug, Clone)]
pub struct Fail {
    pub status: StatusCode,
    pub message: String,
}

impl Fail {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self { status, message: message.into() }
    }

    fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, message)
    }

    pub fn login(server: &Server, caller: Option<Uuid>) -> Self {
        let message = match (&server.auth, caller) {
            (Auth::Personal, None) => {
                format!("{} needs each person's own account, so it only works with a personal key", server.name)
            }
            (Auth::Personal, _) => format!(
                "Your {} account is not connected. Connect it on the Connections page of the gateway, then try again",
                server.name
            ),
            _ => format!("{} is not connected. An administrator has to connect it", server.name),
        };
        Self::new(StatusCode::UNAUTHORIZED, message)
    }
}

/// A JSON-RPC result, or a JSON-RPC error from the server.
pub type Reply = Result<Value, Value>;

enum Trouble {
    Fail(Fail),
    /// It answered with a server error, which some also do when they do not know a request.
    Failing(Fail),
    Unauthorized,
    /// With what the server said about signing in.
    Forbidden(String),
    /// The server no longer knows this session.
    SessionGone(Box<Session>),
    /// It does not speak the kind of MCP we tried.
    OtherVersion,
    /// Headers did not match its current tools.
    Stale,
}

impl From<Fail> for Trouble {
    fn from(f: Fail) -> Self {
        Self::Fail(f)
    }
}

/// An open session with a server, or the place for one.
pub struct Slot {
    session: tokio::sync::Mutex<Option<Session>>,
    used: Mutex<Instant>,
}

impl Slot {
    pub fn idle(&self) -> Duration {
        self.used.lock().unwrap().elapsed()
    }
}

#[derive(Clone)]
struct Session {
    version: String,
    /// Servers that keep no state give none.
    id: Option<HeaderValue>,
    /// What the server said in the handshake, if this node was there.
    hello: Value,
}

/// Everything about one request except the server's changing circumstances.
struct Ask<'a> {
    state: &'a AppState,
    caller: &'a Caller,
    method: &'a str,
    params: &'a Object,
    out: Option<&'a Sender<Value>>,
}

/// Sends a request and waits for the reply. Progress, and questions the server has for the client,
/// go to `out`. `server/discover` works with every version, and returns the handshake for old ones.
pub async fn request(
    state: &AppState,
    server: &Arc<Server>,
    caller: &Caller,
    method: &str,
    params: &Object,
    out: Option<&Sender<Value>>,
) -> Result<Reply, Fail> {
    let ask = Ask { state, caller, method, params, out };
    let mut server = server.clone();
    let remembered = state.mcp.versions.lock().unwrap().get(&server.id).cloned();
    let mut version = remembered.or_else(|| server.version.clone());
    let (mut renewed, mut reopened, mut looked, mut reloaded) = (false, false, false, false);
    loop {
        let (headers, token) = credentials(state, &server, caller).await?;
        let result = match version.as_deref() {
            None => {
                looked = true;
                let discover = Ask { method: "server/discover", params: &Object::new(), out: None, ..ask };
                let modern = match modern(&discover, &server, &headers).await {
                    Err(t @ (Trouble::Unauthorized | Trouble::Forbidden(_) | Trouble::Fail(_))) => Err(t),
                    Ok(Ok(v)) => Ok(lists_modern(&v["supportedVersions"])),
                    Ok(Err(e)) => Ok(lists_modern(&e["data"]["supported"])),
                    Err(_) => Ok(false),
                };
                match modern {
                    Ok(modern) => {
                        let found = if modern { MODERN } else { LEGACY[0] };
                        state.mcp.versions.lock().unwrap().insert(server.id, found.into());
                        version = Some(found.into());
                        continue;
                    }
                    Err(t) => Err(t),
                }
            }
            Some(MODERN) => modern(&ask, &server, &headers).await,
            Some(_) => legacy(&ask, &server, &headers).await,
        };
        let name = &server.name;
        match result {
            Ok(reply) => return Ok(reply),
            Err(Trouble::Fail(f) | Trouble::Failing(f)) => return Err(f),
            Err(Trouble::Unauthorized) => {
                let Some(token) = token.filter(|_| !renewed) else {
                    return Err(if server.uses_oauth() {
                        Fail::login(&server, caller.user)
                    } else {
                        Fail::new(StatusCode::UNAUTHORIZED, format!("{name} rejected the credentials set for it"))
                    });
                };
                renewed = true;
                oauth::renew(state, &server, caller.user, Some(&token)).await?;
            }
            Err(Trouble::Forbidden(challenge)) => {
                let scope = oauth::challenge(&challenge, "scope").filter(|_| token.is_some());
                let Some(scope) = scope else {
                    return Err(Fail::new(StatusCode::FORBIDDEN, format!("{name} does not allow this")));
                };
                oauth::want_scope(state, &server, caller.user, &scope).await;
                let message =
                    format!("{name} needs more permission for this ({scope}). Connect the account again to grant it");
                return Err(Fail::new(StatusCode::FORBIDDEN, message));
            }
            Err(Trouble::SessionGone(gone)) if !reopened => {
                reopened = true;
                give_up(state, &server, &scope_for(&server, caller), &gone).await;
            }
            Err(Trouble::OtherVersion) if !looked => {
                state.mcp.versions.lock().unwrap().remove(&server.id);
                version = None;
            }
            Err(Trouble::Stale) if !reloaded && !caller.brief => {
                reloaded = true;
                let _ = Box::pin(catalog::sync(state, server.id, Some(caller))).await;
                server = state.snapshot.load().mcp_server(server.id).cloned().unwrap_or(server);
            }
            Err(Trouble::Stale) => return Err(Fail::bad(format!("{name} rejected the headers sent with this call"))),
            Err(Trouble::SessionGone(_)) => return Err(Fail::bad(format!("{name} ends every session right away"))),
            Err(Trouble::OtherVersion) => {
                return Err(Fail::bad(format!("{name} does not answer like an MCP server. Check its URL")));
            }
        }
    }
}

fn lists_modern(versions: &Value) -> bool {
    versions.as_array().is_some_and(|l| l.iter().any(|v| v == MODERN))
}

/// Headers the caller sent that this server is to have.
fn forwarded(server: &Server, incoming: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for name in &server.forward_headers {
        for v in incoming.get_all(name).iter().filter(|v| !holds_our_key(v)) {
            out.append(name, v.clone());
        }
    }
    out
}

/// Headers to sign in with, and the OAuth token among them.
async fn credentials(
    state: &AppState,
    server: &Arc<Server>,
    caller: &Caller,
) -> Result<(HeaderMap, Option<String>), Fail> {
    let theirs = forwarded(server, &caller.headers);
    let mut out = HeaderMap::new();
    let mut token = None;
    match &server.auth {
        Auth::None => {}
        Auth::Headers(list) => out.extend(list.iter().cloned()),
        Auth::Shared | Auth::Personal => {
            if !theirs.contains_key(header::AUTHORIZATION) {
                let t = oauth::token(state, server, caller.user).await?;
                let mut value = HeaderValue::from_str(&format!("Bearer {t}"))
                    .map_err(|_| Fail::bad(format!("{} issued an unusable token", server.name)))?;
                value.set_sensitive(true);
                out.insert(header::AUTHORIZATION, value);
                token = Some(t);
            }
        }
    }
    for name in theirs.keys() {
        out.remove(name);
    }
    out.extend(theirs);
    Ok((out, token))
}

async fn send(
    state: &AppState,
    server: &Server,
    headers: &HeaderMap,
    extra: impl IntoIterator<Item = (HeaderName, HeaderValue)>,
    body: &Value,
) -> Result<reqwest::Response, Fail> {
    let mut headers = headers.clone();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(header::ACCEPT, HeaderValue::from_static("application/json, text/event-stream"));
    headers.extend(extra);
    state.http.post(&server.url).headers(headers).body(body.to_string()).send().await.map_err(|e| lost(server, e))
}

fn lost(server: &Server, e: reqwest::Error) -> Fail {
    let timeout = e.is_timeout();
    tracing::warn!(server = server.name, "MCP request failed: {:#}", anyhow::Error::from(e));
    if timeout {
        Fail::new(StatusCode::GATEWAY_TIMEOUT, format!("{} took too long to respond", server.name))
    } else {
        Fail::bad(format!("Could not reach {}", server.name))
    }
}

async fn read_all(server: &Server, mut res: reqwest::Response) -> Result<Bytes, Fail> {
    let mut out = Vec::new();
    while let Some(c) = res.chunk().await.map_err(|e| lost(server, e))? {
        out.extend_from_slice(&c);
        if out.len() > MAX_REPLY {
            return Err(Fail::bad(format!("The reply from {} is too large", server.name)));
        }
    }
    Ok(out.into())
}

/// Takes care of refusals that mean the same in every version. The rest come back with the error
/// in their body, if there is one.
async fn refused(server: &Server, res: reqwest::Response) -> Result<(StatusCode, Option<Value>, Bytes), Trouble> {
    let status = res.status();
    let challenge = || {
        let all = res.headers().get_all(header::WWW_AUTHENTICATE);
        all.iter().filter_map(|v| v.to_str().ok()).collect::<Vec<_>>().join(", ")
    };
    match status.as_u16() {
        401 => return Err(Trouble::Unauthorized),
        403 => return Err(Trouble::Forbidden(challenge())),
        300..=399 => {
            let to = res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).unwrap_or("another address");
            return Err(Fail::bad(format!("{} redirects to {to}. Use that as its URL instead", server.name)).into());
        }
        429 => return Err(Fail::new(status, format!("{} is receiving too many requests", server.name)).into()),
        500.. => {
            let message = format!("{} failed with HTTP {}", server.name, status.as_u16());
            return Err(Trouble::Failing(Fail::bad(message)));
        }
        _ => {}
    }
    let body = read_all(server, res).await?;
    let error = serde_json::from_slice::<Value>(&body).ok().and_then(|mut v| v.get_mut("error").map(Value::take));
    Ok((status, error.filter(|e| e["code"].is_i64()), body))
}

/// The client's `_meta` without what belongs to its own connection. Clients that share a session may
/// pick the same progress token, so it is replaced with the id of our request.
fn plain_meta(params: &Object, id: &Value) -> Object {
    let mut meta = params.get("_meta").and_then(Value::as_object).cloned().unwrap_or_default();
    for key in [META_VERSION, META_CLIENT, META_CAPABILITIES] {
        meta.shift_remove(key);
    }
    if let Some(token) = meta.get_mut("progressToken") {
        *token = id.clone();
    }
    meta
}

fn new_id() -> Value {
    Uuid::now_v7().simple().to_string().into()
}

async fn modern(ask: &Ask<'_>, server: &Arc<Server>, headers: &HeaderMap) -> Result<Reply, Trouble> {
    let id = new_id();
    let mut meta = plain_meta(ask.params, &id);
    meta.insert(META_VERSION.into(), MODERN.into());
    meta.insert(META_CLIENT.into(), ask.caller.client.info.clone().unwrap_or_else(us));
    meta.insert(META_CAPABILITIES.into(), ask.caller.client.capabilities_for(true).into());
    let mut params = ask.params.clone();
    params.insert("_meta".into(), meta.into());
    let mut extra = vec![(VERSION_HEADER, HeaderValue::from_static(MODERN)), (METHOD_HEADER, header_value(ask.method))];
    if let Some(name) = named_by(ask.method).and_then(|field| params.get(field)?.as_str()) {
        extra.push((NAME_HEADER, header_value(name)));
        if ask.method == "tools/call"
            && let Some(tool) = server.tools.iter().find(|t| t.name == name)
        {
            extra.extend(tool.headers_for(params.get("arguments").unwrap_or(&Value::Null)));
        }
    }
    let body = json!({ "jsonrpc": "2.0", "id": id, "method": ask.method, "params": params });
    let res = send(ask.state, server, headers, extra, &body).await?;
    if res.status().is_success() {
        return Reading { ask, server, headers, session: None, id: &id }.reply(res).await;
    }
    let (status, error, _) = refused(server, res).await?;
    match error {
        Some(e) => match (status.as_u16(), e["code"].as_i64().unwrap_or_default()) {
            (_, code::UNSUPPORTED_VERSION) => Err(Trouble::OtherVersion),
            (_, code::HEADER_MISMATCH) => Err(Trouble::Stale),
            (_, code::MISSING_CAPABILITY) | (404, code::NO_METHOD) | (400, code::INVALID_PARAMS) => Ok(Err(e)),
            _ => Err(Trouble::OtherVersion),
        },
        None => Err(Trouble::OtherVersion),
    }
}

fn session_headers(s: &Session) -> Vec<(HeaderName, HeaderValue)> {
    let version = HeaderValue::from_str(&s.version).expect("one of the versions we know");
    let id = s.id.clone().map(|id| (SESSION_HEADER, id));
    std::iter::once((VERSION_HEADER, version)).chain(id).collect()
}

async fn legacy(ask: &Ask<'_>, server: &Arc<Server>, headers: &HeaderMap) -> Result<Reply, Trouble> {
    let session = open(ask, server, headers).await?;
    if ask.method == "server/discover" {
        return Ok(Ok(session.hello));
    }
    let mut params = ask.params.clone();
    let id = new_id();
    let mut meta = plain_meta(ask.params, &id);
    meta.shift_remove(META_LOG_LEVEL);
    if meta.is_empty() {
        params.shift_remove("_meta");
    } else {
        params.insert("_meta".into(), meta.into());
    }
    let body = json!({ "jsonrpc": "2.0", "id": id, "method": ask.method, "params": params });
    let mut abandoned = Abandoned {
        state: ask.state.clone(),
        server: server.clone(),
        headers: headers.clone(),
        session: session.clone(),
        id: Some(id.clone()),
    };
    let result = async {
        let res = send(ask.state, server, headers, session_headers(&session), &body).await?;
        if res.status().is_success() {
            return Reading { ask, server, headers, session: Some(&session), id: &id }.reply(res).await;
        }
        let (status, error, body) = refused(server, res).await?;
        // Servers disagree on how to say that a session is unknown.
        let about_session = || String::from_utf8_lossy(&body).to_lowercase().contains("session");
        match (status.as_u16(), error) {
            (404, _) if session.id.is_some() => Err(Trouble::SessionGone(Box::new(session.clone()))),
            (400, _) if session.id.is_some() && about_session() => Err(Trouble::SessionGone(Box::new(session.clone()))),
            (_, Some(e)) => Ok(Err(e)),
            _ => Err(Fail::bad(format!("{} answered with HTTP {}", server.name, status.as_u16())).into()),
        }
    }
    .await;
    abandoned.id = None;
    result
}

/// Tells an older server to stop when nobody is waiting for the answer any more. Newer ones notice
/// that the connection has closed.
struct Abandoned {
    state: AppState,
    server: Arc<Server>,
    headers: HeaderMap,
    session: Session,
    id: Option<Value>,
}

impl Drop for Abandoned {
    fn drop(&mut self) {
        let Some(id) = self.id.take() else { return };
        let (state, server, headers) = (self.state.clone(), self.server.clone(), std::mem::take(&mut self.headers));
        let extra = session_headers(&self.session);
        tokio::spawn(async move {
            let params = json!({ "requestId": id, "reason": "The client no longer needs this" });
            let body = json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": params });
            let _ = send(&state, &server, &headers, extra, &body).await;
        });
    }
}

/// The session for this caller, opened if need be. Requests that arrive meanwhile wait for it.
async fn open(ask: &Ask<'_>, server: &Arc<Server>, headers: &HeaderMap) -> Result<Session, Trouble> {
    let (state, caller) = (ask.state, ask.caller);
    let scope = scope_for(server, caller);
    let slot = {
        let mut slots = state.mcp.sessions.lock().unwrap();
        let empty = || Arc::new(Slot { session: Default::default(), used: Mutex::new(now()) });
        slots.entry((scope.clone(), server.id)).or_insert_with(empty).clone()
    };
    *slot.used.lock().unwrap() = now();
    let mut place = slot.session.lock().await;
    if let Some(s) = &*place {
        return Ok(s.clone());
    }
    if !caller.brief
        && let Some(s) = find_session(state, server.id, &scope).await
    {
        return Ok(place.insert(s).clone());
    }

    let id = new_id();
    let client = &caller.client;
    let params = json!({
        "protocolVersion": LEGACY[0],
        "capabilities": client.capabilities_for(false),
        "clientInfo": client.info.clone().unwrap_or_else(us),
    });
    let body = json!({ "jsonrpc": "2.0", "id": id, "method": "initialize", "params": params });
    let res = send(state, server, headers, [], &body).await?;
    if !res.status().is_success() {
        refused(server, res).await?;
        return Err(Trouble::OtherVersion);
    }
    let given = res.headers().get(SESSION_HEADER).cloned();
    let quiet = Ask { out: None, ..*ask };
    let reading = Reading { ask: &quiet, server, headers, session: None, id: &id };
    let Ok(hello) = reading.reply(res).await? else { return Err(Trouble::OtherVersion) };
    let version = hello["protocolVersion"].as_str().unwrap_or_default().to_owned();
    if !LEGACY.contains(&version.as_str()) {
        let message = format!("{} speaks MCP {version}, which is not supported", server.name);
        return Err(Fail::bad(message).into());
    }
    let session = Session { version, id: given, hello };
    let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    send(state, server, headers, session_headers(&session), &ready).await?;
    if let (Some(id), false) = (&session.id, caller.brief) {
        let saved = sqlx::query(
            "insert into mcp_sessions (scope, server_id, session_enc, version) values ($1, $2, $3, $4)
             on conflict (scope, server_id) do update
                set session_enc = excluded.session_enc, version = excluded.version, used_at = now()",
        )
        .bind(&scope)
        .bind(server.id)
        .bind(state.vault.seal(id.as_bytes(), server.id.as_bytes()))
        .bind(&session.version)
        .execute(&state.db)
        .await;
        if let Err(e) = saved {
            tracing::warn!(server = server.name, "other nodes will not find this MCP session: {e}");
        }
    }
    Ok(place.insert(session).clone())
}

/// Callers who pass on different credentials must not end up in one session.
fn scope_for(server: &Server, caller: &Caller) -> String {
    let passed = forwarded(server, &caller.headers);
    if passed.is_empty() {
        return caller.scope.clone();
    }
    let mut hash = Sha256::new();
    for (n, v) in &passed {
        hash.update(n.as_str());
        hash.update([0]);
        hash.update(v.as_bytes());
        hash.update([0]);
    }
    format!("{}/{}", caller.scope, hex::encode(&hash.finalize()[..16]))
}

async fn find_session(state: &AppState, server: Uuid, scope: &str) -> Option<Session> {
    let row: Option<(Vec<u8>, String)> = sqlx::query_as(
        "update mcp_sessions set used_at = now() where scope = $1 and server_id = $2 returning session_enc, version",
    )
    .bind(scope)
    .bind(server)
    .fetch_optional(&state.db)
    .await
    .unwrap_or_default();
    let (sealed, version) = row?;
    let id = HeaderValue::from_bytes(&state.vault.unseal(&sealed, server.as_bytes()).ok()?).ok()?;
    Some(Session { version, id: Some(id), hello: Value::Null })
}

/// Drops a session that stopped working, unless another request or node has replaced it already.
async fn give_up(state: &AppState, server: &Server, scope: &str, gone: &Session) {
    let slot = state.mcp.sessions.lock().unwrap().get(&(scope.to_owned(), server.id)).cloned();
    if let Some(slot) = slot {
        slot.session.lock().await.take_if(|s| s.id == gone.id);
    }
    let stored: Option<Vec<u8>> =
        sqlx::query_scalar("select session_enc from mcp_sessions where scope = $1 and server_id = $2")
            .bind(scope)
            .bind(server.id)
            .fetch_optional(&state.db)
            .await
            .unwrap_or_default();
    let Some(sealed) = stored else { return };
    let id = state.vault.unseal(&sealed, server.id.as_bytes()).ok();
    if id.as_deref() == gone.id.as_ref().map(HeaderValue::as_bytes) {
        let _ = sqlx::query("delete from mcp_sessions where scope = $1 and server_id = $2 and session_enc = $3")
            .bind(scope)
            .bind(server.id)
            .bind(sealed)
            .execute(&state.db)
            .await;
    }
}

/// Whether a session's scope is this one, or this one with forwarded credentials.
fn within(scope: &str, base: &str) -> bool {
    scope.strip_prefix(base).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

async fn forget_session(state: &AppState, server: &Server, scope: &str) {
    state.mcp.sessions.lock().unwrap().retain(|(s, id), _| *id != server.id || !within(s, scope));
    let _ =
        sqlx::query("delete from mcp_sessions where server_id = $1 and (scope = $2 or starts_with(scope, $2 || '/'))")
            .bind(server.id)
            .bind(scope)
            .execute(&state.db)
            .await;
}

/// Closes every session this caller has with these servers.
pub async fn hang_up(state: &AppState, servers: &[Arc<Server>], caller: &Caller) {
    for server in servers {
        let scope = scope_for(server, caller);
        let slot = state.mcp.sessions.lock().unwrap().get(&(scope.clone(), server.id)).cloned();
        let session = match slot {
            Some(s) => s.session.lock().await.clone(),
            None if caller.brief => None,
            None => find_session(state, server.id, &scope).await,
        };
        let Some(session) = session else { continue };
        forget_session(state, server, &caller.scope).await;
        if session.id.is_none() {
            continue;
        }
        if let Ok((mut headers, _)) = credentials(state, server, caller).await {
            headers.extend(session_headers(&session));
            let request = state.http.delete(&server.url).headers(headers).timeout(Duration::from_secs(10));
            tokio::spawn(async move { request.send().await.map(drop) });
        }
    }
}

/// Passes the client's answer to a question back to the server that asked. The question's id says
/// which one that was, so the answer may arrive at any node.
pub async fn answer(
    state: &AppState,
    servers: &[Arc<Server>],
    caller: &Caller,
    mut message: Value,
) -> Result<(), Fail> {
    let lost = || Fail::new(StatusCode::BAD_REQUEST, "This answers a question that was not asked");
    let id = message["id"].as_str().ok_or_else(lost)?;
    let (server, id) = id.split_once(':').ok_or_else(lost)?;
    let server = servers.iter().find(|s| s.id.simple().to_string() == server).ok_or_else(lost)?;
    let id: Value = serde_json::from_str(id).map_err(|_| lost())?;
    message["id"] = id;
    let scope = scope_for(server, caller);
    let slot = state.mcp.sessions.lock().unwrap().get(&(scope.clone(), server.id)).cloned();
    let here = match slot {
        Some(s) => s.session.lock().await.clone(),
        None => None,
    };
    let session = match here {
        Some(s) => s,
        None => find_session(state, server.id, &scope).await.ok_or_else(lost)?,
    };
    let (headers, _) = credentials(state, server, caller).await?;
    let res = send(state, server, &headers, session_headers(&session), &message).await?;
    if res.status().is_success() {
        Ok(())
    } else {
        Err(Fail::bad(format!("{} did not accept the answer", server.name)))
    }
}

/// Follows the reply to one request.
struct Reading<'a> {
    ask: &'a Ask<'a>,
    server: &'a Arc<Server>,
    headers: &'a HeaderMap,
    /// Only for servers that have sessions.
    session: Option<&'a Session>,
    id: &'a Value,
}

impl Reading<'_> {
    async fn reply(&self, mut res: reqwest::Response) -> Result<Reply, Trouble> {
        let broken = || Fail::bad(format!("The reply from {} broke off", self.server.name));
        let is_stream = |r: &reqwest::Response| {
            let kind = r.headers().get(header::CONTENT_TYPE).map(|v| v.as_bytes().to_ascii_lowercase());
            kind.is_some_and(|k| k.starts_with(b"text/event-stream"))
        };
        if !is_stream(&res) {
            let body = read_all(self.server, res).await?;
            let message = serde_json::from_slice(&body)
                .map_err(|_| Fail::bad(format!("{} sent a reply that is not MCP", self.server.name)))?;
            return self.take(message).await.ok_or_else(|| broken().into());
        }
        let (mut last_event, mut wait) = (None, Duration::from_secs(1));
        for _ in 0..MAX_RESUMES {
            let mut splitter = Splitter::default();
            loop {
                let chunk = res.chunk().await;
                let mut events = Vec::new();
                match &chunk {
                    Ok(Some(c)) => splitter.push(c, |e| events.push(e.to_vec())),
                    _ => splitter.finish(|e| events.push(e.to_vec())),
                }
                for e in events {
                    if let Some(id) = sse::field(&e, "id").and_then(|id| HeaderValue::from_str(&id).ok()) {
                        last_event = Some(id);
                    }
                    if let Some(ms) = sse::field(&e, "retry").and_then(|r| r.parse().ok()) {
                        wait = Duration::from_millis(ms).min(Duration::from_secs(60));
                    }
                    if let Some(message) = sse::json(&e)
                        && let Some(reply) = self.take(message).await
                    {
                        return Ok(reply);
                    }
                }
                if !matches!(chunk, Ok(Some(_))) {
                    break;
                }
            }
            // From 2025-11-25 a server may hang up and be asked again for the rest.
            let (Some(session), Some(id)) = (self.session, &last_event) else { break };
            tokio::time::sleep(wait).await;
            let mut headers = self.headers.clone();
            headers.extend(session_headers(session));
            headers.insert(header::ACCEPT, HeaderValue::from_static("text/event-stream"));
            headers.insert(LAST_EVENT, id.clone());
            res = self.ask.state.http.get(&self.server.url).headers(headers).send().await.map_err(|_| broken())?;
            if !res.status().is_success() || !is_stream(&res) {
                break;
            }
        }
        Err(broken().into())
    }

    /// Returns the reply if this is it, and deals with anything else.
    async fn take(&self, message: Value) -> Option<Reply> {
        let messages = match message {
            Value::Array(batch) => batch,
            one => vec![one],
        };
        let mut reply = None;
        for mut m in messages {
            match (m["method"].as_str(), m.get("id")) {
                (Some(_), Some(_)) => self.question(m).await,
                (Some(method), None) => {
                    let wants_log = || self.ask.params.get("_meta").is_some_and(|m| m.get(META_LOG_LEVEL).is_some());
                    match method {
                        "notifications/progress" => {
                            let theirs = self.ask.params.get("_meta").and_then(|m| m.get("progressToken"));
                            if let Some(token) = theirs {
                                m["params"]["progressToken"] = token.clone();
                                self.pass(m).await;
                            }
                        }
                        "notifications/message" if wants_log() => self.pass(m).await,
                        "notifications/tools/list_changed" => catalog::sync_soon(self.ask.state, self.server.id),
                        _ => {}
                    }
                }
                (None, Some(id)) if id == self.id => {
                    reply = Some(match m.get_mut("error") {
                        Some(e) => Err(e.take()),
                        None => Ok(m["result"].take()),
                    });
                }
                _ => {}
            }
        }
        reply
    }

    async fn pass(&self, message: Value) {
        if let Some(out) = self.ask.out {
            // The client may have gone, which the caller of `request` notices.
            let _ = out.send(message).await;
        }
    }

    /// The server wants something from the client, as was possible until 2025-11-25.
    async fn question(&self, mut m: Value) {
        let needs = match m["method"].as_str() {
            Some("elicitation/create") => "elicitation",
            Some("sampling/createMessage") => "sampling",
            Some("roots/list") => "roots",
            _ => "",
        };
        let able = self.ask.caller.client.capabilities_for(false).contains_key(needs);
        if able && self.ask.out.is_some() {
            m["id"] = format!("{}:{}", self.server.id.simple(), m["id"]).into();
            return self.pass(m).await;
        }
        let Some(session) = self.session else { return };
        let result = if m["method"] == "ping" {
            json!({ "jsonrpc": "2.0", "id": m["id"], "result": {} })
        } else {
            let error = json!({ "code": code::NO_METHOD, "message": "The client does not support this" });
            json!({ "jsonrpc": "2.0", "id": m["id"], "error": error })
        };
        let _ = send(self.ask.state, self.server, self.headers, session_headers(session), &result).await;
    }
}
