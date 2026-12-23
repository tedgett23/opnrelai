//! Signing in to MCP servers with OAuth, as the MCP authorization specification asks of clients.
use super::{Auth, Server, tell_nodes, upstream::Fail};
use crate::{crypto, state::AppState};
use axum::{
    Json,
    response::{IntoResponse, Response},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chrono::{DateTime, TimeDelta, Utc};
use http::{HeaderMap, StatusCode, header};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const PATIENCE: Duration = Duration::from_secs(15);
/// How long a node trusts its copy of a token before looking in Postgres again.
const FRESH: Duration = Duration::from_secs(60);
const CALLBACK: &str = "/api/mcp/callback";
const DOCUMENT: &str = "/oauth/client.json";

pub struct Cached {
    access: String,
    expires_at: Option<DateTime<Utc>>,
    pub(super) read: Instant,
}

impl Cached {
    fn usable(&self) -> bool {
        self.expires_at.is_none_or(|t| t > Utc::now())
    }
}

/// Our registration with an authorization server. It is only ever used with that one.
#[derive(Clone, Serialize, Deserialize)]
pub struct Registration {
    /// Empty when an administrator typed it in and the server has not been asked yet.
    #[serde(default)]
    issuer: String,
    client_id: String,
    client_secret: Option<String>,
    /// How to send the secret.
    #[serde(default)]
    method: String,
    /// Only for ones we made ourselves.
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    by_hand: bool,
}

impl Registration {
    pub fn by_hand(client_id: String, client_secret: Option<String>) -> Self {
        Self {
            issuer: String::new(),
            client_id,
            client_secret,
            method: String::new(),
            redirect_uri: String::new(),
            by_hand: true,
        }
    }

    pub fn typed_id(&self) -> Option<&str> {
        self.by_hand.then_some(&self.client_id)
    }

    pub fn secret(&self) -> Option<&String> {
        self.client_secret.as_ref()
    }
}

/// Everything needed to use and renew an account, whatever later happens to the server's settings.
#[derive(Clone, Serialize, Deserialize)]
struct Token {
    access: String,
    refresh: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    scope: String,
    endpoint: String,
    resource: String,
    client: Registration,
}

/// A login that has been started.
#[derive(Serialize, Deserialize)]
struct Pending {
    verifier: String,
    issuer: String,
    /// The server promised to say who it is in its answer.
    names_itself: bool,
    endpoint: String,
    resource: String,
    scope: String,
    redirect_uri: String,
    client: Registration,
}

fn token_context(server: Uuid, user: Option<Uuid>) -> Vec<u8> {
    [server.as_bytes().as_slice(), user.as_ref().map_or(&[], |u| u.as_bytes())].concat()
}

fn owner(server: &Server, user: Option<Uuid>) -> Result<Option<Uuid>, Fail> {
    match server.auth {
        Auth::Personal => user.map(Some).ok_or_else(|| Fail::login(server, None)),
        _ => Ok(None),
    }
}

fn unsaved(e: impl std::fmt::Display) -> Fail {
    tracing::warn!("MCP accounts cannot be read or saved: {e}");
    Fail::new(StatusCode::SERVICE_UNAVAILABLE, "Connected accounts cannot be read right now. Try again shortly")
}

/// The access token for a call, renewed first if it is about to run out.
pub async fn token(state: &AppState, server: &Arc<Server>, user: Option<Uuid>) -> Result<String, Fail> {
    let user = owner(server, user)?;
    let soon = Utc::now() + TimeDelta::seconds(60);
    let known = {
        let tokens = state.mcp.tokens.lock().unwrap();
        tokens.get(&(server.id, user)).map(|c| (c.access.clone(), c.expires_at, c.read.elapsed() < FRESH, c.usable()))
    };
    if let Some((access, expires, true, _)) = &known
        && expires.is_none_or(|t| t > soon)
    {
        return Ok(access.clone());
    }
    let row: Result<Option<(Vec<u8>, bool)>, _> = sqlx::query_as(
        "select token_enc, broken from mcp_tokens where server_id = $1 and user_id is not distinct from $2",
    )
    .bind(server.id)
    .bind(user)
    .fetch_optional(&state.db)
    .await;
    let sealed = match (row, known) {
        (Ok(Some((sealed, false))), _) => sealed,
        (Ok(_), _) => return Err(Fail::login(server, user)),
        // What we have still works while Postgres is away.
        (Err(_), Some((access, _, _, true))) => return Ok(access),
        (Err(e), _) => return Err(unsaved(e)),
    };
    let t = open(state, server.id, user, &sealed)?;
    if t.expires_at.is_some_and(|at| at <= soon) && t.refresh.is_some() {
        return renew(state, server, user, None).await;
    }
    remember(state, server.id, user, &t);
    Ok(t.access)
}

fn open(state: &AppState, server: Uuid, user: Option<Uuid>, sealed: &[u8]) -> Result<Token, Fail> {
    let plain = state.vault.unseal(sealed, &token_context(server, user)).map_err(unsaved)?;
    serde_json::from_slice(&plain).map_err(unsaved)
}

fn seal(state: &AppState, server: Uuid, user: Option<Uuid>, t: &Token) -> Vec<u8> {
    state.vault.seal(&serde_json::to_vec(t).expect("plain data"), &token_context(server, user))
}

fn remember(state: &AppState, server: Uuid, user: Option<Uuid>, t: &Token) {
    let cached = Cached { access: t.access.clone(), expires_at: t.expires_at, read: Instant::now() };
    state.mcp.tokens.lock().unwrap().insert((server, user), cached);
}

/// Gets a new access token. `refused` is the one that stopped working, or None if it is about to
/// run out. Runs on a task of its own: a refresh token often works only once, so its replacement
/// must be saved even if the caller has left.
pub async fn renew(
    state: &AppState,
    server: &Arc<Server>,
    user: Option<Uuid>,
    refused: Option<&str>,
) -> Result<String, Fail> {
    let user = owner(server, user)?;
    let (state, server, refused) = (state.clone(), server.clone(), refused.map(str::to_owned));
    tokio::spawn(async move { renew_now(&state, &server, user, refused.as_deref()).await }).await.map_err(unsaved)?
}

async fn renew_now(
    state: &AppState,
    server: &Arc<Server>,
    user: Option<Uuid>,
    refused: Option<&str>,
) -> Result<String, Fail> {
    // The lock on the row makes every node take turns.
    let mut tx = state.db.begin().await.map_err(unsaved)?;
    let row: Option<(Vec<u8>, bool)> = sqlx::query_as(
        "select token_enc, broken from mcp_tokens where server_id = $1 and user_id is not distinct from $2 for update",
    )
    .bind(server.id)
    .bind(user)
    .fetch_optional(&mut *tx)
    .await
    .map_err(unsaved)?;
    let Some((sealed, false)) = row else { return Err(Fail::login(server, user)) };
    let mut t = open(state, server.id, user, &sealed)?;
    // Someone else may have done it while we waited.
    let done = match refused {
        Some(old) => t.access != old,
        None => t.expires_at.is_none_or(|at| at > Utc::now() + TimeDelta::seconds(60)),
    };
    if done {
        remember(state, server.id, user, &t);
        return Ok(t.access);
    }
    let answer = match &t.refresh {
        None => Err(None),
        Some(refresh) => {
            let form = [("grant_type", "refresh_token"), ("refresh_token", refresh), ("resource", &t.resource)];
            ask_for_token(state, &t.endpoint, &t.client, &form).await
        }
    };
    let answer = match answer {
        Ok(a) => a,
        Err(Some(e)) => {
            // It may work later, and until then the old token might.
            tracing::warn!(server = server.name, "could not renew an MCP account: {e}");
            return Err(Fail::new(
                StatusCode::BAD_GATEWAY,
                format!("Could not renew the {} sign-in. Try again shortly", server.name),
            ));
        }
        Err(None) => {
            sqlx::query("update mcp_tokens set broken = true where server_id = $1 and user_id is not distinct from $2")
                .bind(server.id)
                .bind(user)
                .execute(&mut *tx)
                .await
                .map_err(unsaved)?;
            tx.commit().await.map_err(unsaved)?;
            state.mcp.tokens.lock().unwrap().remove(&(server.id, user));
            return Err(Fail::login(server, user));
        }
    };
    t.update(answer);
    sqlx::query("update mcp_tokens set token_enc = $3, updated_at = now() where server_id = $1 and user_id is not distinct from $2")
        .bind(server.id)
        .bind(user)
        .bind(seal(state, server.id, user, &t))
        .execute(&mut *tx)
        .await
        .map_err(unsaved)?;
    tx.commit().await.map_err(unsaved)?;
    remember(state, server.id, user, &t);
    Ok(t.access)
}

#[derive(Deserialize)]
struct Answer {
    access_token: String,
    token_type: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<Value>,
    scope: Option<String>,
}

impl Token {
    fn update(&mut self, a: Answer) {
        self.access = a.access_token;
        if a.refresh_token.is_some() {
            self.refresh = a.refresh_token;
        }
        if let Some(s) = a.scope {
            self.scope = s;
        }
        // Some servers send the number as text.
        let secs = a.expires_in.and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()));
        self.expires_at = secs.map(|s| Utc::now() + TimeDelta::seconds(s.clamp(0, 10 * 365 * 86_400)));
    }
}

