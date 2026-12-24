//! Budgets and rate limits. Each node counts in memory, and all of them add their counts to
//! Postgres every second, or sooner when a limit is close. Requests never wait for that, unless a
//! limit is strict. Overspend is therefore bounded by what is running plus about a second of traffic.
use crate::state::AppState;
use chrono::{DateTime, Datelike, Days, Months, NaiveTime, TimeDelta, Utc};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{sync::Notify, time::timeout};
use uuid::Uuid;

const INTERVAL: Duration = Duration::from_secs(1);
/// Without news from Postgres for this long, a node keeps to its share of what was left.
const STALE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    /// Billionths of a US dollar.
    Cost,
    Tokens,
    Requests,
    /// Calls of MCP tools, which count towards nothing else.
    ToolCalls,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Minute,
    Hour,
    Day,
    Week,
    Month,
}

impl Metric {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "cost" => Self::Cost,
            "tokens" => Self::Tokens,
            "requests" => Self::Requests,
            "tool_calls" => Self::ToolCalls,
            _ => return None,
        })
    }

    /// Whether each call counts as one, as opposed to what it uses.
    fn counts_calls(self) -> bool {
        matches!(self, Self::Requests | Self::ToolCalls)
    }
}

impl Period {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "minute" => Self::Minute,
            "hour" => Self::Hour,
            "day" => Self::Day,
            "week" => Self::Week,
            "month" => Self::Month,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Minute => "minute",
            Self::Hour => "hour",
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
        }
    }

    /// The start and end of the current period. Postgres' `date_trunc` in UTC agrees with this.
    fn window(self, now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
        let every = |secs: i64| {
            let start = now.timestamp().div_euclid(secs) * secs;
            let at = |s| DateTime::from_timestamp(s, 0).expect("close to now");
            (at(start), at(start + secs))
        };
        let today = now.date_naive();
        let days = |from: chrono::NaiveDate, to: chrono::NaiveDate| {
            (from.and_time(NaiveTime::MIN).and_utc(), to.and_time(NaiveTime::MIN).and_utc())
        };
        match self {
            Self::Minute => every(60),
            Self::Hour => every(3600),
            Self::Day => days(today, today + Days::new(1)),
            Self::Week => {
                let monday = today - Days::new(today.weekday().num_days_from_monday().into());
                days(monday, monday + Days::new(7))
            }
            Self::Month => {
                let first = today.with_day(1).expect("every month has a first day");
                days(first, first + Months::new(1))
            }
        }
    }
}

#[derive(sqlx::FromRow)]
pub struct LimitRow {
    pub id: Uuid,
    pub org_id: Uuid,
    pub team_id: Option<Uuid>,
    pub user_id: Option<Uuid>,
    pub key_id: Option<Uuid>,
    pub metric: String,
    pub period: String,
    pub amount: i64,
    pub strict: bool,
    pub per_person: bool,
    pub owner: String,
}

#[derive(Clone, Debug)]
pub struct Limit {
    pub id: Uuid,
    /// Whose use it counts, when each person has their own count. All zeros otherwise.
    pub user: Uuid,
    pub metric: Metric,
    pub period: Period,
    pub amount: i64,
    pub strict: bool,
    /// Such as `team Support`, for the message a caller gets.
    owner: String,
}

impl Limit {
    pub fn from_row(r: LimitRow) -> Option<Self> {
        let kind = match (r.key_id, r.team_id, r.user_id) {
            (Some(_), ..) => "key",
            (_, Some(_), _) => "team",
            (.., Some(_)) => "user",
            _ => "organization",
        };
        Some(Self {
            id: r.id,
            user: Uuid::nil(),
            metric: Metric::parse(&r.metric)?,
            period: Period::parse(&r.period)?,
            amount: r.amount,
            strict: r.strict,
            owner: if r.per_person {
                format!("user's share of team {}", r.owner)
            } else {
                format!("{kind} {}", r.owner)
            },
        })
    }

    /// The same limit with a count of its own for one person.
    pub fn for_person(&self, user: Uuid) -> Self {
        Self { user, ..self.clone() }
    }

    fn slot(&self, start: DateTime<Utc>) -> Slot {
        (self.id, self.user, start)
    }

