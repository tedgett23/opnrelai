//! Writes request logs in the background, so requests never wait for them.
use crate::{
    limits::{Limit, Limits, Spent},
    pricing::{Price, Usage, dollars_to_nanos},
    record::{self, Capture},
    snapshot::Api,
};
use bytes::Bytes;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgPool, QueryBuilder, types::Json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::sleep,
};
use uuid::Uuid;

/// Limits on what may wait while Postgres is slow or away. Past them, new logs are dropped.
const MAX_WAITING: usize = 20_000;
const MAX_WAITING_BYTES: usize = 256 * 1024 * 1024;
const BATCH: usize = 200;

#[derive(Clone, Debug, Serialize)]
pub struct AttemptLog {
    pub provider: String,
    pub model: String,
    /// Null when the provider never answered.
    pub status: Option<u16>,
    pub error: Option<String>,
    pub ms: u64,
}

pub struct Entry {
    pub id: Uuid,
    /// The script this was a part of.
    pub parent_id: Option<Uuid>,
    pub org_id: Uuid,
    pub team_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    pub key_id: Uuid,
    pub key_name: Arc<str>,
    pub api: Api,
    pub requested_model: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub status: u16,
    pub error: Option<String>,
    pub streamed: bool,
    pub latency: Duration,
    pub ttft: Option<Duration>,
    pub attempts: Vec<AttemptLog>,
    pub price: Option<Price>,
    /// The price beats the cost the provider reports.
    pub price_first: bool,
    /// The provider's response and the format it is in, which may differ from the client's.
    pub response: Option<(Api, Capture)>,
    pub log_content: bool,
    pub request: Option<Bytes>,
    pub headers: Option<String>,
    pub request_bytes: usize,
    /// What the request counts towards once it is over.
    pub limits: Arc<[Arc<Limit>]>,
    /// Who else wants to know how it went.
    pub receipt: Option<oneshot::Sender<Receipt>>,
}

/// What a request came to, exactly as it is logged.
pub struct Receipt {
    pub cost_nanos: Option<i64>,
    pub usage: Option<Usage>,
    pub error: Option<String>,
}

impl Entry {
    fn size(&self) -> usize {
        self.request.as_ref().map_or(0, Bytes::len) + self.response.as_ref().map_or(0, |(_, c)| c.size())
    }
}

/// The time inside a UUIDv7, which is also the log's `ts`.
pub fn time_of(id: Uuid) -> Option<DateTime<Utc>> {
    let (secs, nanos) = id.get_timestamp()?.to_unix();
    DateTime::from_timestamp(secs.try_into().ok()?, nanos)
}

enum Item {
    Raw(Box<Entry>),
    Digested(Box<Row>, usize),
}

impl Item {
    fn size(&self) -> usize {
        match self {
            Self::Raw(e) => e.size(),
            Self::Digested(_, size) => *size,
        }
    }
}

pub struct Logs {
    tx: Mutex<Option<mpsc::Sender<Item>>>,
    waiting_bytes: Arc<AtomicUsize>,
    dropped: AtomicU64,
    writer: Mutex<Option<JoinHandle<()>>>,
}

impl Logs {
    pub fn start(db: PgPool) -> Self {
        let (tx, rx) = mpsc::channel(MAX_WAITING);
        let waiting_bytes = Arc::new(AtomicUsize::new(0));
        let writer = tokio::spawn(write_all(db, rx, waiting_bytes.clone()));
        Self { tx: Mutex::new(Some(tx)), waiting_bytes, dropped: AtomicU64::new(0), writer: Mutex::new(Some(writer)) }
    }

    pub fn push(&self, entry: Entry, limits: &Limits) {
        let size = entry.size();
        // Reading the reply is left to the writer, except where the numbers are needed now.
        let item = if entry.limits.is_empty() && entry.receipt.is_none() {
            Item::Raw(Box::new(entry))
        } else {
            let mut row = digest(entry);
            limits.charge(&row.e.limits, row.spent());
            if let Some(tx) = row.e.receipt.take() {
                let _ = tx.send(Receipt { cost_nanos: row.cost, usage: row.usage.clone(), error: row.error.clone() });
            }
            Item::Digested(Box::new(row), size)
        };
        let fits = self.waiting_bytes.fetch_add(size, Relaxed) + size <= MAX_WAITING_BYTES;
        let sent = fits && self.tx.lock().unwrap().as_ref().is_some_and(|tx| tx.try_send(item).is_ok());
        if !sent {
            self.waiting_bytes.fetch_sub(size, Relaxed);
            let n = self.dropped.fetch_add(1, Relaxed) + 1;
            if n.is_power_of_two() {
                tracing::warn!("request logs are arriving faster than Postgres takes them; {n} dropped so far");
            }
        }
    }