/// Sends a form to a token endpoint, with our credentials.
pub async fn post_form(
    state: &AppState,
    endpoint: &str,
    client_id: &str,
    secret: Option<&str>,
    method: &str,
    form: &[(&str, &str)],
) -> Found<(StatusCode, Vec<u8>)> {
    let mut form = form.to_vec();
    let mut req = state.http.post(endpoint).timeout(PATIENCE).header(header::ACCEPT, "application/json");
    match (secret, method) {
        (Some(secret), "client_secret_post") => form.extend([("client_id", client_id), ("client_secret", secret)]),
        (Some(secret), _) => {
            let pair = format!("{}:{}", encode(client_id), encode(secret));
            req = req.header(header::AUTHORIZATION, format!("Basic {}", STANDARD.encode(pair)));
        }
        (None, _) => form.push(("client_id", client_id)),
    }
    let res = req
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(query(&form))
        .send()
        .await
        .map_err(|e| format!("{:#}", anyhow::Error::from(e)))?;
    let status = res.status();
    Ok((status, small_body(res).await?))
}

/// The error is None when the server has turned us down for good.
async fn ask_for_token(
    state: &AppState,
    endpoint: &str,
    client: &Registration,
    form: &[(&str, &str)],
) -> Result<Answer, Option<String>> {
    let (status, body) =
        post_form(state, endpoint, &client.client_id, client.client_secret.as_deref(), &client.method, form)
            .await
            .map_err(Some)?;
    if status.is_success() {
        let answer: Answer =
            serde_json::from_slice(&body).map_err(|_| Some("the answer has no access token".into()))?;
        if answer.token_type.as_ref().is_some_and(|t| !t.eq_ignore_ascii_case("bearer")) {
            return Err(Some("the server issued a kind of token that MCP does not use".into()));
        }
        return Ok(answer);
    }
    let error = serde_json::from_slice::<Value>(&body).unwrap_or_default();
    let code = error["error"].as_str().unwrap_or_default();
    tracing::warn!(%status, code, "an authorization server refused a token request");
    match code {
        "invalid_grant" | "invalid_client" | "unauthorized_client" => Err(None),
        _ => Err(Some(format!("HTTP {}", status.as_u16()))),
    }
}

