//! Managing MCP servers, and connecting accounts to them.
use super::{
    Auth, Client, Server, catalog,
    oauth::{self, Registration},
    upstream::Caller,
};
use crate::{
    access::{Actor, Member, Perm, audit},
    admin::{Result, check_headers, saved},
    error::ApiError,
    state::AppState,
    used_by::{self, Manager, UsedBy, What},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    response::Redirect,
    routing::{get, patch, post},
};
use chrono::{DateTime, Utc};
use http::{HeaderMap, HeaderValue, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use uuid::Uuid;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/servers", get(list).post(create))
        .route("/servers/{id}", patch(update).delete(delete))
        .route("/servers/{id}/sync", post(sync))
        .route("/servers/{id}/tools", get(list_tools).put(set_tools))
        .route("/connections", get(connections))
        .route("/connections/{id}", post(connect).delete(disconnect))
        .route("/callback", get(callback))
}

#[derive(Serialize, sqlx::FromRow)]
struct View {
    id: Uuid,
    used_by: sqlx::types::Json<UsedBy>,
    /// The org that added it. Null for a global admin.
    owner_id: Option<Uuid>,
    /// Whether the person asking may change it.
    #[sqlx(skip)]
    can_edit: bool,
    name: String,
    url: String,
    auth: String,
    /// Fixed headers. Their values are never shown again.
    header_names: Vec<String>,
    #[serde(skip)]
    oauth_enc: Option<Vec<u8>>,
    /// The OAuth client ID, if someone entered one.
    #[sqlx(skip)]
    client_id: Option<String>,
    #[sqlx(skip)]
    has_client_secret: bool,
    enabled: bool,
    code_mode: bool,
    forward_headers: Vec<String>,
    version: Option<String>,
    tool_count: i64,
    disabled_count: i64,
    checked_at: Option<DateTime<Utc>>,
    error: Option<String>,
    /// Accounts that work: at most one for `shared`.
    connected: i64,
    created_at: DateTime<Utc>,
}

const SELECT: &str =
    "select s.id, s.owner_id, s.name, s.url, s.auth, s.header_names, s.oauth_enc, s.enabled, s.code_mode, s.forward_headers,
    s.version, s.created_at, t.checked_at, t.error,
    jsonb_build_object('everyone', s.everyone, 'orgs', (select coalesce(jsonb_agg(g.org_id order by g.org_id), '[]') from grants g where g.server_id = s.id)) as used_by,
    (select count(*) from mcp_tools x where x.server_id = s.id) as tool_count,
    (select count(*) from mcp_tools x where x.server_id = s.id and x.name = any(s.disabled_tools)) as disabled_count,
    (select count(*) from mcp_tokens x where x.server_id = s.id and not x.broken) as connected
    from mcp_servers s left join mcp_status t on t.server_id = s.id
    where $1::uuid is null or s.id = $1 order by s.name, s.id";

fn registration(state: &AppState, id: Uuid, sealed: Option<&Vec<u8>>) -> Option<Registration> {
    serde_json::from_slice(&state.vault.unseal(sealed?, id.as_bytes()).ok()?).ok()
}

impl View {
    fn complete(mut self, state: &AppState) -> Self {
        if let Some(r) = registration(state, self.id, self.oauth_enc.as_ref()) {
            self.client_id = r.typed_id().map(Into::into);
            self.has_client_secret = self.client_id.is_some() && r.secret().is_some();
        }
        self
    }

    /// As this person may see it.
    fn shown(mut self, m: &Manager) -> Option<Self> {
        self.can_edit = m.edits(self.owner_id, &self.used_by);
        if !self.can_edit {
            self.url.clear();
            self.header_names.clear();
            self.forward_headers.clear();
            (self.client_id, self.error) = (None, None);
        }
        let sees = m.sees(self.owner_id, &self.used_by);
        m.narrow(&mut self.used_by);
        sees.then_some(self)
    }
}

/// Only for those who may change it.
async fn own(state: &AppState, m: &Manager, id: Uuid) -> Result<View> {
    let v = view(state, id).await?;
    m.need_edit(v.owner_id, &v.used_by)?;
    Ok(v)
}

