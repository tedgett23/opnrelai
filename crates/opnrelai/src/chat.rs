//! The chat page. It uses models and MCP tools as if the person had a key of their own, so the same
//! permissions, limits and logs apply. Replies are written here and not in the browser, so they
//! finish even if the page is closed. Temporary chats live only in the browser, which sends the
//! whole conversation each time.
use crate::{
    access::Member,
    admin::Result,
    error::ApiError,
    logs::Receipt,
    mcp::{
        self, Auth, Object, SEPARATOR,
        serve::{Running, Visit},
    },
    models::{Thinking, learn_context},
    providers::Kind,
    relay,
    snapshot::{Api, Snapshot, VirtualKey},
    sse,
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use futures_util::{StreamExt, future::join_all, stream};
use http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// How often a model may call tools before it has to answer.
const MAX_ROUNDS: usize = 30;
/// Characters of a tool's result that the model gets to see.
const MAX_RESULT: usize = 100_000;
/// Files that go with one message, and the size of them together. Providers refuse requests much larger.
const MAX_FILES: usize = 10;
const MAX_FILE_BYTES: usize = 30 * 1024 * 1024;
/// What providers accept as the name of a tool.
const MAX_NAME: usize = 64;
/// How long a chat stays reserved for a node that is no longer there, and how often one that is says so.
const BUSY: &str = "30 seconds";
const BEAT: Duration = Duration::from_secs(10);
const PAGE: i64 = 50;
/// The scope under which `Mcp` finds replies that can be stopped.
const STOP: &str = "chat";

pub fn router(max_body: usize) -> Router<AppState> {
    Router::new()
        .route("/", get(list))
        .route("/options", get(options))
        // Temporary chats send all that was said.
        .route("/reply", post(reply).layer(DefaultBodyLimit::max(max_body)))
        .route("/{id}", get(show).patch(rename).delete(delete))
        .route("/{id}/stop", post(stop))
}

/// Everyone in an org may chat in it. Administrators of the install join one first, as for a personal key.
fn check_member(m: &Member) -> Result<()> {
    if m.actor.orgs.contains_key(&m.org) {
        return Ok(());
    }
    Err(ApiError::Forbidden("Join this organization to chat in it"))
}

fn key_for(snap: &Snapshot, m: &Member, team: Option<Uuid>) -> VirtualKey {
    let user = &m.actor.user;
    let name = if user.name.is_empty() { &user.email } else { &user.name };
    snap.person(m.org, team, user.id, format!("Chat ({name})"))
}

// ---- What there is to choose from ----

/// Providers list everything they have, without saying what it is for.
fn can_chat(model: &str) -> bool {
    let name = model.to_ascii_lowercase();
    let other = [
        "embed",
        "whisper",
        "tts",
        "dall-e",
        "moderation",
        "transcribe",
        "rerank",
        "gpt-image",
        "sora-",
        "-realtime",
        "davinci",
        "babbage",
    ];
    !other.iter().any(|o| name.contains(o))
}

/// How many tokens a model can read, if that is known.
fn context_of(snap: &Snapshot, key: &VirtualKey, model: &str) -> Option<i64> {
    let route = snap.resolve(key.org_id, &key.access, model).ok()?;
    // Any of a route's targets may answer.
    let sizes: Option<Vec<i64>> =
        route.tiers.iter().flatten().map(|t| t.provider.contexts.get(&t.model).copied()).collect();
    sizes?.into_iter().min()
}

/// How much a model can be told to think. All of a route's targets have to agree.
fn thinking_of(snap: &Snapshot, key: &VirtualKey, model: &str) -> Option<Thinking> {
    let route = snap.resolve(key.org_id, &key.access, model).ok()?;
    let mut all = route.tiers.iter().flatten().map(|t| t.provider.thinking.get(&t.model));
    let first = all.next()??;
    all.all(|t| t == Some(first)).then(|| first.clone())
}

#[derive(Deserialize)]
struct Paying {
    team: Option<Uuid>,
}

async fn options(State(state): State<AppState>, m: Member, Query(q): Query<Paying>) -> Result<Json<Value>> {
    check_member(&m)?;
    // They may have left the team that was used last.
    let teams = m.own_teams(&state.db).await?;
    let team = teams.iter().map(|t| t.0).find(|t| Some(*t) == q.team).or(teams.first().map(|t| t.0));
    let snap = state.snapshot.load_full();
    let key = Arc::new(key_for(&snap, &m, team));
    let (routes, models) = snap.models_for(key.org_id, &key.access);
    let context = |id: &str| context_of(&snap, &key, id);
    let thinking = |id: &str| thinking_of(&snap, &key, id);
    let mut all: Vec<Value> = routes
        .into_iter()
        .map(|r| json!({ "id": r, "name": r, "provider": null, "context": context(r), "thinking": thinking(r) }))
        .collect();
    all.extend(models.into_iter().filter(|(_, m)| can_chat(m)).map(|(p, m)| {
        let id = format!("{p}/{m}");
        let (context, thinking) = (context(&id), thinking(&id));
        json!({ "id": id, "name": m, "provider": p, "context": context, "thinking": thinking })
    }));

    let tokens: HashMap<Uuid, bool> =
        sqlx::query_as("select server_id, broken from mcp_tokens where user_id is null or user_id = $1")
            .bind(m.actor.user.id)
            .fetch_all(&state.db)
            .await?
            .into_iter()
            .collect();
    let visit = Visit::on_chat(state.clone(), snap.clone(), key, None);
    let servers: Vec<Value> = visit
        .servers()
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "tools": visit.tools(s).count(),
                "personal": matches!(s.auth, Auth::Personal),
                "connected": !s.uses_oauth() || tokens.get(&s.id) == Some(&false),
            })
        })
        .collect();
    let teams: Vec<Value> = teams.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect();
    let logged = snap.org(m.org).log_content;
    Ok(Json(json!({ "models": all, "servers": servers, "logged": logged, "teams": teams, "team": team })))
}

// ---- Saved chats ----

#[derive(Serialize, sqlx::FromRow)]
struct ChatView {
    id: Uuid,
    title: String,
    model: String,
    effort: Option<String>,
    servers: Vec<String>,
    allowed: Vec<String>,
    cost_nanos: Option<i64>,
    /// Who pays.
    team_id: Option<Uuid>,
    /// A reply is being written.
    busy: bool,
    updated_at: DateTime<Utc>,
}

/// `$1` is the person and `$2` the org, for every query on chats.
macro_rules! select_chats {
    ($rest:literal) => {
        concat!(
            "select id, title, model, effort, servers, allowed, cost_nanos, team_id, coalesce(busy_until > now(), false) as busy, updated_at
             from chats where user_id = $1 and org_id = $2 ",
            $rest
        )
    };
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    q: String,
    before: Option<DateTime<Utc>>,
}

async fn list(State(state): State<AppState>, m: Member, Query(q): Query<ListQuery>) -> Result<Json<Value>> {
    let mut chats: Vec<ChatView> = sqlx::query_as(select_chats!(
        "and strpos(lower(title), lower($3)) > 0 and ($4::timestamptz is null or updated_at < $4)
         order by updated_at desc, id desc limit $5"
    ))
    .bind(m.actor.user.id)
    .bind(m.org)
    .bind(q.q.trim())
    .bind(q.before)
    .bind(PAGE + 1)
    .fetch_all(&state.db)
    .await?;
    let more = chats.len() > PAGE as usize;
    chats.truncate(PAGE as usize);
    Ok(Json(json!({ "chats": chats, "more": more })))
}

async fn load(state: &AppState, id: Uuid, from: usize) -> Result<Vec<Value>, sqlx::Error> {
    let rows: Vec<String> = sqlx::query_scalar(
        "select message::text from chat_messages where chat_id = $1 and position >= $2 order by position",
    )
    .bind(id)
    .bind(i32::try_from(from).unwrap_or(i32::MAX))
    .fetch_all(&state.db)
    .await?;
    Ok(rows.iter().filter_map(|r| serde_json::from_str(r).ok()).collect())
}