fn query(pairs: &[(&str, &str)]) -> String {
    let mut url = Url::parse("http://form").expect("valid");
    url.query_pairs_mut().extend_pairs(pairs);
    url.query().unwrap_or_default().into()
}

fn encode(text: &str) -> String {
    query(&[(text, "")]).trim_end_matches('=').into()
}

pub async fn small_body(mut res: reqwest::Response) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(c) = res.chunk().await.map_err(|_| "the answer broke off")? {
        out.extend_from_slice(&c);
        if out.len() > 1024 * 1024 {
            return Err("the answer is too large".into());
        }
    }
    Ok(out)
}

/// Remembers to ask for more permission at the next login.
pub async fn want_scope(state: &AppState, server: &Server, user: Option<Uuid>, scope: &str) {
    let Ok(user) = owner(server, user) else { return };
    let _ = sqlx::query("update mcp_tokens set scope = $3 where server_id = $1 and user_id is not distinct from $2")
        .bind(server.id)
        .bind(user)
        .bind(scope)
        .execute(&state.db)
        .await;
}

/// Reads one parameter from a `WWW-Authenticate` header.
pub fn challenge(header: &str, name: &str) -> Option<String> {
    let mut rest = header;
    loop {
        let at = rest.to_ascii_lowercase().find(&format!("{name}="))?;
        let starts_word = at == 0 || matches!(rest.as_bytes()[at - 1], b' ' | b',');
        rest = &rest[at + name.len() + 1..];
        if !starts_word {
            continue;
        }
        let value = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next()?,
            None => rest.split([',', ' ']).next()?,
        };
        return (!value.is_empty()).then(|| value.into());
    }
}