    /// Writes out what is waiting, for as long as `limit` allows.
    pub async fn close(&self, limit: Duration) {
        self.tx.lock().unwrap().take();
        let writer = self.writer.lock().unwrap().take();
        if let Some(w) = writer
            && tokio::time::timeout(limit, w).await.is_err()
        {
            tracing::warn!("some request logs could not be saved before shutdown");
        }
    }
}

/// An entry with everything worked out that needs parsing.
struct Row {
    e: Entry,
    ts: DateTime<Utc>,
    usage: Option<Usage>,
    cost: Option<i64>,
    /// How much of a reply there was, whether or not it said what it used.
    reply_bytes: usize,
    error: Option<String>,
    request: Option<String>,
    response: Option<String>,
    preview: Option<String>,
}

impl Row {
    /// A reply that broke off before reporting its usage is estimated, or leaving early would be a
    /// way around every budget.
    fn spent(&self) -> Spent {
        let guess = || {
            let started = self.reply_bytes > 0
                && self.e.status < 400
                && !matches!(self.e.api, Api::CountTokens | Api::Tool | Api::Script);
            // Streams wrap every few characters in an event of a hundred bytes or more.
            let per_token = if self.e.streamed { 100 } else { 4 };
            started.then(|| Usage {
                input: self.e.request_bytes as u64 / 4,
                output: self.reply_bytes as u64 / per_token,
                ..Default::default()
            })
        };
        let Some(u) = self.usage.clone().or_else(guess) else { return Spent::default() };
        let cost = self.cost.or_else(|| Some(self.e.price.as_ref()?.cost(&u))).unwrap_or(0);
        Spent { cost, tokens: u.input.saturating_add(u.output).min(i64::MAX as u64) as i64 }
    }
}

fn digest(mut e: Entry) -> Row {
    let reply_bytes = e.response.as_ref().map_or(0, |(_, c)| c.size());
    let (mut usage, mut response, mut error) = (None, None, e.error.take());
    if let Some((api, capture)) = e.response.take() {
        let raw = capture.bytes();
        let parsed: Option<Value> =
            if e.streamed { record::rebuild(api, &raw) } else { serde_json::from_slice(&raw).ok() };
        usage = parsed.as_ref().filter(|_| !api.is_tool()).and_then(record::usage);
        if error.is_none() {
            // Failures that arrive after a stream has started come with a 200 status.
            error = parsed
                .as_ref()
                .and_then(|p| p.get("error").filter(|e| !e.is_null()))
                .map(|e| e["message"].as_str().unwrap_or("The provider reported an error").into());
        }
        if e.log_content {
            response = Some(match parsed {
                Some(mut p) if !capture.truncated || e.streamed => {
                    shorten_embeddings(&mut p);
                    p.to_string()
                }
                _ => String::from_utf8_lossy(&raw).into_owned(),
            });
        }
    }
    let cost = usage.as_ref().and_then(|u| {
        let (charged, priced) = (u.charged.map(dollars_to_nanos), e.price.as_ref().map(|p| p.cost(u)));
        if e.price_first { priced.or(charged) } else { charged.or(priced) }
    });
    let request = e.request.take().map(|r| String::from_utf8_lossy(&r).into_owned());
    let preview = request.as_deref().and_then(|r| preview(e.api, r));
    // Postgres text cannot hold NUL. Valid JSON never contains one unescaped.
    let clean = |s: Option<String>| s.map(|s| if s.contains('\0') { s.replace('\0', "\u{fffd}") } else { s });
    let ts = time_of(e.id).unwrap_or_else(Utc::now);
    Row {
        ts,
        usage,
        cost,
        reply_bytes,
        error: clean(error),
        request: clean(request),
        response: clean(response),
        preview: clean(preview),
        e,
    }
}

