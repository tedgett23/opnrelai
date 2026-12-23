//! Reads request logs back for the log viewer and the dashboard.
use crate::{
    access::{Member, Perm},
    error::ApiError,
    logs::time_of,
    snapshot::Api,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

type Result<T, E = ApiError> = std::result::Result<T, E>;

const PAGE: i64 = 50;

/// Limits a query to the logs a person may see: all of the org's, or those of their own keys and
/// of the teams they run.
struct Scope {
    org: Uuid,
    all: bool,
    user: Uuid,
    teams: Vec<Uuid>,
}

impl From<&Member> for Scope {
    fn from(m: &Member) -> Self {
        Self { org: m.org, all: m.perms.has(Perm::Logs), user: m.actor.user.id, teams: m.teams_run() }
    }
}

#[derive(Serialize, FromRow)]
struct LogRow {
    id: Uuid,
    /// The script this was a part of.
    parent_id: Option<Uuid>,
    ts: DateTime<Utc>,
    key_id: Uuid,
    key_name: String,
    team_id: Option<Uuid>,
    user_id: Option<Uuid>,
    api: String,
    requested_model: String,
    provider: Option<String>,
    model: Option<String>,
    status: i32,
    error: Option<String>,
    streamed: bool,
    latency_ms: i32,
    ttft_ms: Option<i32>,
    input_tokens: Option<i64>,
    cache_read_tokens: Option<i64>,
    cache_write_tokens: Option<i64>,
    output_tokens: Option<i64>,
    reasoning_tokens: Option<i64>,
    cost_nanos: Option<i64>,
    attempts: Value,
    has_content: bool,
    /// Only in lists, and only for those who may read the content.
    #[sqlx(default)]
    preview: Option<String>,
}

#[derive(Deserialize)]
pub struct Filter {
    #[serde(default)]
    range: Range,
    /// Matches part of a model or provider name.
    #[serde(default)]
    q: String,
    key: Option<Uuid>,
    team: Option<Uuid>,
    user: Option<Uuid>,
    /// `model` or `tool`.
    #[serde(default)]
    kind: String,
    /// `ok` or `error`.
    #[serde(default)]
    status: String,
    /// The last log of the previous page.
    before: Option<Uuid>,
}

#[derive(Deserialize, Default, Clone, Copy)]
enum Range {
    #[serde(rename = "1h")]
    Hour,
    #[default]
    #[serde(rename = "24h")]
    Day,
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
}

impl Range {
    fn hours(self) -> i32 {
        match self {
            Self::Hour => 1,
            Self::Day => 24,
            Self::Week => 7 * 24,
            Self::Month => 30 * 24,
        }
    }
}

#[derive(Serialize)]
pub struct Page {
    logs: Vec<LogRow>,
    more: bool,
}

pub async fn list_logs(State(state): State<AppState>, m: Member, Query(f): Query<Filter>) -> Result<Json<Page>> {
    let scope = Scope::from(&m);
    // Taken literally, not as a pattern.
    let q = f.q.trim().replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
    let mut logs: Vec<LogRow> = sqlx::query_as(
        "select l.*, case when $15 or l.user_id = $10 or l.team_id = any($11) then b.preview end as preview
         from (select * from request_logs
         where ts > now() - make_interval(hours => $1) and ($2::uuid is null or (ts, id) < ($3, $2))
           and ($4 = '' or requested_model ilike '%' || $4 || '%' or model ilike '%' || $4 || '%' or provider ilike '%' || $4 || '%')
           and ($5::uuid is null or key_id = $5)
           and ($6 = '' or ($6 = 'error') = (status >= 400 or error is not null))
           and org_id = $8 and ($9 or user_id = $10 or team_id = any($11))
           and ($14 = '' or ($14 = 'tool') = (api like 'tools/%'))
           and ($12::uuid is null or team_id = $12) and ($13::uuid is null or user_id = $13)
         order by ts desc, id desc limit $7) l
         left join request_log_bodies b on b.id = l.id and b.ts = l.ts order by l.ts desc, l.id desc",
    )
    .bind(f.range.hours())
    .bind(f.before)
    .bind(f.before.and_then(time_of))
    .bind(q)
    .bind(f.key)
    .bind(f.status)
    .bind(PAGE + 1)
    .bind(scope.org)
    .bind(scope.all)
    .bind(scope.user)
    .bind(scope.teams)
    .bind(f.team)
    .bind(f.user)
    .bind(f.kind)
    .bind(m.perms.has(Perm::Content))
    .fetch_all(&state.db)
    .await?;
    let more = logs.len() as i64 > PAGE;
    logs.truncate(PAGE as usize);
    Ok(Json(Page { logs, more }))
}

#[derive(Serialize, FromRow)]
pub struct LogDetail {
    #[serde(flatten)]
    #[sqlx(flatten)]
    row: LogRow,
    headers: Option<String>,
    request: Option<String>,
    response: Option<String>,
    team: Option<String>,
    /// The owner of a personal key.
    person: Option<String>,
    /// Something was saved, but the viewer may not read it.
    #[sqlx(default)]
    hidden: bool,
    /// The calls a script made.
    #[sqlx(skip)]
    calls: Vec<LogRow>,
}

pub async fn get_log(State(state): State<AppState>, m: Member, Path(id): Path<Uuid>) -> Result<Json<LogDetail>> {
    let ts = time_of(id).ok_or(ApiError::NotFound)?;
    let scope = Scope::from(&m);
    let mut log: LogDetail = sqlx::query_as(
        "select l.*, b.headers, b.request, b.response, t.name as team, coalesce(nullif(u.name, ''), u.email) as person
         from request_logs l left join request_log_bodies b on b.id = l.id and b.ts = $2
         left join teams t on t.id = l.team_id left join users u on u.id = l.user_id
         where l.id = $1 and l.ts = $2 and l.org_id = $3 and ($4 or l.user_id = $5 or l.team_id = any($6))",
    )
    .bind(id)
    .bind(ts)
    .bind(scope.org)
    .bind(scope.all)
    .bind(scope.user)
    .bind(scope.teams)
    .fetch_one(&state.db)
    .await?;
    let own = log.row.user_id == Some(scope.user);
    if !own && !m.perms_for(log.row.team_id).has(Perm::Content) {
        log.hidden = log.headers.is_some() || log.request.is_some() || log.response.is_some();
        (log.headers, log.request, log.response) = (None, None, None);
    }
    if log.row.api == Api::Script.path() {
        // They belong to the same key, so whoever sees one sees them all.
        log.calls = sqlx::query_as(
            "select * from request_logs where parent_id = $1 and org_id = $3 and ts between $2 and $2 + interval '1 hour'
             order by ts, id",
        )
        .bind(id)
        .bind(ts)
        .bind(scope.org)
        .fetch_all(&state.db)
        .await?;
    }
    Ok(Json(log))
}

#[derive(Deserialize)]
pub struct StatsQuery {
    #[serde(default)]
    range: Range,
    /// The viewer's time zone, so days start at their midnight.
    #[serde(default = "utc")]
    tz: String,
}

fn utc() -> String {
    "UTC".into()
}

#[derive(Serialize, FromRow)]
struct Totals {
    requests: i64,
    errors: i64,
    input_tokens: i64,
    output_tokens: i64,
    cost_nanos: i64,
    /// Successful requests whose cost is unknown and so missing from the total.
    unpriced: i64,
    p50_ms: Option<f64>,
    p95_ms: Option<f64>,
}

#[derive(Serialize, FromRow)]
struct Bucket {
    ts: DateTime<Utc>,
    requests: i64,
    errors: i64,
    cost_nanos: i64,
}

#[derive(Serialize, FromRow)]
struct Top {
    name: String,
    requests: i64,
    tokens: i64,
    cost_nanos: i64,
}

#[derive(Serialize, FromRow)]
struct TopKey {
    id: Uuid,
    /// Tells apart keys with the same name. Null once the key is deleted.
    key_hint: Option<String>,
    #[serde(flatten)]
    #[sqlx(flatten)]
    top: Top,
}

#[derive(Serialize)]
pub struct Overview {
    totals: Totals,
    /// `minute`, `hour` or `day`.
    bucket: &'static str,
    series: Vec<Bucket>,
    models: Vec<Top>,
    keys: Vec<TopKey>,
    /// Empty when nothing was used through a team.
    teams: Vec<Top>,
    people: Vec<Top>,
    /// MCP tools by number of calls. They are not counted anywhere else here.
    tools: Vec<ToolUse>,
}

#[derive(Serialize, FromRow)]
struct ToolUse {
    name: String,
    calls: i64,
    errors: i64,
    p50_ms: f64,
}

pub async fn overview(State(state): State<AppState>, m: Member, Query(q): Query<StatsQuery>) -> Result<Json<Overview>> {
    let known: bool = sqlx::query_scalar("select exists(select 1 from pg_timezone_names where name = $1)")
        .bind(&q.tz)
        .fetch_one(&state.db)
        .await?;
    let tz = if known { q.tz } else { utc() };
    let scope = Scope::from(&m);
    let hours = q.range.hours();
    let (bucket, step) = match q.range {
        Range::Hour => ("minute", "5 minutes"),
        Range::Day => ("hour", "1 hour"),
        Range::Week | Range::Month => ("day", "1 day"),
    };
    // Everything on the page covers the same span: whole buckets, ending with the current one.
    let start = "(date_bin($2::interval, (now() at time zone $3), timestamp '2000-01-01')
        - make_interval(hours => $1) + $2::interval) at time zone $3";
    let own = "org_id = $4 and ($5 or user_id = $6 or team_id = any($7))";
    let mine = format!("{own} and api not like 'tools/%'");
    let totals = sqlx::AssertSqlSafe(format!(
        "select count(*) as requests, count(*) filter (where status >= 400 or error is not null) as errors,
            coalesce(sum(input_tokens), 0)::bigint as input_tokens, coalesce(sum(output_tokens), 0)::bigint as output_tokens,
            coalesce(sum(cost_nanos), 0)::bigint as cost_nanos,
            count(*) filter (where status < 400 and cost_nanos is null and api <> '/messages/count_tokens') as unpriced,
            percentile_cont(0.5) within group (order by latency_ms) filter (where status < 400) as p50_ms,
            percentile_cont(0.95) within group (order by latency_ms) filter (where status < 400) as p95_ms
         from request_logs where {mine} and ts >= {start}"
    ));
    let series = sqlx::AssertSqlSafe(format!(
        "select b at time zone $3 as ts, count(l.id) as requests,
            count(l.id) filter (where status >= 400 or error is not null) as errors,
            coalesce(sum(cost_nanos), 0)::bigint as cost_nanos
         from generate_series(({start}) at time zone $3, now() at time zone $3, $2::interval) as b
         left join (select *, date_bin($2::interval, ts at time zone $3, timestamp '2000-01-01') as bin
                    from request_logs where {mine} and ts >= {start}) l on l.bin = b
         group by b order by b"
    ));
    let top = |name: &str, only: &str| {
        sqlx::AssertSqlSafe(format!(
            "select {name} as name, count(*) as requests,
                coalesce(sum(coalesce(input_tokens, 0) + coalesce(output_tokens, 0)), 0)::bigint as tokens,
                coalesce(sum(cost_nanos), 0)::bigint as cost_nanos
             from request_logs where {mine} and {only} and ts >= {start} group by 1 order by cost_nanos desc, requests desc, name limit 8"
        ))
    };
    // Names can repeat and change, so keys are counted by id and shown under their latest name.
    let keys = sqlx::AssertSqlSafe(format!(
        "select l.key_id as id, k.key_hint, coalesce(k.name, l.name) as name, l.requests, l.tokens, l.cost_nanos
         from (select key_id, (array_agg(key_name order by ts desc))[1] as name, count(*) as requests,
                coalesce(sum(coalesce(input_tokens, 0) + coalesce(output_tokens, 0)), 0)::bigint as tokens,
                coalesce(sum(cost_nanos), 0)::bigint as cost_nanos
             from request_logs where {mine} and ts >= {start} group by 1
             order by cost_nanos desc, requests desc, key_id limit 8) l
         left join virtual_keys k on k.id = l.key_id order by l.cost_nanos desc, l.requests desc, l.key_id"
    ));
    let tools = sqlx::AssertSqlSafe(format!(
        "select requested_model as name, count(*) as calls, count(*) filter (where status >= 400 or error is not null) as errors,
            percentile_cont(0.5) within group (order by latency_ms) as p50_ms
         from request_logs where {own} and api = 'tools/call' and ts >= {start} group by 1 order by calls desc, name limit 8"
    ));
    macro_rules! run {
        ($sql:expr, $fetch:ident) => {
            sqlx::query_as($sql)
                .bind(hours)
                .bind(step)
                .bind(&tz)
                .bind(scope.org)
                .bind(scope.all)
                .bind(scope.user)
                .bind(&scope.teams)
                .$fetch(&state.db)
        };
    }
    let (totals, series, models, keys, teams, people, tools) = tokio::try_join!(
        run!(totals, fetch_one),
        run!(series, fetch_all),
        run!(top("coalesce(provider || '/' || model, requested_model)", "true"), fetch_all),
        run!(keys, fetch_all),
        run!(
            top("coalesce((select t.name from teams t where t.id = team_id), 'Deleted team')", "team_id is not null"),
            fetch_all
        ),
        run!(
            top(
                "coalesce((select coalesce(nullif(u.name, ''), u.email) from users u where u.id = user_id), 'Deleted person')",
                "user_id is not null"
            ),
            fetch_all
        ),
        run!(tools, fetch_all),
    )?;
    Ok(Json(Overview { totals, bucket, series, models, keys, teams, people, tools }))
}