/// Errors here are shown in the UI.
pub type Found<T> = Result<T, String>;

pub async fn fetch(state: &AppState, url: &str) -> Option<Value> {
    let res = state.http.get(url).timeout(PATIENCE).header(header::ACCEPT, "application/json").send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    serde_json::from_slice(&small_body(res).await.ok()?).ok().filter(Value::is_object)
}

/// A server's metadata must not send us, or anyone's browser, just anywhere. Plain HTTP is only for
/// servers that are themselves reached that way.
pub fn check(url: &str, server: &Url) -> Found<Url> {
    let parsed = Url::parse(url).map_err(|_| format!("The server gave an invalid address: {url}"))?;
    let ok = parsed.scheme() == "https" || (parsed.scheme() == "http" && server.scheme() == "http");
    if ok && parsed.has_host() {
        Ok(parsed)
    } else {
        Err(format!("The server gave an address that is not secure: {url}"))
    }
}

struct Discovered {
    issuer: String,
    authorize: String,
    token: String,
    register: Option<String>,
    names_itself: bool,
    reads_documents: bool,
    methods: Vec<String>,
    scope: String,
    resource: String,
}

pub fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(Into::into)).collect()
}

/// Finds out where to sign in, starting from nothing but the MCP server's address.
async fn discover(state: &AppState, server: &Server) -> Found<Discovered> {
    let url = Url::parse(&server.url).map_err(|e| e.to_string())?;
    let probe = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": super::LEGACY[0], "capabilities": {}, "clientInfo": super::us() } });
    let res = state
        .http
        .post(url.clone())
        .timeout(PATIENCE)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
        .body(probe.to_string())
        .send()
        .await
        .map_err(|_| format!("Could not reach {}", server.name))?;
    let said: Vec<&str> =
        res.headers().get_all(header::WWW_AUTHENTICATE).iter().filter_map(|v| v.to_str().ok()).collect();
    let said = said.join(", ");
    drop(res);

    let origin = url.origin().ascii_serialization();
    let path = url.path().trim_end_matches('/');
    let mut places: Vec<String> = Vec::new();
    match challenge(&said, "resource_metadata") {
        Some(place) => places.push(check(&place, &url)?.into()),
        None => {
            if !path.is_empty() {
                places.push(format!("{origin}/.well-known/oauth-protected-resource{path}"));
            }
            places.push(format!("{origin}/.well-known/oauth-protected-resource"));
        }
    }
    let mut about = None;
    for p in places {
        about = fetch(state, &p).await;
        if about.is_some() {
            break;
        }
    }
    let (issuer, resource, scopes) = match &about {
        Some(a) => {
            let resource = a["resource"].as_str().unwrap_or(&server.url).to_owned();
            // Otherwise one server could have us fetch tokens meant for another.
            let theirs = Url::parse(&resource).map_err(|_| "The server's sign-in details are invalid")?;
            let covers = theirs.origin() == url.origin()
                && url.path().trim_end_matches('/').starts_with(theirs.path().trim_end_matches('/'));
            if !covers {
                return Err(format!("The server's sign-in details are for another address: {resource}"));
            }
            let issuer = a["authorization_servers"][0].as_str().ok_or("The server does not say where to sign in")?;
            check(issuer, &url)?;
            (issuer.to_owned(), resource, strings(&a["scopes_supported"]))
        }
        // Until 2025-06-18, servers did their own signing in.
        None => (origin.clone(), server.url.clone(), vec![]),
    };

    let at = check(&issuer, &url)?;
    let (base, tail) = (at.origin().ascii_serialization(), at.path().trim_end_matches('/'));
    let mut places = vec![
        format!("{base}/.well-known/oauth-authorization-server{tail}"),
        format!("{base}/.well-known/openid-configuration{tail}"),
    ];
    if !tail.is_empty() {
        places.push(format!("{base}{tail}/.well-known/openid-configuration"));
    }
    let mut meta = None;
    for p in places {
        // Metadata that names another issuer is not to be used.
        meta = fetch(state, &p).await.filter(|m| {
            let named = m["issuer"].as_str().unwrap_or_default();
            named == issuer || (about.is_none() && named.trim_end_matches('/') == issuer)
        });
        if meta.is_some() {
            break;
        }
    }
    let Some(m) = meta else {
        if about.is_some() || said.is_empty() {
            return Err(format!("{} does not offer OAuth sign-in in a way we understand", server.name));
        }
        // The 2025-03-26 version names these addresses for servers that describe nothing.
        return Ok(Discovered {
            authorize: format!("{origin}/authorize"),
            token: format!("{origin}/token"),
            register: Some(format!("{origin}/register")),
            issuer,
            names_itself: false,
            reads_documents: false,
            methods: vec![],
            scope: challenge(&said, "scope").unwrap_or_default(),
            resource,
        });
    };
    if !strings(&m["code_challenge_methods_supported"]).iter().any(|c| c == "S256") {
        return Err("The sign-in server does not support PKCE, which MCP requires".into());
    }
    let endpoint = |name: &str| -> Found<String> {
        let address = m[name].as_str().ok_or_else(|| format!("The sign-in server does not give its {name}"))?;
        check(address, &url).map(Into::into)
    };
    let mut scope = challenge(&said, "scope").unwrap_or_else(|| scopes.join(" "));
    if strings(&m["scopes_supported"]).iter().any(|s| s == "offline_access") {
        scope = join_scopes(&scope, "offline_access");
    }
    Ok(Discovered {
        authorize: endpoint("authorization_endpoint")?,
        token: endpoint("token_endpoint")?,
        register: m.get("registration_endpoint").is_some().then(|| endpoint("registration_endpoint")).transpose()?,
        issuer: m["issuer"].as_str().unwrap_or(&issuer).to_owned(),
        names_itself: m["authorization_response_iss_parameter_supported"] == true,
        reads_documents: m["client_id_metadata_document_supported"] == true,
        methods: strings(&m["token_endpoint_auth_methods_supported"]),
        scope,
        resource,
    })
}