/// A line that tells one request from another: the last thing the user said, or what a tool was given.
fn preview(api: Api, request: &str) -> Option<String> {
    /// The text of a message, whichever way the API writes it.
    fn said(content: &Value) -> String {
        match content {
            Value::String(s) => s.clone(),
            Value::Array(parts) => {
                let texts = parts.iter().filter_map(|p| p.as_str().or_else(|| p["text"].as_str()));
                texts.collect::<Vec<_>>().join(" ")
            }
            _ => String::new(),
        }
    }
    let v: Value = serde_json::from_str(request).ok()?;
    let text = match api {
        Api::Tool => v.as_object().filter(|o| !o.is_empty()).map(|_| request.to_owned())?,
        Api::Script => v["code"].as_str()?.to_owned(),
        _ => {
            let messages = v["messages"].as_array().or_else(|| v["input"].as_array());
            // Tool results are also sent as the user, without any text.
            let last = messages.into_iter().flatten().rev().filter(|m| m["role"] == "user");
            last.map(|m| said(&m["content"]))
                .find(|t| !t.trim().is_empty())
                .unwrap_or_else(|| said(if v["prompt"].is_null() { &v["input"] } else { &v["prompt"] }))
        }
    };
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        if let Some((cut, _)) = line.char_indices().nth(200) {
            line.truncate(cut);
            line.push('…');
            break;
        }
    }
    (!line.is_empty()).then_some(line)
}

/// Vectors are huge and unreadable, so only their length is kept.
fn shorten_embeddings(v: &mut Value) {
    if v["object"] != "list" {
        return;
    }
    for item in v["data"].as_array_mut().into_iter().flatten() {
        if let Some(e) = item.get_mut("embedding") {
            *e = match &e {
                Value::Array(a) => format!("[{} numbers]", a.len()).into(),
                _ => "[encoded vector]".into(),
            };
        }
    }
}

async fn write_all(db: PgPool, mut rx: mpsc::Receiver<Item>, waiting_bytes: Arc<AtomicUsize>) {
    let mut items = Vec::with_capacity(BATCH);
    while rx.recv_many(&mut items, BATCH).await > 0 {
        let size: usize = items.iter().map(Item::size).sum();
        let rows: Vec<Row> = items
            .drain(..)
            .map(|i| match i {
                Item::Raw(e) => digest(*e),
                Item::Digested(row, _) => *row,
            })
            .collect();
        let mut failures = 0;
        while let Err(e) = write(&db, &rows).await {
            // Bad data would fail forever; an outage passes.
            let rejected = matches!(&e, sqlx::Error::Database(d) if !d.code().is_some_and(|c| c.starts_with("57") || c.starts_with("53")));
            failures += 1;
            if rejected && failures >= 3 {
                tracing::error!("dropping {} request logs Postgres will not accept: {e}", rows.len());
                break;
            }
            if failures == 1 {
                tracing::warn!("request logs are waiting for Postgres: {e}");
            }
            sleep(Duration::from_secs(1)).await;
            // After a long outage today's partition may not exist yet.
            let _ = maintain(&db).await;
        }
        waiting_bytes.fetch_sub(size, Relaxed);
        // Lets a batch build up instead of writing every request on its own.
        if !rx.is_closed() && rx.len() < BATCH {
            sleep(Duration::from_millis(250)).await;
        }
    }
}

async fn write(db: &PgPool, rows: &[Row]) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    let mut q = QueryBuilder::new(
        "insert into request_logs (id, parent_id, ts, org_id, team_id, user_id, key_id, key_name, api, requested_model, provider, model, status, error,
         streamed, latency_ms, ttft_ms, input_tokens, cache_read_tokens, cache_write_tokens, output_tokens,
         reasoning_tokens, cost_nanos, attempts, has_content) ",
    );
    let ms = |d: Duration| d.as_millis().min(i32::MAX as u128) as i32;
    q.push_values(rows, |mut b, r| {
        let count = |f: fn(&crate::pricing::Usage) -> u64| r.usage.as_ref().map(|u| f(u).min(i64::MAX as u64) as i64);
        b.push_bind(r.e.id)
            .push_bind(r.e.parent_id)
            .push_bind(r.ts)
            .push_bind(r.e.org_id)
            .push_bind(r.e.team_id)
            .push_bind(r.e.user_id)
            .push_bind(r.e.key_id)
            .push_bind(&*r.e.key_name)
            .push_bind(r.e.api.path())
            .push_bind(&r.e.requested_model)
            .push_bind(&r.e.provider)
            .push_bind(&r.e.model)
            .push_bind(i32::from(r.e.status))
            .push_bind(&r.error)
            .push_bind(r.e.streamed)
            .push_bind(ms(r.e.latency))
            .push_bind(r.e.ttft.map(ms))
            .push_bind(count(|u| u.input))
            .push_bind(count(|u| u.cache_read))
            .push_bind(count(|u| u.cache_write))
            .push_bind(count(|u| u.output))
            .push_bind(count(|u| u.reasoning))
            .push_bind(r.cost)
            .push_bind(Json(&r.e.attempts))
            .push_bind(r.e.log_content);
    });
    // A retry after an unclear failure must not store anything twice.
    q.push(" on conflict do nothing").build().execute(&mut *tx).await?;
    let bodies: Vec<&Row> =
        rows.iter().filter(|r| r.request.is_some() || r.response.is_some() || r.e.headers.is_some()).collect();
    if !bodies.is_empty() {
        let mut q = QueryBuilder::new("insert into request_log_bodies (id, ts, headers, request, response, preview) ");
        q.push_values(bodies, |mut b, r| {
            b.push_bind(r.e.id)
                .push_bind(r.ts)
                .push_bind(&r.e.headers)
                .push_bind(&r.request)
                .push_bind(&r.response)
                .push_bind(&r.preview);
        });
        q.push(" on conflict do nothing").build().execute(&mut *tx).await?;
    }
    tx.commit().await
}