async fn find(state: &AppState, m: &Member, id: Uuid) -> Result<ChatView> {
    let chat = sqlx::query_as(select_chats!("and id = $3")).bind(m.actor.user.id).bind(m.org).bind(id);
    Ok(chat.fetch_one(&state.db).await?)
}

#[derive(Deserialize)]
struct ShowQuery {
    /// Leaves out messages before this one, which can have large files.
    #[serde(default)]
    from: usize,
}

async fn show(
    State(state): State<AppState>,
    m: Member,
    Path(id): Path<Uuid>,
    Query(q): Query<ShowQuery>,
) -> Result<Json<Value>> {
    // In this order, a reply that ends in between is fetched again instead of missed.
    let chat = find(&state, &m, id).await?;
    let mut out = json!(chat);
    out["messages"] = load(&state, id, q.from).await?.into();
    Ok(Json(out))
}

#[derive(Deserialize)]
struct Rename {
    title: String,
}

async fn rename(
    State(state): State<AppState>,
    m: Member,
    Path(id): Path<Uuid>,
    Json(req): Json<Rename>,
) -> Result<StatusCode> {
    let title = title_from(&req.title);
    if title.is_empty() {
        return Err(ApiError::Invalid("Give the chat a name".into()));
    }
    find(&state, &m, id).await?;
    sqlx::query("update chats set title = $2 where id = $1").bind(id).bind(title).execute(&state.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete(State(state): State<AppState>, m: Member, Path(id): Path<Uuid>) -> Result<StatusCode> {
    find(&state, &m, id).await?;
    tell_to_stop(&state, id).await;
    sqlx::query("delete from chats where id = $1").bind(id).execute(&state.db).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn stop(State(state): State<AppState>, m: Member, Path(id): Path<Uuid>) -> Result<StatusCode> {
    find(&state, &m, id).await?;
    tell_to_stop(&state, id).await;
    Ok(StatusCode::NO_CONTENT)
}

/// The reply may be written on another node.
async fn tell_to_stop(state: &AppState, id: Uuid) {
    let note = json!({ "cancel": STOP, "id": id.to_string() });
    state.mcp.hear(&note.to_string());
    mcp::tell_nodes(&state.db, note).await;
}

/// The start of the first message, until the person picks something better.
fn title_from(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ").replace('\0', "");
    match words.char_indices().nth(80) {
        Some((end, _)) => format!("{}…", words[..end].trim_end()),
        None => words,
    }
}

// ---- Asking for a reply ----

#[derive(Deserialize)]
struct Ask {
    /// The saved chat this is for. Missing for a new one.
    chat: Option<Uuid>,
    #[serde(default)]
    temporary: bool,
    /// All that was said before, for a temporary chat.
    #[serde(default)]
    messages: Vec<Value>,
    /// Drops everything from this message on, to change it or to get another reply.
    keep: Option<usize>,
    text: Option<String>,
    /// What goes with the text.
    #[serde(default)]
    files: Vec<File>,
    /// Summarize what was said, instead of replying.
    #[serde(default)]
    compact: bool,
    model: String,
    /// Which of their teams pays, for people in several.
    team: Option<Uuid>,
    /// How much to think, if not as much as the model does by itself.
    effort: Option<String>,
    #[serde(default)]
    servers: Vec<String>,
    /// Tools that may run without asking first.
    #[serde(default)]
    allowed: Vec<String>,
    /// Whether tool calls that waited for the person may run.
    #[serde(default)]
    answers: HashMap<String, bool>,
    /// The date where the person is.
    #[serde(default)]
    today: String,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum FileKind {
    Image,
    Pdf,
    Text,
}

#[derive(Deserialize, Serialize)]
struct File {
    name: String,
    kind: FileKind,
    /// The text itself, or a data URL.
    data: String,
}

fn check_files(files: Vec<File>) -> Result<Vec<File>> {
    if files.len() > MAX_FILES {
        return Err(ApiError::Invalid(format!("Attach up to {MAX_FILES} files at a time")));
    }
    if files.iter().map(|f| f.data.len()).sum::<usize>() > MAX_FILE_BYTES {
        return Err(ApiError::Invalid("These files are too large together".into()));
    }
    let checked = files.into_iter().map(|f| {
        let name: String = f.name.chars().filter(|c| !c.is_control()).take(200).collect();
        let types: &[&str] = match f.kind {
            FileKind::Text => return Ok(File { name, data: f.data.replace('\0', ""), ..f }),
            FileKind::Image => &["image/png", "image/jpeg", "image/gif", "image/webp"],
            FileKind::Pdf => &["application/pdf"],
        };
        let inside = f.data.strip_prefix("data:").and_then(|d| d.split_once(";base64,"));
        let base64 = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=');
        if inside.is_some_and(|(t, d)| types.contains(&t) && !d.is_empty() && d.bytes().all(base64)) {
            Ok(File { name, ..f })
        } else {
            Err(ApiError::Invalid(format!("{name} is not a picture, PDF or text file")))
        }
    });
    checked.collect()
}

async fn reply(State(state): State<AppState>, m: Member, Json(req): Json<Ask>) -> Result<Response> {
    check_member(&m)?;
    let text = req.text.as_deref().map(|t| t.trim().replace('\0', "")).filter(|t| !t.is_empty());
    let files = check_files(req.files)?;
    let title = text.clone().or(files.first().map(|f| f.name.clone()));
    if req.model.is_empty() || req.model.len() > 500 {
        return Err(ApiError::Invalid("Choose a model".into()));
    }
    if req.effort.as_ref().is_some_and(|e| e.len() > 20 || e.contains('\0')) {
        return Err(ApiError::Invalid("That is not a way to think".into()));
    }
    if req.servers.len() > 1000 || req.allowed.len() > 1000 {
        return Err(ApiError::Invalid("That list is too long".into()));
    }
    let team = m.paying_team(&state.db, req.team).await?;
    let (tx, rx) = mpsc::unbounded_channel();
    let stop = CancellationToken::new();
    let mut run = Run {
        state: state.clone(),
        member: m,
        team,
        chat: None,
        model: req.model,
        effort: req.effort,
        servers: req.servers,
        allowed: req.allowed,
        today: req.today.chars().filter(|c| !c.is_control()).take(60).collect(),
        messages: req.messages,
        out: tx,
        stop: stop.clone(),
        partial_at: Instant::now(),
        can_compact: true,
    };
    let mut guards = None;
    if !req.temporary {
        let id = run.open(req.chat, title.as_deref()).await?;
        let place = (STOP.to_owned(), id.to_string());
        guards = Some((Busy::hold(state.clone(), id), Running::new(state.clone(), place, stop)));
    }
    let begun = match run.begin(req.keep, text, files).await {
        Ok(()) if req.compact && !run.open_calls().is_empty() => {
            Err(ApiError::Invalid("Answer the tool that is waiting first".into()))
        }
        other => other,
    };
    if let Err(e) = begun {
        run.close().await;
        return Err(e);
    }
    tokio::spawn(async move {
        run.work(req.answers, req.compact).await;
        run.close().await;
        drop(guards);
    });
    let events = stream::unfold(rx, |mut rx| async move {
        let event: Value = rx.recv().await?;
        Some((Ok::<_, std::convert::Infallible>(Event::default().data(event.to_string())), rx))
    });
    // Otherwise nginx holds events back.
    let headers = [("x-accel-buffering", "no"), ("cache-control", "no-cache, no-transform")];
    Ok((headers, Sse::new(events).keep_alive(KeepAlive::default())).into_response())
}

/// Keeps a chat reserved while a reply is written, so no two are written at once.
struct Busy(tokio::task::JoinHandle<()>);

impl Busy {
    fn hold(state: AppState, id: Uuid) -> Self {
        Self(tokio::spawn(async move {
            let q = format!(
                "update chats set busy_until = now() + interval '{BUSY}' where id = $1 and busy_until is not null"
            );
            loop {
                tokio::time::sleep(BEAT).await;
                let q = sqlx::query(sqlx::AssertSqlSafe(q.clone())).bind(id);
                if let Err(e) = q.execute(&state.db).await {
                    tracing::warn!("could not say that a chat is still being answered: {e}");
                }
            }
        }))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Run {
    state: AppState,
    member: Member,
    /// Who pays.
    team: Option<Uuid>,
    /// None for a temporary chat.
    chat: Option<Uuid>,
    model: String,
    effort: Option<String>,
    servers: Vec<String>,
    allowed: Vec<String>,
    today: String,
    messages: Vec<Value>,
    out: mpsc::UnboundedSender<Value>,
    stop: CancellationToken,
    /// When an unfinished reply was last saved.
    partial_at: Instant,
    /// Not tried again in the same reply after it failed.
    can_compact: bool,
}

/// How making room in a chat went.
enum Room {
    /// There is enough, or nothing that could go.
    Kept,
    Made,
    Stopped,
    Failed(String),
}

/// A tool as the model knows it.
struct Offer {
    /// Its name for `Visit::call_tool`.
    name: String,
    title: String,
    read_only: bool,
    definition: Value,
}

impl Run {
    fn say(&self, event: Value) {
        let _ = self.out.send(event);
    }

    /// Reserves a saved chat, or makes a new one.
    async fn open(&mut self, id: Option<Uuid>, title: Option<&str>) -> Result<Uuid> {
        let (user, org) = (self.member.actor.user.id, self.member.org);
        let Some(id) = id else {
            let title = title_from(title.ok_or_else(|| ApiError::Invalid("Write a message first".into()))?);
            let id = Uuid::now_v7();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "insert into chats (id, user_id, org_id, title, model, servers, allowed, effort, team_id, busy_until)
                 values ($1, $2, $3, $4, $5, $6, $7, $8, $9, now() + interval '{BUSY}')"
            )))
            .bind(id)
            .bind(user)
            .bind(org)
            .bind(&title)
            .bind(&self.model)
            .bind(&self.servers)
            .bind(&self.allowed)
            .bind(&self.effort)
            .bind(self.team)
            .execute(&self.state.db)
            .await?;
            self.chat = Some(id);
            self.messages.clear();
            self.say(json!({ "type": "chat", "id": id, "title": title }));
            return Ok(id);
        };
        let taken = sqlx::query(sqlx::AssertSqlSafe(format!(
            "update chats set busy_until = now() + interval '{BUSY}', updated_at = now(), model = $4, servers = $5, allowed = $6, effort = $7, team_id = $8
             where user_id = $1 and org_id = $2 and id = $3 and (busy_until is null or busy_until <= now())"
        )))
        .bind(user)
        .bind(org)
        .bind(id)
        .bind(&self.model)
        .bind(&self.servers)
        .bind(&self.allowed)
.bind(&self.effort)
.bind(self.team)
        .execute(&self.state.db)
        .await?;
        if taken.rows_affected() == 0 {
            find(&self.state, &self.member, id).await?;
            return Err(ApiError::Conflict("A reply is still being written in this chat".into()));
        }
        self.chat = Some(id);
        self.messages = match load(&self.state, id, 0).await {
            Ok(m) => m,
            Err(e) => {
                self.close().await;
                return Err(e.into());
            }
        };
        Ok(id)
    }

    /// Applies what the person did: cut the chat short, or say something new.
    async fn begin(&mut self, keep: Option<usize>, text: Option<String>, files: Vec<File>) -> Result<()> {
        if let Some(keep) = keep.filter(|k| *k < self.messages.len()) {
            self.messages.truncate(keep);
            if let Some(id) = self.chat {
                sqlx::query("delete from chat_messages where chat_id = $1 and position >= $2")
                    .bind(id)
                    .bind(keep as i32)
                    .execute(&self.state.db)
                    .await?;
            }
        }
        if text.is_some() || !files.is_empty() {
            // Talking on instead of answering means no.
            for call in self.open_calls() {
                self.push(tool_result(&call, NOT_ALLOWED, true)).await?;
            }
            let mut message = json!({ "role": "user", "content": text.unwrap_or_default() });
            if !files.is_empty() {
                message["files"] = json!(files);
            }
            self.push(message).await?;
        }
        if self.messages.is_empty() {
            return Err(ApiError::Invalid("Write a message first".into()));
        }
        Ok(())
    }

    /// Adds a message to the chat, for good.
    async fn push(&mut self, message: Value) -> Result<()> {
        self.save(&message).await?;
        self.say(json!({ "type": "message", "message": message }));
        self.messages.push(message);
        Ok(())
    }

    /// Stores a message as the last one, over an unfinished version of it.
    async fn save(&self, message: &Value) -> Result<(), sqlx::Error> {
        let Some(id) = self.chat else { return Ok(()) };
        sqlx::query(
            "insert into chat_messages (chat_id, position, message) values ($1, $2, $3::text::json)
             on conflict (chat_id, position) do update set message = excluded.message",
        )
        .bind(id)
        .bind(self.messages.len() as i32)
        .bind(message.to_string())
        .execute(&self.state.db)
        .await
        .map(drop)
    }

    async fn close(&self) {
        let Some(id) = self.chat else { return };
        let q = sqlx::query("update chats set busy_until = null, updated_at = now() where id = $1").bind(id);
        if let Err(e) = q.execute(&self.state.db).await {
            tracing::warn!("could not mark a chat as answered: {e}");
        }
    }

    /// Calls the model made that have no result yet.
    fn open_calls(&self) -> Vec<Value> {
        let Some(at) = self.messages.iter().rposition(|m| m["role"] == "assistant") else { return vec![] };
        let after = &self.messages[at + 1..];
        if after.iter().any(|m| m["role"] == "user") {
            return vec![];
        }
        let calls = self.messages[at]["tool_calls"].as_array().cloned().unwrap_or_default();
        calls.into_iter().filter(|c| !after.iter().any(|m| m["id"] == c["id"])).collect()
    }

    async fn work(&mut self, answers: HashMap<String, bool>, compact: bool) {
        let done = if compact { self.compact_by_hand().await } else { self.rounds(answers).await };
        if let Err(e) = done {
            if let ApiError::Internal(e) = &e {
                tracing::error!("a chat reply failed: {e:#}");
            }
            self.say(json!({ "type": "error", "message": "This reply could not be saved. Try again in a moment" }));
        }
        self.say(json!({ "type": "done" }));
    }

    async fn compact_by_hand(&mut self) -> Result<()> {
        let snap = self.state.snapshot.load_full();
        let key = Arc::new(key_for(&snap, &self.member, self.team));
        let visit = Visit::on_chat(self.state.clone(), snap.clone(), key.clone(), Some(self.servers.clone()));
        let offers = if self.servers.is_empty() { vec![] } else { offers(&visit) };
        let problem = match self.make_room(&snap, &key, &visit, &offers, true).await? {
            Room::Kept => "There is nothing to compact yet".into(),
            Room::Failed(e) => format!("The chat could not be compacted. {e}"),
            Room::Made | Room::Stopped => return Ok(()),
        };
        self.say(json!({ "type": "error", "message": problem }));
        Ok(())
    }

    /// Puts a summary in place of older messages. They stay in the chat, but models no longer get them.
    async fn make_room(
        &mut self,
        snap: &Arc<Snapshot>,
        key: &Arc<VirtualKey>,
        visit: &Visit,
        offers: &[Offer],
        by_hand: bool,
    ) -> Result<Room> {
        let context = context_of(snap, key, &self.model).map(|c| c as usize);
        let Some(upto) = cut(&self.messages, context, by_hand) else { return Ok(Room::Kept) };
        self.say(json!({ "type": "compacting" }));
        let mut old = self.messages[..upto].to_vec();
        // The last summary may have been written after some of what it left out.
        let last = self.messages.iter().rposition(|m| m["role"] == "summary");
        old.extend(last.filter(|at| *at >= upto).map(|at| self.messages[at].clone()));

        let started = Instant::now();
        let mut costs = Vec::new();
        let mut problem = String::new();
        for as_text in [false, true] {
            let room = context.map(|c| c * 3 / 4);
            let messages = if as_text {
                // Every model can read this, whatever was wrong with the first try.
                let text = format!("{}\n\n---\n\n{SUMMARIZE}", transcript(&old, room.unwrap_or(16_000)));
                vec![json!({ "role": "user", "content": text })]
            } else {
                if room.is_some_and(|r| weigh(since_summary(&old).1) > r) {
                    continue;
                }
                // The same start as the last request, which providers charge less for.
                let mut all = old.clone();
                all.push(json!({ "role": "user", "content": SUMMARIZE }));
                for_model(&all, &self.model, self.system(visit, offers), caches(snap, key, &self.model))
            };
            let (answer, stopped, receipt) =
                self.request(snap, key, messages, if as_text { &[] } else { offers }, true).await?;
            costs.extend(receipt.as_ref().and_then(|r| r.cost_nanos));
            if stopped {
                return Ok(Room::Stopped);
            }
            if let Some(e) = answer.error {
                problem = e;
            } else if !answer.calls.is_empty() || answer.finish == "length" || answer.text.trim().is_empty() {
                problem = "The model did not write a summary".into();
            } else {
                let text = answer.text.trim();
                let size = text.len() / 4 + weigh(&self.messages[upto..]);
                let mut message = json!({
                    "role": "summary", "content": text, "model": self.model, "upto": upto, "size": size,
                    "ms": started.elapsed().as_millis() as u64,
                });
                if !costs.is_empty() {
                    message["cost_nanos"] = costs.iter().sum::<i64>().into();
                }
                self.push(message).await?;
                return Ok(Room::Made);
            }
        }
        tracing::warn!("a chat could not be compacted: {problem}");
        Ok(Room::Failed(problem))
    }

    async fn rounds(&mut self, mut answers: HashMap<String, bool>) -> Result<()> {
        for round in 0..=MAX_ROUNDS {
            // Fresh each time, so a change of permissions counts straight away.
            let snap = self.state.snapshot.load_full();
            let key = Arc::new(key_for(&snap, &self.member, self.team));
            let visit = Visit::on_chat(self.state.clone(), snap.clone(), key.clone(), Some(self.servers.clone()));
            let offers = if self.servers.is_empty() { vec![] } else { offers(&visit) };
            if !self.settle(&visit, &offers, std::mem::take(&mut answers)).await? {
                return Ok(());
            }
            if round == MAX_ROUNDS {
                let error = format!("This took more than {MAX_ROUNDS} rounds of tools, so it was paused");
                return self
                    .push(json!({ "role": "assistant", "content": "", "model": self.model, "error": error }))
                    .await;
            }
            if self.can_compact {
                match self.make_room(&snap, &key, &visit, &offers, false).await? {
                    Room::Kept | Room::Made => {}
                    Room::Stopped => {
                        let stopped =
                            json!({ "role": "assistant", "content": "", "model": self.model, "stopped": true });
                        return self.push(stopped).await;
                    }
                    // It may still fit.
                    Room::Failed(_) => self.can_compact = false,
                }
            }
            let message = self.ask_model(&snap, &key, &visit, &offers).await?;
            let over = message["tool_calls"].is_null() || !message["error"].is_null() || message["stopped"] == true;
            self.push(message).await?;
            self.learn_context(&snap, &key).await;
            if over {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Ollama only says how much a model can read while it runs.
    async fn learn_context(&self, snap: &Snapshot, key: &VirtualKey) {
        let Ok(route) = snap.resolve(key.org_id, &key.access, &self.model) else { return };
        let mut news = false;
        for t in route.tiers.iter().flatten().filter(|t| t.provider.kind == Kind::Ollama) {
            match learn_context(&self.state, &t.provider, &t.model).await {
                Ok(new) => news |= new,
                Err(e) => tracing::warn!("could not remember how much {} can read: {e:#}", t.model),
            }
        }
        if news {
            let context = context_of(&self.state.snapshot.load(), key, &self.model);
            self.say(json!({ "type": "context", "model": self.model, "context": context }));
        }
    }

    /// Runs the tools the model asked for. False when the person has to say something first.
    async fn settle(&mut self, visit: &Visit, offers: &[Offer], answers: HashMap<String, bool>) -> Result<bool> {
        let (mut waiting, mut ready) = (false, Vec::new());
        for call in self.open_calls() {
            let name = call["name"].as_str().unwrap_or_default();
            let offer = offers.iter().find(|o| o.definition["function"]["name"] == name);
            let free = offer.is_none_or(|o| o.read_only) || self.allowed.iter().any(|a| a == name);
            match answers.get(call["id"].as_str().unwrap_or_default()) {
                Some(false) => self.push(tool_result(&call, NOT_ALLOWED, true)).await?,
                None if !free => waiting = true,
                _ => ready.push((call, offer.map(|o| o.name.clone()))),
            }
        }
        if !ready.is_empty() {
            let running = ready.iter().map(|(call, name)| async move {
                let Some(name) = name else { return tool_result(call, "This tool is not switched on", true) };
                let text = call["arguments"].as_str().unwrap_or_default();
                let arguments = if text.trim().is_empty() { Ok(json!({})) } else { serde_json::from_str(text) };
                let Ok(arguments @ Value::Object(_)) = arguments else {
                    return tool_result(call, "The arguments were not valid JSON", true);
                };
                let params = Object::from_iter([("name".into(), json!(name)), ("arguments".into(), arguments)]);
                let (said, failed) = match visit.clone().call_tool(params, None).await {
                    Ok(r) => (readable(&r), r["isError"] == true),
                    Err(e) => (e["message"].as_str().unwrap_or("The server reported an error").to_owned(), true),
                };
                tool_result(call, &said, failed)
            });
            let gone = gone(self.chat, self.out.clone());
            let results = tokio::select! {
                r = join_all(running) => r,
                () = self.stop.cancelled() => vec![],
                () = gone => vec![],
            };
            if results.is_empty() {
                for (call, _) in &ready {
                    self.push(tool_result(call, "Stopped before it finished", true)).await?;
                }
                return Ok(false);
            }
            for r in results {
                self.push(r).await?;
            }
        }
        Ok(!waiting)
    }

    async fn ask_model(
        &mut self,
        snap: &Arc<Snapshot>,
        key: &Arc<VirtualKey>,
        visit: &Visit,
        offers: &[Offer],
    ) -> Result<Value> {
        let started = Instant::now();
        let messages =
            for_model(&self.messages, &self.model, self.system(visit, offers), caches(snap, key, &self.model));
        let (answer, stopped, receipt) = self.request(snap, key, messages, offers, false).await?;
        let mut message = answer.message(&self.model, offers, started);
        if stopped {
            message["stopped"] = true.into();
        } else if answer.finish == "length" && answer.error.is_none() {
            message["cut"] = true.into();
        }
        if let Some(r) = receipt {
            message["cost_nanos"] = json!(r.cost_nanos);
            if let Some(u) = r.usage {
                message["input_tokens"] = u.input.into();
                message["output_tokens"] = u.output.into();
            }
        }
        Ok(message)
    }

    /// Sends a request to the model. The last value is what it came to, if it got that far.
    async fn request(
        &mut self,
        snap: &Arc<Snapshot>,
        key: &Arc<VirtualKey>,
        messages: Vec<Value>,
        offers: &[Offer],
        quiet: bool,
    ) -> Result<(Answer, bool, Option<Receipt>)> {
        let started = Instant::now();
        let mut answer = Answer::default();
        let out = if quiet { mpsc::unbounded_channel().0 } else { self.out.clone() };
        let mut body = json!({ "model": self.model, "stream": true, "messages": messages });
        if !offers.is_empty() {
            body["tools"] = offers.iter().map(|o| o.definition.clone()).collect();
        }
        // `on` is what such a model does anyway.
        if let Some(effort) = self.effort.as_ref().filter(|e| *e != "on")
            && thinking_of(snap, key, &self.model).is_some_and(|t| t.levels.contains(effort))
        {
            body["reasoning"] = json!({ "effort": effort });
        }
        let (tx, rx) = oneshot::channel();
        // Nothing from the browser is passed on: its cookie opens this gateway.
        let none = HeaderMap::new();
        let body = body.to_string().into();
        let sent = relay::send(self.state.clone(), snap, key, Api::Chat, &none, None, body, Some(tx));
        let stop = self.stop.clone();
        let gone = gone(self.chat, self.out.clone());
        tokio::pin!(gone);
        let sent = tokio::select! {
            r = sent => Some(r),
            () = stop.cancelled() => None,
            () = &mut gone => None,
        };
        let mut stopped = sent.is_none();
        match sent {
            None => {}
            Some(Err(e)) => answer.error = Some(e.message().to_owned()),
            Some(Ok(res)) => {
                let events = res
                    .headers()
                    .get(http::header::CONTENT_TYPE)
                    .is_some_and(|t| t.as_bytes().starts_with(b"text/event-stream"));
                let mut whole = Vec::new();
                let mut splitter = sse::Splitter::default();
                let mut body = res.into_body().into_data_stream();
                loop {
                    let chunk = tokio::select! {
                        c = body.next() => c,
                        () = stop.cancelled() => { stopped = true; break }
                        () = &mut gone => { stopped = true; break }
                    };
                    match chunk {
                        None => break,
                        Some(Err(_)) => {
                            answer.error = Some("The provider's reply broke off".into());
                            break;
                        }
                        Some(Ok(bytes)) if !events => whole.extend_from_slice(&bytes),
                        Some(Ok(bytes)) => splitter.push(&bytes, |e| answer.event(e, &out)),
                    }
                    // The page has it all until it is closed. After that, coming back should show how far it is.
                    if !quiet && self.out.is_closed() && self.partial_at.elapsed() > Duration::from_secs(1) {
                        self.partial_at = Instant::now();
                        self.save(&answer.message(&self.model, offers, started)).await?;
                    }
                }
                if events {
                    splitter.finish(|e| answer.event(e, &out));
                } else if let Ok(v) = serde_json::from_slice::<Value>(&whole) {
                    // Some servers do not stream.
                    answer.read(&v, &v["choices"][0]["message"], &out);
                }
            }
        }
        let receipt = rx.await.ok();
        if stopped {
            // Half a call cannot be run.
            answer.calls.clear();
        } else {
            answer.error = answer.error.or(receipt.as_ref().and_then(|r| r.error.clone()));
            if answer.error.is_none() && answer.calls.is_empty() && answer.text.trim().is_empty() {
                answer.error = Some(match answer.finish.as_str() {
                    "content_filter" => "The model declined to answer".into(),
                    "length" => "The model ran out of room before it could answer".into(),
                    _ => "The model sent an empty reply".into(),
                });
            }
        }
        if let (Some(id), Some(cost)) = (self.chat, receipt.as_ref().and_then(|r| r.cost_nanos)) {
            sqlx::query("update chats set cost_nanos = coalesce(cost_nanos, 0) + $2 where id = $1")
                .bind(id)
                .bind(cost)
                .execute(&self.state.db)
                .await?;
        }
        Ok((answer, stopped, receipt))
    }

    fn system(&self, visit: &Visit, offers: &[Offer]) -> String {
        let mut out = "You are a helpful assistant. Your replies are shown as Markdown.".to_owned();
        if !self.today.is_empty() {
            out += &format!(" Today is {}.", self.today);
        }
        if let Some(text) = visit.instructions().filter(|_| !offers.is_empty()) {
            out += &format!("\n\n{text}");
        }
        out
    }
}

/// Asks for a summary that the conversation can go on from.
const SUMMARIZE: &str = "Write a summary of our conversation so far. It takes the place of these messages, so whoever \
goes on from here knows only what you write now. Include what I want, with my exact wishes and corrections. Include \
facts, names, numbers, links, code and parts of files that are still needed, word for word where that matters. Include \
what was decided, done and found out, also with tools, and what is not finished yet. Leave out small talk and anything \
that was replaced since. Use the language of the conversation. Do not go on with the conversation, do not use tools, \
and reply with nothing but the summary.";

const NOT_ALLOWED: &str = "The user did not allow this call";

/// Resolves when nobody is left to write for. Saved chats are finished regardless.
async fn gone(chat: Option<Uuid>, out: mpsc::UnboundedSender<Value>) {
    if chat.is_some() {
        std::future::pending::<()>().await;
    }
    out.closed().await;
}

fn tool_result(call: &Value, said: &str, failed: bool) -> Value {
    json!({ "role": "tool", "id": call["id"], "content": said, "failed": failed })
}

/// A tool's result as text, which is all that every model can read.
fn readable(result: &Value) -> String {
    let items = result["content"].as_array().map_or(&[][..], Vec::as_slice);
    let mut parts: Vec<String> = Vec::new();
    for i in items {
        let text = i["text"].as_str().or(i["resource"]["text"].as_str());
        parts.push(match (text, i["type"].as_str()) {
            (Some(t), _) => t.into(),
            (None, Some("resource_link")) => {
                format!("{}: {}", i["name"].as_str().unwrap_or("Link"), i["uri"].as_str().unwrap_or_default())
            }
            (None, kind) => format!("[{} that cannot be shown here]", kind.unwrap_or("content")),
        });
    }
    let mut text = parts.join("\n\n");
    if text.is_empty() {
        let data = &result["structuredContent"];
        text = if data.is_null() { "(no output)".into() } else { data.to_string() };
    }
    if let Some((end, _)) = text.char_indices().nth(MAX_RESULT) {
        text.truncate(end);
        text += "\n\n(Cut off here, as it was too long)";
    }
    text
}

/// The tools of the servers that are switched on. MCP allows names that providers refuse.
fn offers(visit: &Visit) -> Vec<Offer> {
    let mut out: Vec<Offer> = Vec::new();
    for t in visit.tool_list() {
        let name = t["name"].as_str().unwrap_or_default();
        let fit = fit_name(name, |n| out.iter().any(|o| o.definition["function"]["name"] == n));
        let short = name.split_once(SEPARATOR).map_or(name, |(_, tool)| tool);
        let title = t["title"].as_str().or(t["annotations"]["title"].as_str()).unwrap_or(short);
        let mut function = json!({ "name": fit, "parameters": t["inputSchema"] });
        if let Some(d) = t["description"].as_str().filter(|d| !d.is_empty()) {
            function["description"] = d.into();
        }
        out.push(Offer {
            name: name.into(),
            title: title.into(),
            read_only: t["annotations"]["readOnlyHint"] == true,
            definition: json!({ "type": "function", "function": function }),
        });
    }
    out
}

fn fit_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let fit = |c: char| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') { c } else { '_' };
    let base: String = name.chars().map(fit).take(MAX_NAME).collect();
    let mut out = base.clone();
    let mut n = 2;
    while taken(&out) {
        let end = format!("_{n}");
        out = format!("{}{end}", &base[..base.len().min(MAX_NAME - end.len())]);
        n += 1;
    }
    out
}

/// Whether everything that may answer is a Claude model, which only caches what it is told to.
fn caches(snap: &Snapshot, key: &VirtualKey, model: &str) -> bool {
    let claude = |kind: Kind, model: &str| match kind {
        Kind::OpenRouter => model.starts_with("anthropic/"),
        _ => kind.is_claude(model),
    };
    snap.resolve(key.org_id, &key.access, model)
        .is_ok_and(|r| r.tiers.iter().flatten().all(|t| claude(t.provider.kind, &t.model)))
}

/// Roughly how many tokens messages take. Only for what no provider has counted yet.
fn weigh(messages: &[Value]) -> usize {
    let file = |f: &Value| match (f["kind"].as_str(), f["data"].as_str().map_or(0, str::len)) {
        (Some("image"), _) => 1500,
        (Some("pdf"), size) => size / 40,
        (_, size) => size / 4,
    };
    let each = |m: &Value| {
        let calls = m["tool_calls"].as_array().into_iter().flatten();
        let calls: usize = calls.map(|c| c["arguments"].as_str().map_or(0, str::len)).sum();
        let files: usize = m["files"].as_array().into_iter().flatten().map(file).sum();
        (m["content"].as_str().map_or(0, str::len) + calls) / 4 + files
    };
    messages.iter().filter(|m| m["role"] != "summary").map(each).sum()
}

/// The last summary, and the messages it does not cover.
fn since_summary(messages: &[Value]) -> (Option<&Value>, &[Value]) {
    match messages.iter().rposition(|m| m["role"] == "summary") {
        Some(at) => (Some(&messages[at]), &messages[start_of(&messages[at], at)..]),
        None => (None, messages),
    }
}

fn start_of(summary: &Value, at: usize) -> usize {
    summary["upto"].as_u64().map_or(at, |n| (n as usize).min(at))
}

/// How much of a chat to summarize, if that is due and worth it. The rest is kept word for word.
fn cut(messages: &[Value], context: Option<usize>, by_hand: bool) -> Option<usize> {
    let last = messages.iter().rposition(|m| m["role"] == "summary");
    let from = last.map_or(0, |at| start_of(&messages[at], at));
    if !by_hand {
        let new = last.map_or(0, |at| at + 1);
        let counted = messages.iter().rposition(|m| m["input_tokens"].as_u64().is_some()).filter(|at| *at >= new);
        let count = |v: &Value| v.as_u64().unwrap_or(0) as usize;
        let used = match (counted, last) {
            (Some(at), _) => {
                let m = &messages[at];
                count(&m["input_tokens"]) + count(&m["output_tokens"]) + weigh(&messages[at + 1..])
            }
            (None, Some(at)) => count(&messages[at]["size"]) + weigh(&messages[new..]),
            (None, None) => weigh(messages),
        };
        if used < context? * 4 / 5 {
            return None;
        }
    }
    let total = weigh(&messages[from..]);
    let budget = context.map_or(total / 4, |c| (c / 5).min(total / 4));
    let mut at = messages.len();
    for (i, _) in messages.iter().enumerate().skip(from).rev().filter(|(_, m)| m["role"] == "user") {
        let kept = weigh(&messages[i..]);
        // A question is never summarized before it has been answered, or while there is room for its answer.
        let open = !messages[i..].iter().any(|m| m["role"] == "assistant");
        let current = at == messages.len() && !by_hand && context.is_some_and(|c| kept <= c / 2);
        if kept > budget && !open && !current {
            break;
        }
        at = i;
    }
    let old = &messages[from..at];
    let worth = by_hand || context.is_some_and(|c| weigh(old) >= c / 10);
    (worth && old.iter().any(|m| m["role"] != "summary")).then_some(at)
}

/// A chat as plain text, with its longest parts cut until it has about this many tokens.
fn transcript(messages: &[Value], tokens: usize) -> String {
    let (summary, rest) = since_summary(messages);
    let write = |most: usize| {
        let short = |text: &str| match text.char_indices().nth(most) {
            Some((end, _)) => format!("{} (cut off)", &text[..end]),
            None => text.to_owned(),
        };
        let mut out = Vec::new();
        if let Some(s) = summary {
            out.push(format!("Summary of what came before:\n{}", s["content"].as_str().unwrap_or_default()));
        }
        for m in rest {
            let said = short(m["content"].as_str().unwrap_or_default());
            let who = match m["role"].as_str() {
                Some("user") => "User",
                Some("assistant") => "Assistant",
                Some("tool") => "Result of a tool",
                _ => continue,
            };
            for f in m["files"].as_array().into_iter().flatten() {
                let name = f["name"].as_str().unwrap_or_default();
                let text = f["data"].as_str().filter(|_| f["kind"] == "text").map(short).unwrap_or_default();
                out.push(format!("User attached {name}\n{text}"));
            }
            if !said.is_empty() {
                out.push(format!("{who}:\n{said}"));
            }
            for c in m["tool_calls"].as_array().into_iter().flatten() {
                let (name, with) = (c["name"].as_str(), c["arguments"].as_str());
                out.push(format!(
                    "Assistant used {} with {}",
                    name.unwrap_or_default(),
                    short(with.unwrap_or_default())
                ));
            }
        }
        out.join("\n\n")
    };
    let fits = |t: &String| t.len() / 4 <= tokens;
    [MAX_RESULT, 20_000, 5_000, 1_000].into_iter().map(write).find(fits).unwrap_or_else(|| write(200))
}

/// The chat as a provider wants it, from how we store it.
fn for_model(messages: &[Value], model: &str, system: String, cache: bool) -> Vec<Value> {
    let part = |text: &str| match cache {
        true => json!([{ "type": "text", "text": text, "cache_control": { "type": "ephemeral" } }]),
        false => text.into(),
    };
    let mut out = vec![json!({ "role": "system", "content": part(&system) })];
    let all = messages;
    let (summary, messages) = since_summary(all);
    if let Some(s) = summary {
        let mut text =
            format!("Summary of our conversation until now:\n\n{}", s["content"].as_str().unwrap_or_default());
        // In the middle of a reply, the question itself was summarized too.
        if !messages.iter().any(|m| m["role"] == "user") {
            let asked = all.iter().rfind(|m| m["role"] == "user").and_then(|m| m["content"].as_str());
            let asked: String = asked.unwrap_or_default().chars().take(4000).collect();
            text += &format!("\n\nGo on from there with what I asked last:\n\n{asked}");
        }
        out.push(json!({ "role": "user", "content": [{ "type": "text", "text": text }] }));
    }
    let last_user = messages.iter().rposition(|m| m["role"] == "user");
    for (i, m) in messages.iter().enumerate() {
        let said = m["content"].as_str().unwrap_or_default();
        match m["role"].as_str() {
            Some("user") => {
                let mut parts: Vec<Value> = m["files"].as_array().into_iter().flatten().map(file_part).collect();
                if !said.is_empty() {
                    parts.push(json!({ "type": "text", "text": said }));
                }
                // A failed reply leaves two in a row, which some models refuse.
                if let Some(Value::Array(before)) =
                    out.last_mut().filter(|o| o["role"] == "user").map(|o| &mut o["content"])
                {
                    before.append(&mut parts);
                } else {
                    out.push(json!({ "role": "user", "content": parts }));
                }
            }
            Some("assistant") => {
                let calls = m["tool_calls"].as_array().map_or(&[][..], Vec::as_slice);
                if said.is_empty() && calls.is_empty() {
                    continue;
                }
                let mut a =
                    json!({ "role": "assistant", "content": if said.is_empty() { Value::Null } else { said.into() } });
                if !calls.is_empty() {
                    let call = |c: &Value| {
                        let text = c["arguments"].as_str().unwrap_or_default();
                        let valid = serde_json::from_str::<Map<String, Value>>(text).is_ok();
                        let function = json!({ "name": c["name"], "arguments": if valid { text } else { "{}" } });
                        let mut out = json!({ "id": c["id"], "type": "function", "function": function });
                        // Gemini needs its signature back, and others may refuse it.
                        if let Some(x) = c.get("extra_content").filter(|_| m["model"] == model) {
                            out["extra_content"] = x.clone();
                        }
                        out
                    };
                    a["tool_calls"] = calls.iter().map(call).collect();
                    // Reasoning models want theirs back while they work with tools, and only then.
                    if m["model"] == model && last_user.is_none_or(|u| i > u) {
                        if m["reasoning_details"].is_array() {
                            a["reasoning_details"] = m["reasoning_details"].clone();
                        } else if m["thinking_key"] == "reasoning_content" {
                            a["reasoning_content"] = m["thinking"].clone();
                        }
                    }
                }
                out.push(a);
                // Every call needs a result, even if it never ran.
                let answered = |id: &Value| messages[i + 1..].iter().any(|t| t["role"] == "tool" && t["id"] == *id);
                for c in calls.iter().filter(|c| !answered(&c["id"])) {
                    out.push(json!({ "role": "tool", "tool_call_id": c["id"], "content": "This call did not run" }));
                }
            }
            Some("tool") => {
                let text = if m["failed"] == true { format!("Error: {said}") } else { said.into() };
                out.push(json!({ "role": "tool", "tool_call_id": m["id"], "content": text }));
            }
            _ => {}
        }
    }
    let mut newest = cache;
    for m in out.iter_mut().rev().filter(|m| m["role"] == "user") {
        let Value::Array(parts) = &mut m["content"] else { continue };
        let newest = std::mem::take(&mut newest);
        if parts.iter().all(|p| p["type"] == "text") {
            // Servers with simpler chat templates only take a plain string.
            let text = parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n\n");
            m["content"] = if newest { part(&text) } else { text.into() };
        } else if newest && let Some(p) = parts.iter_mut().rfind(|p| p["type"] == "text") {
            p["cache_control"] = json!({ "type": "ephemeral" });
        }
    }
    out
}

fn file_part(f: &Value) -> Value {
    let (name, data) = (f["name"].as_str().unwrap_or_default(), &f["data"]);
    match f["kind"].as_str() {
        Some("image") => json!({ "type": "image_url", "image_url": { "url": data } }),
        Some("pdf") => json!({ "type": "file", "file": { "filename": name, "file_data": data } }),
        _ => {
            let name = name.replace(['"', '<', '>'], "'");
            json!({ "type": "text", "text": format!("<file name=\"{name}\">\n{}\n</file>", data.as_str().unwrap_or_default()) })
        }
    }
}

/// A model's reply, as it comes in.
#[derive(Default)]
struct Answer {
    text: String,
    thinking: String,
    /// The field its thinking came in.
    thinking_key: &'static str,
    details: Vec<Value>,
    calls: Vec<Value>,
    finish: String,
    error: Option<String>,
}

impl Answer {
    fn event(&mut self, event: &[u8], out: &mpsc::UnboundedSender<Value>) {
        if let Some(e) = sse::json(event) {
            self.read(&e, &e["choices"][0]["delta"], out);
        }
    }

    /// `said` is a part of the reply, or all of it.
    fn read(&mut self, e: &Value, said: &Value, out: &mpsc::UnboundedSender<Value>) {
        if let Some(e) = e.get("error").filter(|e| !e.is_null()) {
            let text = e["message"].as_str().or(e.as_str()).unwrap_or("The provider reported an error");
            self.error = Some(text.into());
        }
        if let Some(f) = e["choices"][0]["finish_reason"].as_str() {
            self.finish = f.into();
        }
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        for key in ["reasoning_content", "reasoning"] {
            if let Some(t) = text(&said[key]) {
                self.thinking += &t;
                self.thinking_key = key;
                let _ = out.send(json!({ "type": "thinking", "text": t }));
                // Some send the same in both.
                break;
            }
        }
        if let Some(t) = text(&said["content"]).or(text(&said["refusal"])) {
            self.text += &t;
            let _ = out.send(json!({ "type": "text", "text": t }));
        }
        for d in said["reasoning_details"].as_array().into_iter().flatten() {
            self.detail(d);
        }
        for (i, c) in said["tool_calls"].as_array().into_iter().flatten().enumerate() {
            // Not every server numbers them. A new id then means a new call.
            let at = c["index"].as_u64().map(|n| n as usize).unwrap_or(match text(&c["id"]) {
                Some(id) => self.calls.iter().position(|k| k["id"] == id).unwrap_or(self.calls.len()),
                None => self.calls.len().saturating_sub(1).max(i),
            });
            let at = at.min(self.calls.len());
            if at == self.calls.len() {
                self.calls.push(json!({ "id": "", "name": "", "arguments": "" }));
                let _ = out.send(json!({ "type": "calling" }));
            }
            let call = &mut self.calls[at];
            if let Some(id) = text(&c["id"]) {
                call["id"] = id.into();
            }
            for key in ["name", "arguments"] {
                if let Some(more) = text(&c["function"][key]) {
                    call[key] = format!("{}{more}", call[key].as_str().unwrap_or_default()).into();
                }
            }
            if let Some(x) = c.get("extra_content").filter(|x| !x.is_null()) {
                call["extra_content"] = x.clone();
            }
        }
    }

    /// OpenRouter sends these in pieces, which have to be put together again.
    fn detail(&mut self, d: &Value) {
        let same = |o: &Value| o["type"] == d["type"] && o["index"] == d["index"] && !d["index"].is_null();
        let Some(o) = self.details.last_mut().filter(|o| same(o)) else {
            self.details.push(d.clone());
            return;
        };
        for (k, v) in d.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) {
            match (k.as_str(), o[k].as_str(), v.as_str()) {
                ("text" | "summary" | "data", Some(before), Some(more)) => o[k] = format!("{before}{more}").into(),
                _ => o[k] = v.clone(),
            }
        }
    }

    fn message(&self, model: &str, offers: &[Offer], started: Instant) -> Value {
        let mut m = json!({
            "role": "assistant", "content": self.text, "model": model, "ms": started.elapsed().as_millis() as u64,
        });
        if !self.thinking.is_empty() {
            m["thinking"] = self.thinking.as_str().into();
            m["thinking_key"] = self.thinking_key.into();
        }
        if !self.details.is_empty() {
            m["reasoning_details"] = self.details.clone().into();
        }
        if let Some(e) = &self.error {
            m["error"] = e.as_str().into();
            return m;
        }
        if !self.calls.is_empty() {
            let mut calls = self.calls.clone();
            for c in &mut calls {
                if c["id"] == "" {
                    c["id"] = format!("call_{}", Uuid::now_v7().simple()).into();
                }
                let offer = offers.iter().find(|o| o.definition["function"]["name"] == c["name"]);
                if let Some(o) = offer {
                    c["title"] = o.title.as_str().into();
                    c["server"] = o.name.split_once(SEPARATOR).map(|(server, _)| server).into();
                }
            }
            m["tool_calls"] = calls.into();
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(events: &[Value]) -> (Answer, Vec<Value>) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut a = Answer::default();
        events.iter().for_each(|e| a.event(format!("data: {e}\n\n").as_bytes(), &tx));
        drop(tx);
        (a, std::iter::from_fn(|| rx.try_recv().ok()).collect())
    }

    fn delta(d: Value) -> Value {
        json!({ "choices": [{ "delta": d }] })
    }

    #[test]
    fn replies_are_put_together() {
        let call = |c: Value| delta(json!({ "tool_calls": [c] }));
        let (a, said) = answer(&[
            delta(
                json!({ "reasoning": "Hm", "reasoning_details": [{ "type": "reasoning.text", "index": 0, "text": "Hm" }] }),
            ),
            delta(
                json!({ "reasoning_details": [{ "type": "reasoning.text", "index": 0, "signature": "s", "text": "m" }] }),
            ),
            delta(json!({ "content": "Let me look." })),
            call(
                json!({ "index": 0, "id": "a", "function": { "name": "x", "arguments": "{\"q\"" }, "extra_content": { "sig": 1 } }),
            ),
            call(json!({ "index": 0, "function": { "arguments": ":1}" } })),
            // Without numbers.
            call(json!({ "id": "b", "function": { "name": "y", "arguments": "{}" } })),
            json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }),
        ]);
        assert_eq!((a.text.as_str(), a.thinking.as_str(), a.finish.as_str()), ("Let me look.", "Hm", "tool_calls"));
        assert_eq!(a.details, [json!({ "type": "reasoning.text", "index": 0, "text": "Hmm", "signature": "s" })]);
        assert_eq!(
            a.calls[0],
            json!({ "id": "a", "name": "x", "arguments": "{\"q\":1}", "extra_content": { "sig": 1 } })
        );
        assert_eq!((a.calls.len(), &a.calls[1]["name"]), (2, &json!("y")));
        assert_eq!(said.iter().filter(|e| e["type"] == "calling").count(), 2);
    }

    #[test]
    fn stored_chats_become_requests() {
        let call =
            json!([{ "id": "1", "name": "t", "arguments": "{bad" }, { "id": "2", "name": "t", "arguments": "{}" }]);
        let chat = [
            json!({ "role": "user", "content": "Hi" }),
            json!({ "role": "assistant", "content": "", "error": "It broke" }),
            json!({ "role": "user", "content": "Again" }),
            json!({ "role": "assistant", "content": "", "tool_calls": call, "model": "m", "thinking": "T", "thinking_key": "reasoning_content" }),
            json!({ "role": "tool", "id": "1", "content": "no", "failed": true }),
        ];
        let out = for_model(&chat, "m", "S".into(), false);
        let roles: Vec<_> = out.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "tool", "tool"]);
        assert_eq!(out[1]["content"], "Hi\n\nAgain");
        assert_eq!(out[2]["tool_calls"][0]["function"]["arguments"], "{}");
        assert_eq!(out[2]["reasoning_content"], "T");
        assert_eq!((&out[3]["tool_call_id"], &out[4]["content"]), (&json!("2"), &json!("Error: no")));
        // Another model does not get to see it, and Claude is told what to remember.
        let other = for_model(&chat, "n", "S".into(), true);
        assert!(other[2].get("reasoning_content").is_none());
        assert_eq!(other[1]["content"][0]["cache_control"]["type"], "ephemeral");
    }

    #[test]
    fn files_go_with_the_message() {
        let file = |kind: &str, name: &str, data: &str| json!({ "kind": kind, "name": name, "data": data });
        let chat = [
            json!({ "role": "user", "content": "Sum up", "files": [file("text", "a\"b.md", "# Hi")] }),
            json!({ "role": "assistant", "content": "Ok" }),
            json!({ "role": "user", "content": "", "files": [file("image", "x.png", "data:image/png;base64,AA==")] }),
            json!({ "role": "user", "content": "And?", "files": [file("pdf", "d.pdf", "data:application/pdf;base64,AA==")] }),
        ];
        let out = for_model(&chat, "m", "S".into(), true);
        assert_eq!(out[1]["content"], "<file name=\"a'b.md\">\n# Hi\n</file>\n\nSum up");
        let kinds: Vec<_> = out[3]["content"].as_array().unwrap().iter().map(|p| p["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["image_url", "file", "text"]);
        assert_eq!(out[3]["content"][2]["cache_control"]["type"], "ephemeral");

        let check = |kind: &str, data: &str| {
            check_files(vec![serde_json::from_value(file(kind, "f", data)).unwrap()]).map(|f| f[0].data.clone())
        };
        assert_eq!(check("text", "a\0b").unwrap(), "ab");
        assert!(check("image", "data:image/png;base64,AA==").is_ok());
        for bad in ["https://example.com/x.png", "data:image/svg+xml;base64,AA==", "data:image/png;base64,\"", ""] {
            assert!(check("image", bad).is_err(), "{bad}");
        }
    }

    fn turn(role: &str, tokens: usize) -> Value {
        json!({ "role": role, "content": "x".repeat(tokens * 4) })
    }

    #[test]
    fn old_messages_are_cut_when_it_is_worth_it() {
        let (u, a) = (|n| turn("user", n), |n| turn("assistant", n));
        let chat = [u(300), a(300), u(50), a(50), u(150)];
        assert_eq!(cut(&chat, Some(2000), false), None, "not full yet");
        assert_eq!(cut(&chat, None, false), None, "nobody knows");
        assert_eq!(cut(&chat, Some(1000), false), Some(4), "the question stays");
        assert_eq!(cut(&chat[..4], None, true), Some(2), "a small turn stays");
        assert_eq!(cut(&[u(10), a(10)], Some(1000), true), Some(2), "all of it if asked");
        assert_eq!(cut(&[u(950)], Some(1000), false), None, "nothing else to leave out");
        // What a provider counted beats a guess.
        let mut counted = chat.clone();
        counted[3]["input_tokens"] = 100.into();
        assert_eq!(cut(&counted, Some(1000), false), None);
        // A long reply with tools has to go before it is finished.
        assert_eq!(cut(&[u(10), a(10), turn("tool", 900)], Some(1000), false), Some(3));
        // And what was summarized is not counted again.
        let summary = json!({ "role": "summary", "content": "S", "upto": 4, "size": 200 });
        let mut after = chat.to_vec();
        after.push(summary);
        assert_eq!(cut(&after, Some(1000), false), None);
        after.extend([a(300), u(400)]);
        assert_eq!(cut(&after, Some(1000), false), Some(7));
    }

    #[test]
    fn a_summary_takes_the_place_of_what_it_covers() {
        let summary = json!({ "role": "summary", "content": "S", "upto": 2, "size": 1 });
        let user = |t: &str| json!({ "role": "user", "content": t });
        let mut chat = vec![user("Old"), turn("assistant", 1), user("New"), summary];
        let out = for_model(&chat, "m", "".into(), false);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1]["content"], "Summary of our conversation until now:\n\nS\n\nNew");
        // In the middle of a reply, the question is repeated.
        chat[3]["upto"] = 3.into();
        let out = for_model(&chat, "m", "".into(), false);
        assert!(out[1]["content"].as_str().unwrap().ends_with("asked last:\n\nNew"));
        let text = transcript(&[user("Hi"), json!({ "role": "tool", "content": "x".repeat(9000) })], 400);
        assert!(text.starts_with("User:\nHi\n\nResult of a tool:\nx") && text.len() < 1700, "{}", text.len());
    }

    #[test]
    fn tool_names_fit_every_provider() {
        assert_eq!(fit_name("a__b.c/d", |_| false), "a__b_c_d");
        let long = "x".repeat(80);
        let second = fit_name(&long, |n| n == "x".repeat(64));
        assert_eq!((second.len(), second.ends_with("_2")), (64, true));
    }

    #[test]
    fn titles_and_results_are_kept_short() {
        assert_eq!(title_from(" Plan\n a  trip "), "Plan a trip");
        assert_eq!(title_from(&"é".repeat(100)).chars().count(), 81);
        assert_eq!(
            readable(&json!({ "content": [{ "type": "text", "text": "a" }, { "type": "image" }] })),
            "a\n\n[image that cannot be shown here]"
        );
        assert_eq!(readable(&json!({ "content": [], "structuredContent": { "n": 1 } })), r#"{"n":1}"#);
        assert!(
            readable(&json!({ "content": [{ "type": "text", "text": "é".repeat(MAX_RESULT + 1) }] }))
                .ends_with("too long)")
        );
    }
}