async fn shown(state: &AppState, m: &Manager, id: Uuid) -> Result<View> {
    view(state, id).await?.shown(m).ok_or(ApiError::NotFound)
}

async fn view(state: &AppState, id: Uuid) -> Result<View> {
    Ok(sqlx::query_as::<_, View>(SELECT).bind(id).fetch_one(&state.db).await?.complete(state))
}

async fn list(State(state): State<AppState>, m: Manager) -> Result<Json<Vec<View>>> {
    let rows: Vec<View> = sqlx::query_as(SELECT).bind(None::<Uuid>).fetch_all(&state.db).await?;
    Ok(Json(rows.into_iter().filter_map(|v| v.complete(&state).shown(&m)).collect()))
}

fn check_name(raw: &str) -> Result<String> {
    let name = raw.trim();
    let ok = (1..=31).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-');
    if !ok {
        let message = "Server names use up to 31 lowercase letters, numbers and dashes";
        return Err(ApiError::Invalid(message.into()));
    }
    Ok(name.into())
}

/// Kept exactly as typed otherwise: some servers care about a slash at the end.
fn check_url(raw: &str) -> Result<String> {
    let bad = || ApiError::Invalid("Enter the server's MCP address, such as https://example.com/mcp".into());
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| bad())?;
    let plain = url.fragment().is_none() && url.username().is_empty() && url.password().is_none();
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() || !plain {
        return Err(bad());
    }
    Ok(url.into())
}

fn check_auth(auth: &str) -> Result<()> {
    if ["none", "headers", "shared", "personal"].contains(&auth) {
        Ok(())
    } else {
        Err(ApiError::Invalid("Unknown way to sign in".into()))
    }
}

/// Headers the protocol uses itself.
fn reserved(name: &str) -> bool {
    name.starts_with("mcp-") || matches!(name, "accept" | "content-type" | "last-event-id")
}

fn check_forwarded(names: &[String], current: &[String], acknowledged: bool) -> Result<Vec<String>> {
    let names = check_headers(names, current, acknowledged)?;
    match names.iter().find(|n| reserved(n)) {
        Some(n) => Err(ApiError::Invalid(format!("{n} cannot be forwarded"))),
        None => Ok(names),
    }
}

/// A header to send with every request. One without a value keeps the stored value.
#[derive(Deserialize)]
struct HeaderEdit {
    name: String,
    value: Option<String>,
}

fn check_fixed(edits: &[HeaderEdit], stored: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for e in edits {
        // The same rules apply, except that these are meant to hold secrets.
        let name = check_forwarded(std::slice::from_ref(&e.name), &[], true)?.remove(0);
        let value = match &e.value {
            Some(v) if !v.trim().is_empty() => v.trim().to_owned(),
            _ => stored.get(&name).cloned().ok_or_else(|| ApiError::Invalid(format!("Enter a value for {name}")))?,
        };
        if HeaderValue::from_str(&value).is_err() {
            return Err(ApiError::Invalid(format!("The value of {name} has characters a header cannot have")));
        }
        if out.insert(name.clone(), value).is_some() {
            return Err(ApiError::Invalid(format!("{name} is listed twice")));
        }
    }
    if out.is_empty() {
        return Err(ApiError::Invalid("Add at least one header, or choose another way to sign in".into()));
    }
    Ok(out)
}

fn typed(text: Option<&String>) -> Option<String> {
    text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())
}

fn seal_json(state: &AppState, id: Uuid, v: &impl Serialize) -> Vec<u8> {
    state.vault.seal(&serde_json::to_vec(v).expect("plain data"), id.as_bytes())
}

#[derive(Deserialize)]
struct New {
    /// Everyone when left out.
    used_by: Option<UsedBy>,
    name: String,
    url: String,
    auth: String,
    #[serde(default)]
    headers: Vec<HeaderEdit>,
    client_id: Option<String>,
    client_secret: Option<String>,
    #[serde(default)]
    forward_headers: Vec<String>,
    #[serde(default)]
    acknowledge_sensitive: bool,
    #[serde(default)]
    code_mode: bool,
}