    pub fn is_budget(&self) -> bool {
        self.metric == Metric::Cost
    }

    pub fn describe(&self, wait: Duration) -> String {
        let amount = match self.metric {
            Metric::Cost => format!("${}", self.amount as f64 / 1e9),
            Metric::Tokens => format!("{} tokens", self.amount),
            Metric::Requests => format!("{} requests", self.amount),
            Metric::ToolCalls => format!("{} tool calls", self.amount),
        };
        let s = wait.as_secs().max(1);
        let wait = match s {
            0..120 => format!("{s} seconds"),
            120..7200 => format!("{} minutes", s.div_ceil(60)),
            7200..172_800 => format!("{} hours", s.div_ceil(3600)),
            _ => format!("{} days", s.div_ceil(86_400)),
        };
        format!("The {} has reached its limit of {amount} per {}. It resets in {wait}", self.owner, self.period.name())
    }
}

#[derive(Debug)]
pub enum Refusal {
    Over {
        limit: Arc<Limit>,
        wait: Duration,
    },
    /// A strict limit could not be checked.
    Unavailable,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Spent {
    pub cost: i64,
    pub tokens: i64,
}

/// The limit, the person if it counts them apart, and when the period began.
type Slot = (Uuid, Uuid, DateTime<Utc>);

/// Use of one limit in one period.
#[derive(Default)]
struct Counter {
    /// By every node, as Postgres last reported it.
    known: i64,
    /// On its way to Postgres.
    sending: i64,
    /// Counted here and not sent yet.
    pending: i64,
    end: Option<DateTime<Utc>>,
}

impl Counter {
    fn used(&self) -> i64 {
        self.known.saturating_add(self.sending).saturating_add(self.pending)
    }
}

struct Inner {
    counters: HashMap<Slot, Counter>,
    synced: Option<Instant>,
    nodes: i64,
}

pub struct Limits {
    db: PgPool,
    node: Uuid,
    inner: Mutex<Inner>,
    wake: Notify,
}

impl Limits {
    pub fn new(db: PgPool) -> Self {
        let inner = Inner { counters: HashMap::new(), synced: None, nodes: 1 };
        Self { db, node: Uuid::now_v7(), inner: Mutex::new(inner), wake: Notify::new() }
    }

    /// Checks every limit and counts the request, or refuses it and counts nothing.
    pub async fn admit(self: &Arc<Self>, limits: &[Arc<Limit>]) -> Result<(), Refusal> {
        if limits.is_empty() {
            return Ok(());
        }
        let now = Utc::now();
        let (mut strict, mut claims) = (Vec::new(), Vec::new());
        {
            let mut inner = self.inner.lock().unwrap();
            let stale = inner.synced.is_none_or(|t| t.elapsed() > STALE);
            for l in limits {
                let (start, end) = l.period.window(now);
                let c = inner.counters.get(&l.slot(start));
                let (known, own) = c.map_or((0, 0), |c| (c.known, c.sending + c.pending));
                let over = if stale && !l.strict {
                    own >= ((l.amount - known) / inner.nodes).max(1) || known >= l.amount
                } else {
                    known.saturating_add(own) >= l.amount
                };
                if over {
                    return Err(refuse(l, now, end));
                }
            }
            for l in limits {
                let (start, end) = l.period.window(now);
                let c = inner.counters.entry(l.slot(start)).or_default();
                c.end = Some(end);
                match (l.metric.counts_calls(), l.strict) {
                    (true, true) => claims.push(l),
                    (true, false) => c.pending += 1,
                    (_, true) => strict.push(l.slot(start)),
                    _ => {}
                }
            }
        }
        if strict.is_empty() && claims.is_empty() {
            return Ok(());
        }
        let checked = self.check_strict(limits, strict, &claims, now).await;
        if checked.is_err() {
            let mut inner = self.inner.lock().unwrap();
            for l in limits.iter().filter(|l| l.metric.counts_calls() && !l.strict) {
                if let Some(c) = inner.counters.get_mut(&l.slot(l.period.window(now).0)) {
                    c.pending -= 1;
                }
            }
        }
        checked
    }