pub async fn maintain(db: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("select maintain_logs()").execute(db).await.map(drop)
}

/// Deletes the old logs of orgs that keep them for less than another does. Whole days that nobody keeps
/// are dropped by `maintain`, which is much faster. What a deleted org left behind stays 30 days.
pub async fn trim(db: &PgPool) -> Result<(), sqlx::Error> {
    // Jumps from org to org in the index, instead of reading every log.
    let orgs: Vec<(Uuid, i32)> = sqlx::query_as(
        "with recursive found as (
            (select org_id from request_logs order by org_id limit 1)
            union all
            select (select l.org_id from request_logs l where l.org_id > f.org_id order by l.org_id limit 1)
            from found f where f.org_id is not null)
         select f.org_id, coalesce(o.log_retention_days, 30) from found f left join orgs o on o.id = f.org_id
         where f.org_id is not null and coalesce(o.log_retention_days, 30) < (select max(log_retention_days) from orgs)",
    )
    .fetch_all(db)
    .await?;
    for (org, days) in orgs {
        sqlx::query(
            "with day as materialized (select ((now() at time zone 'utc')::date - $2)::timestamp at time zone 'utc' as first),
             old as (delete from request_logs where org_id = $1 and ts < (select first from day) returning id, ts)
             delete from request_log_bodies b using old
             where b.id = old.id and b.ts = old.ts and b.ts < (select first from day)",
        )
        .bind(org)
        .bind(days)
        .execute(db)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn previews_show_what_was_asked() {
        let cases = [
            (
                Api::Chat,
                r#"{"messages":[{"role":"user","content":"Old"},{"role":"user","content":" Say\n hi "}]}"#,
                "Say hi",
            ),
            // An agent's last message only carries tool results.
            (
                Api::Messages,
                r#"{"messages":[{"role":"user","content":[{"type":"text","text":"Fix it"}]},{"role":"assistant","content":"On it"},
                    {"role":"user","content":[{"type":"tool_result","content":"done"}]}]}"#,
                "Fix it",
            ),
            (Api::Responses, r#"{"input":"Hello"}"#, "Hello"),
            (Api::Responses, r#"{"input":[{"role":"user","content":[{"type":"input_text","text":"Hey"}]}]}"#, "Hey"),
            (Api::Completions, r#"{"prompt":"Once upon"}"#, "Once upon"),
            (Api::Embeddings, r#"{"input":["one","two"]}"#, "one two"),
            (Api::Tool, r#"{"query":"OU"}"#, r#"{"query":"OU"}"#),
            (Api::Script, r#"{"code":"x = 1\nprint(x)"}"#, "x = 1 print(x)"),
        ];
        for (api, request, want) in cases {
            assert_eq!(preview(api, request).as_deref(), Some(want), "{request}");
        }
        for (api, request) in [(Api::Tool, "{}"), (Api::Chat, "{}"), (Api::Chat, "not json")] {
            assert_eq!(preview(api, request), None, "{request}");
        }
        let long = preview(Api::Responses, &json!({ "input": "é".repeat(500) }).to_string()).unwrap();
        assert_eq!((long.chars().count(), long.ends_with('…')), (201, true));
    }
}