async fn create(State(state): State<AppState>, m: Manager, Json(req): Json<New>) -> Result<(StatusCode, Json<Value>)> {
    let (name, url) = (check_name(&req.name)?, check_url(&req.url)?);
    check_auth(&req.auth)?;
    let forward = check_forwarded(&req.forward_headers, &[], req.acknowledge_sensitive)?;
    let used_by = m.give(req.used_by.as_ref())?;
    let id = Uuid::now_v7();
    let fixed = (req.auth == "headers").then(|| check_fixed(&req.headers, &BTreeMap::new())).transpose()?;
    let uses_oauth = matches!(req.auth.as_str(), "shared" | "personal");
    let client = typed(req.client_id.as_ref())
        .filter(|_| uses_oauth)
        .map(|c| Registration::by_hand(c, typed(req.client_secret.as_ref())));
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "insert into mcp_servers (id, name, url, auth, headers_enc, header_names, oauth_enc, forward_headers, code_mode,
         owner_id) values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(id)
    .bind(&name)
    .bind(&url)
    .bind(&req.auth)
    .bind(fixed.as_ref().map(|h| seal_json(&state, id, h)))
    .bind(fixed.iter().flat_map(|h| h.keys().cloned()).collect::<Vec<_>>())
    .bind(client.map(|c| seal_json(&state, id, &c)))
    .bind(&forward)
    .bind(req.code_mode)
    .bind(m.org())
    .execute(&mut *tx)
    .await?;
    sqlx::query("insert into mcp_status (server_id) values ($1)").bind(id).execute(&mut *tx).await?;
    let used_by = used_by::save(&mut tx, What::Server, id, &used_by).await?;
    used_by::check_name(&mut tx, What::Server, id).await?;
    let details = json!({ "url": url, "auth": req.auth, "forward_headers": forward, "code_mode": req.code_mode,
        "used_by": used_by });
    audit(&mut tx, &m.0.actor.user, m.org(), "mcp_server.create", &name, details).await?;
    tx.commit().await?;
    saved(&state).await;
    // Saved either way. With OAuth, there is nothing to see until someone has signed in.
    let warning = if uses_oauth { None } else { catalog::sync(&state, id, None).await.err().map(|f| f.message) };
    Ok((StatusCode::CREATED, Json(json!({ "server": shown(&state, &m, id).await?, "warning": warning }))))
}

#[derive(Deserialize)]
struct Edit {
    used_by: Option<UsedBy>,
    name: Option<String>,
    url: Option<String>,
    auth: Option<String>,
    /// The full list. Missing changes nothing.
    headers: Option<Vec<HeaderEdit>>,
    /// Empty to register automatically.
    client_id: Option<String>,
    client_secret: Option<String>,
    enabled: Option<bool>,
    code_mode: Option<bool>,
    forward_headers: Option<Vec<String>>,
    #[serde(default)]
    acknowledge_sensitive: bool,
}