    async fn check_strict(
        self: &Arc<Self>,
        limits: &[Arc<Limit>],
        slots: Vec<Slot>,
        claims: &[&Arc<Limit>],
        now: DateTime<Utc>,
    ) -> Result<(), Refusal> {
        const PATIENCE: Duration = Duration::from_secs(3);
        if !slots.is_empty() {
            // On a task of its own, so a caller hanging up cannot leave a count half sent.
            let this = self.clone();
            let sent = tokio::spawn(async move { timeout(PATIENCE, this.send(slots)).await });
            if !matches!(sent.await, Ok(Ok(Ok(())))) {
                return Err(Refusal::Unavailable);
            }
            let inner = self.inner.lock().unwrap();
            for l in limits.iter().filter(|l| l.strict && !l.metric.counts_calls()) {
                let (start, end) = l.period.window(now);
                if inner.counters.get(&l.slot(start)).is_some_and(|c| c.used() >= l.amount) {
                    return Err(refuse(l, now, end));
                }
            }
        }
        if claims.is_empty() {
            return Ok(());
        }
        match timeout(PATIENCE, self.claim(claims, now)).await {
            Ok(Ok(None)) => Ok(()),
            Ok(Ok(Some(full))) => Err(refuse(full, now, full.period.window(now).1)),
            _ => Err(Refusal::Unavailable),
        }
    }

    /// Takes one request from each limit, or from none if one of them is full, which it returns.
    async fn claim<'a>(
        &self,
        claims: &[&'a Arc<Limit>],
        now: DateTime<Utc>,
    ) -> Result<Option<&'a Arc<Limit>>, sqlx::Error> {
        // In a fixed order, so requests cannot deadlock.
        let mut claims = claims.to_vec();
        claims.sort_by_key(|l| l.id);
        let mut tx = self.db.begin().await?;
        let mut totals = Vec::new();
        for l in claims {
            let start = l.period.window(now).0;
            let used: Option<i64> = sqlx::query_scalar(
                "insert into limit_usage as u (limit_id, user_id, window_start, used, updated_at)
                 select id, $4, $2, 1, clock_timestamp() from limits where id = $1
                 on conflict (limit_id, user_id, window_start) do update set used = u.used + 1, updated_at = excluded.updated_at
                    where u.used < $3
                 returning used",
            )
            .bind(l.id)
            .bind(start)
            .bind(l.amount)
            .bind(l.user)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(used) = used else { return Ok(Some(l)) };
            totals.push((l.slot(start), used));
        }
        tx.commit().await?;
        let mut inner = self.inner.lock().unwrap();
        for (slot, used) in totals {
            let c = inner.counters.entry(slot).or_default();
            c.known = c.known.max(used);
        }
        Ok(None)
    }

    /// Adds what a finished request used. It counts in the period it finished in.
    pub fn charge(&self, limits: &[Arc<Limit>], spent: Spent) {
        let now = Utc::now();
        let mut urgent = false;
        let mut inner = self.inner.lock().unwrap();
        for l in limits {
            let amount = match l.metric {
                Metric::Cost => spent.cost,
                Metric::Tokens => spent.tokens,
                Metric::Requests | Metric::ToolCalls => continue,
            };
            if amount <= 0 {
                continue;
            }
            let (start, end) = l.period.window(now);
            let c = inner.counters.entry(l.slot(start)).or_default();
            c.end = Some(end);
            c.pending = c.pending.saturating_add(amount);
            // The closer the limit, the sooner the other nodes should know.
            urgent |= l.strict || c.pending >= (l.amount - c.known).max(0) / 10;
        }
        drop(inner);
        if urgent {
            self.wake.notify_one();
        }
    }

