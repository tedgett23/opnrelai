//! Keeps the list of tools each server has. Listing tools is then a matter of memory, and works
//! while a server is slow or away.
use super::{
    Auth, Client, MODERN, Mcp, Object, Tool,
    upstream::{Caller, Fail, hang_up, request},
};
use crate::state::AppState;
use http::{HeaderMap, StatusCode};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use uuid::Uuid;

/// How often a server is asked what it has.
const EVERY: &str = "10 minutes";
const MAX_TOOLS: usize = 5000;
const MAX_PAGES: usize = 100;

/// Checks on servers in turn. Each is claimed in Postgres, so only one node does it.
pub async fn run(state: AppState) {
    loop {
        tokio::time::sleep(Duration::from_secs(30)).await;
        let due: Result<Vec<Uuid>, _> = sqlx::query_scalar(
            "update mcp_status set checked_at = now() where server_id in (
                select t.server_id from mcp_status t join mcp_servers s on s.id = t.server_id
                where s.enabled and t.checked_at < now() - $1::interval order by t.checked_at limit 10
                for update of t skip locked) returning server_id",
        )
        .bind(EVERY)
        .fetch_all(&state.db)
        .await;
        for id in due.unwrap_or_default() {
            let _ = sync(&state, id, None).await;
        }
    }
}

/// For when a server says its tools have changed. Asks at most every few seconds.
pub fn sync_soon(state: &AppState, server: Uuid) {
    let state = state.clone();
    tokio::spawn(async move {
        let claimed = sqlx::query(
            "update mcp_status set checked_at = now() where server_id = $1 and checked_at < now() - interval '5 seconds'",
        )
        .bind(server)
        .execute(&state.db)
        .await;
        if claimed.is_ok_and(|r| r.rows_affected() > 0) {
            let _ = sync(&state, server, None).await;
        }
    });
}

/// Asks a server what it has and saves that. `caller` lends its credentials, for servers that only
/// accept those.
pub async fn sync(state: &AppState, id: Uuid, caller: Option<&Caller>) -> Result<(), Fail> {
    let result = sync_now(state, id, caller).await;
    let error = result.as_ref().err().map(|f| f.message.as_str());
    let saved = sqlx::query("update mcp_status set checked_at = now(), error = $2 where server_id = $1")
        .bind(id)
        .bind(error)
        .execute(&state.db)
        .await;
    if let Err(e) = saved {
        tracing::warn!("could not save the state of an MCP server: {e}");
    }
    result
}

async fn sync_now(state: &AppState, id: Uuid, caller: Option<&Caller>) -> Result<(), Fail> {
    let gone = || Fail::new(StatusCode::NOT_FOUND, "This server is switched off");
    let server = state.snapshot.load().mcp_server(id).cloned().ok_or_else(gone)?;
    // Someone's account is needed to look. The latest is the most likely to work.
    let user: Option<Uuid> = match (&server.auth, caller.and_then(|c| c.user)) {
        (Auth::Personal, None) => sqlx::query_scalar(
            "select user_id from mcp_tokens where server_id = $1 and not broken order by updated_at desc limit 1",
        )
        .bind(id)
        .fetch_optional(&state.db)
        .await
        .map_err(unsaved)?
        .ok_or_else(|| Fail::new(StatusCode::UNAUTHORIZED, "The tools appear once someone connects their account"))?,
        (_, user) => user,
    };
    let caller = Caller {
        scope: format!("sync:{}", Uuid::now_v7().simple()),
        user,
        headers: caller.map_or_else(|| Arc::new(HeaderMap::new()), |c| c.headers.clone()),
        client: Client::itself(None),
        brief: true,
    };
    state.mcp.forget_version(id);
    let found = look(state, &server, &caller).await;
    hang_up(state, std::slice::from_ref(&server), &caller).await;
    let Found { version, hello, tools } = found?;

    let mut tx = state.db.begin().await.map_err(unsaved)?;
    let old: Vec<(String, String)> =
        sqlx::query_as("select name, definition::text from mcp_tools where server_id = $1 order by name")
            .bind(id)
            .fetch_all(&mut *tx)
            .await
            .map_err(unsaved)?;
    // Any write makes every node reload, so only write what is new.
    if !old.into_iter().eq(tools.iter().map(|(n, d)| (n.clone(), d.clone()))) {
        let (names, definitions): (Vec<String>, Vec<String>) = tools.into_iter().unzip();
        sqlx::query("delete from mcp_tools where server_id = $1").bind(id).execute(&mut *tx).await.map_err(unsaved)?;
        sqlx::query(
            "insert into mcp_tools (server_id, name, definition)
             select s.id, t.name, t.definition::json from mcp_servers s, unnest($2::text[], $3::text[]) as t (name, definition)
             where s.id = $1 on conflict do nothing",
        )
        .bind(id)
        .bind(names)
        .bind(definitions)
        .execute(&mut *tx)
        .await
        .map_err(unsaved)?;
    }
    let capabilities = if hello["capabilities"].is_object() { hello["capabilities"].clone() } else { json!({}) };
    let instructions = hello["instructions"].as_str().map(|i| i.chars().take(20_000).collect::<String>());
    if server.version.as_ref() != Some(&version)
        || server.capabilities != capabilities
        || server.instructions != instructions
    {
        sqlx::query("update mcp_servers set version = $2, capabilities = $3, instructions = $4 where id = $1")
            .bind(id)
            .bind(version)
            .bind(capabilities)
            .bind(instructions)
            .execute(&mut *tx)
            .await
            .map_err(unsaved)?;
    }
    tx.commit().await.map_err(unsaved)?;
    if let Err(e) = state.refresh().await {
        tracing::warn!("could not reload configuration yet: {e:#}");
    }
    Ok(())
}