async fn update(
    State(state): State<AppState>,
    m: Manager,
    Path(id): Path<Uuid>,
    Json(req): Json<Edit>,
) -> Result<Json<Value>> {
    let current = own(&state, &m, id).await?;
    let name = req.name.as_deref().map(check_name).transpose()?.unwrap_or(current.name.clone());
    let url = req.url.as_deref().map(check_url).transpose()?.unwrap_or(current.url.clone());
    let auth = req.auth.clone().unwrap_or(current.auth.clone());
    check_auth(&auth)?;
    let forward = match &req.forward_headers {
        Some(h) => check_forwarded(h, &current.forward_headers, req.acknowledge_sensitive)?,
        None => current.forward_headers.clone(),
    };
    let enabled = req.enabled.unwrap_or(current.enabled);
    let code_mode = req.code_mode.unwrap_or(current.code_mode);
    // Accounts and sessions belong to one address and one way of signing in.
    let moved = url != current.url || auth != current.auth;

    let sealed: Option<Vec<u8>> =
        sqlx::query_scalar("select headers_enc from mcp_servers where id = $1").bind(id).fetch_one(&state.db).await?;
    let stored: BTreeMap<String, String> = sealed
        .and_then(|s| serde_json::from_slice(&state.vault.unseal(&s, id.as_bytes()).ok()?).ok())
        .unwrap_or_default();
    let fixed = match (&req.headers, auth.as_str()) {
        (Some(edits), "headers") => Some(check_fixed(edits, &stored)?),
        (None, "headers") if stored.is_empty() => return Err(ApiError::Invalid("Add at least one header".into())),
        (None, "headers") => Some(stored),
        _ => None,
    };

    let uses_oauth = matches!(auth.as_str(), "shared" | "personal");
    let old = registration(&state, id, current.oauth_enc.as_ref());
    let (secret, new_id) = (typed(req.client_secret.as_ref()), req.client_id.as_ref().map(|c| c.trim()));
    let same_client = new_id.is_none_or(|c| c == current.client_id.as_deref().unwrap_or_default());
    let mut client_changed = false;
    let client = if !uses_oauth {
        None
    } else if same_client && secret.is_none() {
        // The registration names its authorization server, which is checked before it is used.
        old.filter(|r| !moved || r.typed_id().is_some())
    } else {
        client_changed = true;
        match new_id.unwrap_or(current.client_id.as_deref().unwrap_or_default()) {
            "" => None,
            c => Some(Registration::by_hand(c.into(), secret)),
        }
    };

    let mut details = json!({});
    for (field, changed, value) in [
        ("name", name != current.name, json!(name)),
        ("url", url != current.url, json!(url)),
        ("auth", auth != current.auth, json!(auth)),
        ("enabled", enabled != current.enabled, json!(enabled)),
        ("code_mode", code_mode != current.code_mode, json!(code_mode)),
        ("forward_headers", forward != current.forward_headers, json!(forward)),
        (
            "headers",
            req.headers.is_some() && fixed.is_some(),
            json!(fixed.as_ref().map(|h| h.keys().collect::<Vec<_>>())),
        ),
        ("client_id", client_changed, json!(client.as_ref().and_then(|c| c.typed_id()))),
    ] {
        if changed {
            details[field] = value;
        }
    }
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "update mcp_servers set name = $2, url = $3, auth = $4, headers_enc = $5, header_names = $6, oauth_enc = $7,
         enabled = $8, forward_headers = $9, version = case when $10 then null else version end, code_mode = $11 where id = $1",
    )
    .bind(id)
    .bind(&name)
    .bind(&url)
    .bind(&auth)
    .bind(fixed.as_ref().map(|h| seal_json(&state, id, h)))
    .bind(fixed.iter().flat_map(|h| h.keys().cloned()).collect::<Vec<_>>())
    .bind(client.map(|c| seal_json(&state, id, &c)))
    .bind(enabled)
    .bind(&forward)
    .bind(moved)
    .bind(code_mode)
    .execute(&mut *tx)
    .await?;
    if moved {
        for table in ["mcp_tokens", "mcp_sessions", "mcp_logins", "mcp_tools"] {
            let sql = sqlx::AssertSqlSafe(format!("delete from {table} where server_id = $1"));
            sqlx::query(sql).bind(id).execute(&mut *tx).await?;
        }
        sqlx::query("update mcp_status set error = null where server_id = $1").bind(id).execute(&mut *tx).await?;
    }
    if let Some(u) = req.used_by.as_ref().filter(|u| **u != current.used_by.0) {
        details["used_by"] = used_by::save(&mut tx, What::Server, id, &m.give(Some(u))?).await?;
    }
    used_by::check_name(&mut tx, What::Server, id).await?;
    audit(&mut tx, &m.0.actor.user, m.org(), "mcp_server.update", &current.name, details).await?;
    tx.commit().await?;
    saved(&state).await;
    oauth::changed(&state, id).await;
    let look = enabled && (!uses_oauth || !moved && current.connected > 0);
    let warning = if look { catalog::sync(&state, id, None).await.err().map(|f| f.message) } else { None };
    Ok(Json(json!({ "server": shown(&state, &m, id).await?, "warning": warning })))
}