    /// Adds these counters to Postgres and learns the new totals.
    async fn send(&self, slots: Vec<Slot>) -> Result<(), sqlx::Error> {
        let (mut ids, mut users, mut starts, mut amounts) = (vec![], vec![], vec![], vec![]);
        {
            let mut inner = self.inner.lock().unwrap();
            for slot in slots {
                if let Some(c) = inner.counters.get_mut(&slot) {
                    ids.push(slot.0);
                    users.push(slot.1);
                    starts.push(slot.2);
                    amounts.push(std::mem::take(&mut c.pending));
                    c.sending += amounts[amounts.len() - 1];
                }
            }
        }
        if ids.is_empty() {
            return Ok(());
        }
        // If this future is dropped by a timeout, the counts go back to waiting.
        let slots = ids.iter().zip(&users).zip(&starts).map(|((id, user), start)| (*id, *user, *start)).collect();
        let mut guard = Unsent { limits: self, slots, amounts };
        let totals: Vec<(Uuid, Uuid, DateTime<Utc>, i64)> = sqlx::query_as(
            // In a fixed order, so nodes writing at once cannot deadlock. Deleted limits are skipped.
            "insert into limit_usage as u (limit_id, user_id, window_start, used, updated_at)
             select l.id, t.person, t.start, t.used, clock_timestamp()
             from unnest($1::uuid[], $2::timestamptz[], $3::bigint[], $4::uuid[]) as t (id, start, used, person)
             join limits l on l.id = t.id order by l.id, t.person, t.start
             on conflict (limit_id, user_id, window_start) do update
                set used = u.used + excluded.used, updated_at = excluded.updated_at
             returning limit_id, user_id, window_start, used",
        )
        .bind(&ids)
        .bind(&starts)
        .bind(&guard.amounts)
        .bind(&users)
        .fetch_all(&self.db)
        .await?;
        let sent = std::mem::take(&mut guard.slots);
        let mut inner = self.inner.lock().unwrap();
        for (slot, amount) in sent.iter().zip(&guard.amounts) {
            if let Some(c) = inner.counters.get_mut(slot) {
                c.sending -= amount;
            }
        }
        for (id, user, start, used) in totals {
            let c = inner.counters.entry((id, user, start)).or_default();
            // Answers can arrive out of order, and totals only grow.
            c.known = c.known.max(used);
        }
        Ok(())
    }

    /// Sends everything that is waiting and picks up what other nodes have used.
    pub async fn sync(&self) -> Result<(), sqlx::Error> {
        let began = Instant::now();
        let (waiting, since) = {
            let inner = self.inner.lock().unwrap();
            let waiting: Vec<Slot> = inner.counters.iter().filter(|(_, c)| c.pending != 0).map(|(s, _)| *s).collect();
            (waiting, inner.synced)
        };
        self.send(waiting).await?;
        // With a margin for transactions that were still open last time. The first read takes it all.
        let since = since.map_or(40.0 * 86_400.0, |t| t.elapsed().as_secs_f64() + 5.0);
        let rows: Vec<(Uuid, Uuid, DateTime<Utc>, i64)> = sqlx::query_as(
            "select limit_id, user_id, window_start, used from limit_usage where updated_at > now() - make_interval(secs => $1)",
        )
        .bind(since)
        .fetch_all(&self.db)
        .await?;
        let now = Utc::now();
        let mut inner = self.inner.lock().unwrap();
        for (id, user, start, used) in rows {
            let c = inner.counters.entry((id, user, start)).or_default();
            c.known = c.known.max(used);
        }
        // No period is longer than a month, whatever the limit turns out to be.
        let over = |start: &DateTime<Utc>, c: &Counter| c.end.unwrap_or(*start + TimeDelta::days(32)) < now;
        inner.counters.retain(|(_, _, start), c| c.pending != 0 || c.sending != 0 || !over(start, c));
        inner.synced = Some(began);
        Ok(())
    }

    async fn heartbeat(&self) -> Result<(), sqlx::Error> {
        let nodes: i64 = sqlx::query_scalar(
            "with me as (insert into nodes (id, seen_at) values ($1, now())
                on conflict (id) do update set seen_at = excluded.seen_at)
             select count(*) + 1 from nodes where id <> $1 and seen_at > now() - interval '30 seconds'",
        )
        .bind(self.node)
        .fetch_one(&self.db)
        .await?;
        self.inner.lock().unwrap().nodes = nodes;
        Ok(())
    }

    /// Hands over what is still waiting before the node stops.
    pub async fn close(&self, limit: Duration) {
        let last = async {
            self.sync().await?;
            sqlx::query("delete from nodes where id = $1").bind(self.node).execute(&self.db).await
        };
        if !matches!(timeout(limit, last).await, Ok(Ok(_))) {
            tracing::warn!("some usage could not be counted towards its limits before shutdown");
        }
    }
}

fn refuse(limit: &Arc<Limit>, now: DateTime<Utc>, end: DateTime<Utc>) -> Refusal {
    Refusal::Over { limit: limit.clone(), wait: (end - now).to_std().unwrap_or_default() }
}