fn unsaved(e: sqlx::Error) -> Fail {
    tracing::warn!("could not save the tools of an MCP server: {e}");
    Fail::new(StatusCode::SERVICE_UNAVAILABLE, "The tools could not be saved")
}

struct Found {
    version: String,
    hello: Value,
    /// Definitions by name.
    tools: BTreeMap<String, String>,
}

async fn look(state: &AppState, server: &Arc<super::Server>, caller: &Caller) -> Result<Found, Fail> {
    let refused = |e: Value| {
        let why = e["message"].as_str().unwrap_or("unknown error").chars().take(300).collect::<String>();
        Fail::new(StatusCode::BAD_GATEWAY, format!("{} would not say what it has: {why}", server.name))
    };
    // As if never seen before, in case it was upgraded.
    let fresh = Arc::new(super::Server {
        id: server.id,
        used_by: server.used_by.clone(),
        name: server.name.clone(),
        url: server.url.clone(),
        auth: match &server.auth {
            Auth::None => Auth::None,
            Auth::Headers(h) => Auth::Headers(h.clone()),
            Auth::Shared => Auth::Shared,
            Auth::Personal => Auth::Personal,
        },
        forward_headers: server.forward_headers.clone(),
        version: None,
        capabilities: Value::Null,
        instructions: None,
        code_mode: server.code_mode,
        tools: vec![],
    });
    let patience = Duration::from_secs(30);
    let slow = |_| Fail::new(StatusCode::GATEWAY_TIMEOUT, format!("{} took too long to respond", server.name));
    let empty = Object::new();
    let hello = tokio::time::timeout(patience, request(state, &fresh, caller, "server/discover", &empty, None))
        .await
        .map_err(slow)??
        .map_err(refused)?;
    let version = hello["protocolVersion"].as_str().unwrap_or(MODERN).to_owned();
    let mut tools = BTreeMap::new();
    let mut params = Object::new();
    if hello["capabilities"].get("tools").is_some() {
        for _ in 0..MAX_PAGES {
            let page = tokio::time::timeout(patience, request(state, &fresh, caller, "tools/list", &params, None))
                .await
                .map_err(slow)??
                .map_err(refused)?;
            for t in page["tools"].as_array().into_iter().flatten() {
                match Tool::read(t.clone()) {
                    Ok(tool) if tools.len() < MAX_TOOLS => {
                        // Postgres cannot hold NUL, escaped or not.
                        let text = t.to_string();
                        if !text.contains("\\u0000") {
                            tools.insert(tool.name, text);
                        }
                    }
                    Ok(_) => {}
                    Err(why) => {
                        let name = t["name"].as_str().unwrap_or("?");
                        tracing::warn!(server = server.name, tool = name, "leaving out a tool: {why}");
                    }
                }
            }
            match page["nextCursor"].as_str() {
                Some(next) => params.insert("cursor".into(), next.into()),
                None => break,
            };
        }
    }
    Ok(Found { version, hello, tools })
}

impl Mcp {
    fn forget_version(&self, server: Uuid) {
        self.versions.lock().unwrap().remove(&server);
    }
}