async fn delete(State(state): State<AppState>, m: Manager, Path(id): Path<Uuid>) -> Result<StatusCode> {
    own(&state, &m, id).await?;
    let mut tx = state.db.begin().await?;
    let name: String =
        sqlx::query_scalar("delete from mcp_servers where id = $1 returning name").bind(id).fetch_one(&mut *tx).await?;
    audit(&mut tx, &m.0.actor.user, m.org(), "mcp_server.delete", &name, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    oauth::changed(&state, id).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn sync(State(state): State<AppState>, m: Manager, Path(id): Path<Uuid>) -> Result<Json<View>> {
    own(&state, &m, id).await?;
    catalog::sync(&state, id, None).await.map_err(|f| ApiError::Invalid(f.message))?;
    Ok(Json(shown(&state, &m, id).await?))
}

#[derive(Serialize)]
struct ToolView {
    name: String,
    title: Option<String>,
    description: String,
    /// What the server says about the tool, such as that it only reads.
    hints: Option<Value>,
    enabled: bool,
}

async fn list_tools(State(state): State<AppState>, m: Manager, Path(id): Path<Uuid>) -> Result<Json<Vec<ToolView>>> {
    shown(&state, &m, id).await?;
    let disabled: Vec<String> = sqlx::query_scalar("select disabled_tools from mcp_servers where id = $1")
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    let rows: Vec<String> =
        sqlx::query_scalar("select definition::text from mcp_tools where server_id = $1 order by name")
            .bind(id)
            .fetch_all(&state.db)
            .await?;
    let tools = rows.iter().filter_map(|d| super::Tool::read(serde_json::from_str(d).ok()?).ok());
    let view = |t: super::Tool| ToolView {
        title: t.title().map(Into::into),
        description: t.description().into(),
        hints: t.hints().cloned(),
        enabled: !disabled.contains(&t.name),
        name: t.name,
    };
    Ok(Json(tools.map(view).collect()))
}

#[derive(Deserialize)]
struct SetTools {
    disabled: Vec<String>,
}

async fn set_tools(
    State(state): State<AppState>,
    m: Manager,
    Path(id): Path<Uuid>,
    Json(mut req): Json<SetTools>,
) -> Result<StatusCode> {
    own(&state, &m, id).await?;
    req.disabled.sort();
    req.disabled.dedup();
    let mut tx = state.db.begin().await?;
    let name: String = sqlx::query_scalar("update mcp_servers set disabled_tools = $2 where id = $1 returning name")
        .bind(id)
        .bind(&req.disabled)
        .fetch_one(&mut *tx)
        .await?;
    audit(&mut tx, &m.0.actor.user, m.org(), "mcp_server.tools", &name, json!({ "disabled": req.disabled })).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

// ---- For everyone: what there is to use, and one's own accounts ----

#[derive(Serialize)]
struct Connection {
    id: Uuid,
    name: String,
    /// Whether each person signs in with their own account.
    personal: bool,
    /// Whether it is ready to use, as far as signing in goes.
    connected: bool,
    /// It was connected, but the server no longer accepts that.
    broken: bool,
    code_mode: bool,
    tools: Vec<Value>,
}

async fn connections(State(state): State<AppState>, m: Member) -> Result<Json<Vec<Connection>>> {
    let tokens: Vec<(Uuid, bool)> =
        sqlx::query_as("select server_id, broken from mcp_tokens where user_id is null or user_id = $1")
            .bind(m.actor.user.id)
            .fetch_all(&state.db)
            .await?;
    let snap = state.snapshot.load();
    let may = snap.reach(m.org, m.actor.user.id).1;
    let view = |s: &Arc<Server>| {
        let token = tokens.iter().find(|(id, _)| *id == s.id).map(|(_, broken)| *broken);
        Connection {
            id: s.id,
            name: s.name.clone(),
            personal: matches!(s.auth, Auth::Personal),
            connected: !s.uses_oauth() || token == Some(false),
            broken: s.uses_oauth() && token == Some(true),
            code_mode: s.code_mode,
            tools: s
                .tools
                .iter()
                .filter(|t| may.permits(&format!("{}/{}", s.name, t.name)))
                .map(|t| json!({ "name": t.name, "title": t.title(), "description": t.description() }))
                .collect(),
        }
    };
    Ok(Json(snap.mcp_for(m.org).filter(|s| may.reaches(s)).map(view).collect()))
}

/// Finds a server this person may connect: their own account, or everyone's if they manage it.
async fn connectable(state: &AppState, m: &Manager, id: Uuid) -> Result<Arc<Server>> {
    let v = view(state, id).await?;
    let (m, manages) = (&m.0, m.0.need(Perm::Services).is_ok() && m.edits(v.owner_id, &v.used_by));
    let snap = state.snapshot.load();
    let server = if manages {
        snap.mcp_server(id).cloned()
    } else {
        let may = snap.reach(m.org, m.actor.user.id).1;
        snap.mcp_for(m.org).find(|s| s.id == id && may.reaches(s)).cloned()
    };
    let server = server.ok_or(ApiError::NotFound)?;
    match server.auth {
        Auth::Personal => Ok(server),
        Auth::Shared if manages => Ok(server),
        Auth::Shared => Err(ApiError::Forbidden("Only administrators can do this")),
        _ => Err(ApiError::Invalid("This server does not use accounts".into())),
    }
}

/// Answers with the address where the person signs in.
async fn connect(
    State(state): State<AppState>,
    m: Member,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Value>> {
    let m = Manager(m);
    let server = connectable(&state, &m, id).await?;
    let m = m.0;
    let origin = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()).unwrap_or_default();
    let url = oauth::start(&state, &server, m.actor.user.id, origin).await.map_err(ApiError::Invalid)?;
    Ok(Json(json!({ "url": url })))
}

async fn disconnect(State(state): State<AppState>, m: Member, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let m = Manager(m);
    let server = connectable(&state, &m, id).await?;
    let m = m.0;
    let personal = matches!(server.auth, Auth::Personal);
    let mut tx = state.db.begin().await?;
    sqlx::query("delete from mcp_tokens where server_id = $1 and user_id is not distinct from $2")
        .bind(id)
        .bind(personal.then_some(m.actor.user.id))
        .execute(&mut *tx)
        .await?;
    let org = personal.then_some(m.org);
    audit(&mut tx, &m.actor.user, org, "mcp.disconnect", &server.name, json!({})).await?;
    tx.commit().await?;
    oauth::changed(&state, id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Where a sign-in ends up. This is a page load, so problems are shown on a page too.
async fn callback(State(state): State<AppState>, actor: Result<Actor>, Query(r): Query<oauth::Returned>) -> Redirect {
    let back = |page: &str, field: &str, text: &str| {
        let mut url = reqwest::Url::parse("http://here").expect("valid");
        url.query_pairs_mut().append_pair(field, text);
        Redirect::to(&format!("{page}?{}", url.query().unwrap_or_default()))
    };
    let Ok(actor) = actor else {
        return back("/connections", "failed", "Sign in to OpnRelAI first, then connect the account again");
    };
    let server = match oauth::finish(&state, actor.user.id, r).await {
        Ok(s) => s,
        Err(e) => return back("/connections", "failed", &e),
    };
    let shared = matches!(server.auth, Auth::Shared);
    if let Ok(mut db) = state.db.acquire().await {
        let _ = audit(&mut db, &actor.user, None, "mcp.connect", &server.name, json!({ "shared": shared })).await;
    }
    // Now its tools can be listed.
    let caller = Caller {
        scope: String::new(),
        user: (!shared).then_some(actor.user.id),
        headers: Arc::new(HeaderMap::new()),
        client: Client::itself(None),
        brief: true,
    };
    let _ = tokio::time::timeout(Duration::from_secs(20), catalog::sync(&state, server.id, Some(&caller))).await;
    back(if shared { "/mcp-servers" } else { "/connections" }, "connected", &server.name)
}