/// Puts amounts back when sending them did not work out.
struct Unsent<'a> {
    limits: &'a Limits,
    slots: Vec<Slot>,
    amounts: Vec<i64>,
}

impl Drop for Unsent<'_> {
    fn drop(&mut self) {
        let mut inner = self.limits.inner.lock().unwrap();
        for (slot, amount) in self.slots.iter().zip(&self.amounts) {
            if let Some(c) = inner.counters.get_mut(slot) {
                c.sending -= amount;
                c.pending += amount;
            }
        }
    }
}

pub async fn run(state: AppState) {
    let mut beat: Option<Instant> = None;
    let mut failing = false;
    loop {
        tokio::select! {
            _ = tokio::time::sleep(INTERVAL) => {}
            // A short wait gathers what a burst of requests adds.
            _ = state.limits.wake.notified() => tokio::time::sleep(Duration::from_millis(50)).await,
        }
        let work = async {
            if beat.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
                state.limits.heartbeat().await?;
                beat = Some(Instant::now());
            }
            if state.snapshot.load().has_limits {
                state.limits.sync().await?;
            }
            Ok::<_, sqlx::Error>(())
        };
        let failed = match timeout(Duration::from_secs(5), work).await {
            Ok(Ok(())) => false,
            Ok(Err(e)) => {
                if !failing {
                    tracing::warn!("usage limits are working from this node's own counts: {e}");
                }
                true
            }
            Err(_) => true,
        };
        failing = failed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    #[test]
    fn windows_follow_the_calendar() {
        let now = at("2026-12-23T10:41:07Z");
        for (p, start, end) in [
            (Period::Minute, "2026-12-23T10:41:00Z", "2026-12-23T10:42:00Z"),
            (Period::Hour, "2026-12-23T10:00:00Z", "2026-12-23T11:00:00Z"),
            (Period::Day, "2026-12-23T00:00:00Z", "2026-12-24T00:00:00Z"),
            (Period::Week, "2026-12-21T00:00:00Z", "2026-12-28T00:00:00Z"),
            (Period::Month, "2026-12-01T00:00:00Z", "2027-01-01T00:00:00Z"),
        ] {
            assert_eq!(p.window(now), (at(start), at(end)), "{p:?}");
        }
    }

    fn limit(metric: Metric, amount: i64) -> Arc<Limit> {
        let owner = "team Support".into();
        Arc::new(Limit {
            id: Uuid::now_v7(),
            user: Uuid::nil(),
            metric,
            period: Period::Month,
            amount,
            strict: false,
            owner,
        })
    }

    #[tokio::test]
    async fn counts_without_postgres_and_keeps_to_a_share() {
        let db = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
        let limits = Arc::new(Limits::new(db));
        {
            let mut inner = limits.inner.lock().unwrap();
            (inner.synced, inner.nodes) = (Some(Instant::now()), 2);
        }
        let (cost, requests) = (limit(Metric::Cost, 100), limit(Metric::Requests, 4));
        let both = [cost.clone(), requests.clone()];
        limits.admit(&both).await.unwrap();
        limits.charge(&both, Spent { cost: 100, tokens: 5 });
        // Refused for its cost, so it must not use up a request either.
        let Err(Refusal::Over { limit, .. }) = limits.admit(&both).await else { panic!("the budget is spent") };
        assert_eq!(limit.id, cost.id);
        let only = [requests];
        for _ in 0..3 {
            limits.admit(&only).await.unwrap();
        }
        assert!(limits.admit(&only).await.is_err());

        // Each person has their own count.
        let each = self::limit(Metric::Requests, 1);
        for user in [1, 2] {
            let own = [Arc::new(each.for_person(Uuid::from_u128(user)))];
            limits.admit(&own).await.unwrap();
            assert!(limits.admit(&own).await.is_err());
        }

        // Out of touch with one other node running, only half of what is left is ours.
        limits.inner.lock().unwrap().synced = None;
        let fresh = [self::limit(Metric::Requests, 10)];
        for _ in 0..5 {
            limits.admit(&fresh).await.unwrap();
        }
        assert!(limits.admit(&fresh).await.is_err());
    }
}