fn join_scopes(a: &str, b: &str) -> String {
    let mut all: Vec<&str> = Vec::new();
    for s in a.split_whitespace().chain(b.split_whitespace()) {
        if !all.contains(&s) {
            all.push(s);
        }
    }
    all.join(" ")
}

/// How to authenticate with a secret when nobody has said.
pub fn secret_method(known: &[String]) -> &'static str {
    let knows = |m: &str| known.iter().any(|x| x == m);
    if !knows("client_secret_basic") && knows("client_secret_post") {
        "client_secret_post"
    } else {
        "client_secret_basic"
    }
}

fn is_local(origin: &Url) -> bool {
    matches!(origin.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

/// Finds or makes our registration with the authorization server.
async fn registration(state: &AppState, server: &Server, d: &Discovered, origin: &Url) -> Found<Registration> {
    let redirect_uri = format!("{}{CALLBACK}", origin.origin().ascii_serialization());
    let sealed: Option<Vec<u8>> = sqlx::query_scalar("select oauth_enc from mcp_servers where id = $1")
        .bind(server.id)
        .fetch_one(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    let stored: Option<Registration> = sealed.and_then(|s| {
        let plain = state.vault.unseal(&s, server.id.as_bytes()).ok()?;
        serde_json::from_slice(&plain).ok()
    });
    let mut client = match stored {
        Some(r) if r.by_hand && !r.issuer.is_empty() && r.issuer != d.issuer => {
            return Err(format!(
                "{} now signs in with {}, not {}. Enter a client ID for it",
                server.name, d.issuer, r.issuer
            ));
        }
        Some(r) if r.by_hand && !r.issuer.is_empty() => return Ok(r),
        Some(r) if !r.by_hand && r.issuer == d.issuer && r.redirect_uri == redirect_uri => return Ok(r),
        Some(r) if r.by_hand => Registration { method: secret_method(&d.methods).into(), ..r },
        _ => {
            // The specification prefers client documents, but those need an authorization server that
            // can reach this gateway, and most gateways are on a private network. If it cannot, only
            // the person signing in would see that. So we register where that is still possible.
            if let Some(endpoint) = &d.register {
                register(state, server, d, endpoint, &redirect_uri, is_local(origin)).await?
            } else if d.reads_documents && origin.scheme() == "https" {
                let client_id = format!("{}{DOCUMENT}", origin.origin().ascii_serialization());
                let method = "none".into();
                Registration {
                    issuer: String::new(),
                    client_id,
                    client_secret: None,
                    method,
                    redirect_uri,
                    by_hand: false,
                }
            } else {
                return Err(format!(
                    "{} needs a client ID. Register an app with it, using {redirect_uri} as the redirect address, and enter its client ID here",
                    server.name
                ));
            }
        }
    };
    client.issuer = d.issuer.clone();
    let sealed = state.vault.seal(&serde_json::to_vec(&client).expect("plain data"), server.id.as_bytes());
    sqlx::query("update mcp_servers set oauth_enc = $2 where id = $1")
        .bind(server.id)
        .bind(sealed)
        .execute(&state.db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(client)
}

async fn register(
    state: &AppState,
    server: &Server,
    d: &Discovered,
    endpoint: &str,
    redirect_uri: &str,
    local: bool,
) -> Found<Registration> {
    let public = d.methods.is_empty() || d.methods.iter().any(|m| m == "none");
    let method = if public { "none" } else { secret_method(&d.methods) };
    let ask = json!({
        "client_name": "OpnRelAI",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": method,
        "application_type": if local { "native" } else { "web" },
    });
    let failed =
        |why: String| format!("{} did not let us register: {why}. You can enter a client ID instead", server.name);
    let res = state
        .http
        .post(endpoint)
        .timeout(PATIENCE)
        .header(header::CONTENT_TYPE, "application/json")
        .body(ask.to_string())
        .send()
        .await
        .map_err(|_| failed("it could not be reached".into()))?;
    let status = res.status();
    let body: Value = serde_json::from_slice(&small_body(res).await?).unwrap_or_default();
    let Some(client_id) = body["client_id"].as_str().filter(|_| status.is_success()) else {
        let why = body["error_description"].as_str().or(body["error"].as_str());
        return Err(failed(why.map_or(format!("HTTP {}", status.as_u16()), |w| w.chars().take(200).collect())));
    };
    Ok(Registration {
        issuer: d.issuer.clone(),
        client_id: client_id.into(),
        client_secret: body["client_secret"].as_str().map(Into::into),
        method: body["token_endpoint_auth_method"].as_str().unwrap_or(method).into(),
        redirect_uri: redirect_uri.into(),
        by_hand: false,
    })
}

/// Starts a login and returns the address to send the browser to.
pub async fn start(state: &AppState, server: &Server, person: Uuid, origin: &str) -> Found<String> {
    let origin = Url::parse(origin).map_err(|_| "Open this page through the gateway's own address")?;
    let d = discover(state, server).await?;
    let client = registration(state, server, &d, &origin).await?;
    let user = matches!(server.auth, Auth::Personal).then_some(person);
    let more: Option<String> =
        sqlx::query_scalar("select scope from mcp_tokens where server_id = $1 and user_id is not distinct from $2")
            .bind(server.id)
            .bind(user)
            .fetch_optional(&state.db)
            .await
            .map_err(|e| e.to_string())?;
    let scope = join_scopes(&d.scope, &more.unwrap_or_default());
    let (secret_state, verifier) = (crypto::new_session_token(), crypto::new_session_token());
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let redirect_uri = format!("{}{CALLBACK}", origin.origin().ascii_serialization());
    let mut url = Url::parse(&d.authorize).map_err(|e| e.to_string())?;
    {
        let mut q = url.query_pairs_mut();
        q.extend_pairs([
            ("response_type", "code"),
            ("client_id", &client.client_id),
            ("redirect_uri", &redirect_uri),
            ("state", &secret_state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("resource", &d.resource),
        ]);
        if !scope.is_empty() {
            q.append_pair("scope", &scope);
        }
        // OpenID Connect servers only give out refresh tokens after asking.
        if scope.split(' ').any(|s| s == "offline_access") {
            q.append_pair("prompt", "consent");
        }
    }
    let pending = Pending {
        verifier,
        issuer: d.issuer,
        names_itself: d.names_itself,
        endpoint: d.token,
        resource: d.resource,
        scope,
        redirect_uri,
        client,
    };
    let hash = crypto::token_hash(&secret_state);
    sqlx::query(
        "insert into mcp_logins (state_hash, server_id, user_id, data_enc, expires_at)
         values ($1, $2, $3, $4, now() + interval '15 minutes')",
    )
    .bind(hash.as_slice())
    .bind(server.id)
    .bind(person)
    .bind(state.vault.seal(&serde_json::to_vec(&pending).expect("plain data"), &hash))
    .execute(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(url.into())
}

/// What the browser brings back.
#[derive(Deserialize)]
pub struct Returned {
    state: Option<String>,
    code: Option<String>,
    iss: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

/// Finishes a login. Returns the server it was for.
pub async fn finish(state: &AppState, person: Uuid, r: Returned) -> Found<Arc<Server>> {
    let expired = "This sign-in has expired or was already used. Start again";
    let hash = crypto::token_hash(&r.state.ok_or(expired)?);
    // Deleting it first means it can only be used once, and only by whoever started it.
    let row: Option<(Uuid, Vec<u8>)> = sqlx::query_as(
        "delete from mcp_logins where state_hash = $1 and user_id = $2 and expires_at > now() returning server_id, data_enc",
    )
    .bind(hash.as_slice())
    .bind(person)
    .fetch_optional(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    let (id, sealed) = row.ok_or(expired)?;
    let server = state.snapshot.load().mcp_server(id).cloned().ok_or("That server has been removed or switched off")?;
    let plain = state.vault.unseal(&sealed, &hash).map_err(|e| e.to_string())?;
    let p: Pending = serde_json::from_slice(&plain).map_err(|e| e.to_string())?;
    // An answer from another server is not even worth showing.
    if r.iss.as_ref().is_some_and(|i| *i != p.issuer) || (p.names_itself && r.iss.is_none()) {
        return Err("The answer came from a different sign-in server than expected, so it was ignored".into());
    }
    let Some(code) = r.code else {
        let why: String = r.error_description.or(r.error).unwrap_or_default().chars().take(200).collect();
        return Err(format!("{} did not sign you in: {why}", server.name));
    };
    let form = [
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", &p.redirect_uri),
        ("code_verifier", &p.verifier),
        ("resource", &p.resource),
    ];
    let answer = ask_for_token(state, &p.endpoint, &p.client, &form).await.map_err(|e| {
        format!("{} did not complete the sign-in: {}", server.name, e.unwrap_or("it was refused".into()))
    })?;
    let mut token = Token {
        access: String::new(),
        refresh: None,
        expires_at: None,
        scope: p.scope,
        endpoint: p.endpoint,
        resource: p.resource,
        client: p.client,
    };
    token.update(answer);
    let user = matches!(server.auth, Auth::Personal).then_some(person);
    sqlx::query(
        "insert into mcp_tokens (server_id, user_id, token_enc, scope) values ($1, $2, $3, $4)
         on conflict (server_id, user_id) do update
            set token_enc = excluded.token_enc, scope = excluded.scope, broken = false, updated_at = now()",
    )
    .bind(server.id)
    .bind(user)
    .bind(seal(state, server.id, user, &token))
    .bind(&token.scope)
    .execute(&state.db)
    .await
    .map_err(|e| e.to_string())?;
    changed(state, server.id).await;
    Ok(server)
}

/// Makes every node look at the tokens of a server again.
pub async fn changed(state: &AppState, server: Uuid) {
    let message = json!({ "tokens": server });
    state.mcp.hear(&message.to_string());
    tell_nodes(&state.db, message).await;
}

/// Describes us to authorization servers that look clients up instead of registering them.
pub async fn client_document(headers: HeaderMap) -> Response {
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let base = format!("https://{host}");
    Json(json!({
        "client_id": format!("{base}{DOCUMENT}"),
        "client_name": "OpnRelAI",
        "client_uri": base,
        "redirect_uris": [format!("{base}{CALLBACK}")],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
        "application_type": "web",
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_challenges() {
        let h = r#"Bearer error="insufficient_scope", scope="a:read b", resource_metadata="https://x/y?scope=z""#;
        assert_eq!(challenge(h, "scope").as_deref(), Some("a:read b"));
        assert_eq!(challenge(h, "resource_metadata").as_deref(), Some("https://x/y?scope=z"));
        assert_eq!(challenge("Bearer realm=x, scope=one", "scope").as_deref(), Some("one"));
        assert_eq!(challenge("Bearer my_scope=\"no\"", "scope"), None);
        assert_eq!(challenge("", "scope"), None);
    }

    #[test]
    fn addresses_must_be_as_secure_as_the_server() {
        let (secure, plain) = (Url::parse("https://a/mcp").unwrap(), Url::parse("http://a/mcp").unwrap());
        assert!(check("https://b/token", &secure).is_ok());
        assert!(check("http://b/token", &secure).is_err());
        assert!(check("http://b/token", &plain).is_ok());
        for bad in ["javascript:alert(1)", "file:///etc/passwd", "nope"] {
            assert!(check(bad, &plain).is_err(), "{bad}");
        }
    }

    #[test]
    fn forms_and_scopes() {
        assert_eq!(query(&[("a b", "c&d"), ("e", "")]), "a+b=c%26d&e=");
        assert_eq!(encode("id:/x"), "id%3A%2Fx");
        assert_eq!(join_scopes("a b", "b c"), "a b c");
        assert_eq!(join_scopes("", ""), "");
    }
}
