//! Virtual keys, and the limits that can be set on keys, teams, people and orgs.
use crate::{
    access::{Member, Perm, audit},
    admin::{Result, saved},
    crypto,
    error::ApiError,
    limits::{Metric, Period},
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
};
use chrono::{DateTime, Utc};
use http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

/// Selects the limits of one owner as JSON, with what has been used in the current period.
/// `$cond` picks them out of `limits l`. One for each person shows whoever used the most.
macro_rules! limits_json {
    ($cond:literal) => {
        concat!(
            "(select coalesce(jsonb_agg(jsonb_build_object('metric', l.metric, 'period', l.period, 'amount', l.amount,
                'strict', l.strict, 'per_person', l.per_person, 'used', coalesce((select max(u.used) from limit_usage u
                    where u.limit_id = l.id and u.window_start = date_trunc(l.period, now(), 'UTC')), 0))
                order by l.metric, l.amount), '[]')
              from limits l where ",
            $cond,
            ")"
        )
    };
}
pub(crate) use limits_json;

#[derive(Clone, Deserialize, Serialize)]
pub struct LimitEdit {
    metric: String,
    period: String,
    amount: i64,
    #[serde(default)]
    strict: bool,
    /// Only for teams: each person in it gets this much, instead of all of them together.
    #[serde(default)]
    per_person: bool,
}

impl LimitEdit {
    fn same_kind(&self, o: &Self) -> bool {
        (&self.metric, &self.period, self.per_person) == (&o.metric, &o.period, o.per_person)
    }
}

#[derive(Clone, Copy, Default)]
pub struct Owner {
    pub team: Option<Uuid>,
    pub user: Option<Uuid>,
    pub key: Option<Uuid>,
}

/// Makes the owner's limits match the list. Ones that keep their metric and period keep their count.
pub async fn save_limits(tx: &mut PgConnection, org: Uuid, owner: Owner, limits: &[LimitEdit]) -> Result<()> {
    for (i, l) in limits.iter().enumerate() {
        if Metric::parse(&l.metric).is_none() || Period::parse(&l.period).is_none() {
            return Err(ApiError::Invalid("Unknown kind of limit".into()));
        }
        if l.amount <= 0 {
            return Err(ApiError::Invalid("Limits must be more than zero. To block a key, switch it off".into()));
        }
        if l.per_person && owner.team.is_none() {
            return Err(ApiError::Invalid("Only a team can have limits for each person".into()));
        }
        if limits[..i].iter().any(|o| o.same_kind(l)) {
            return Err(ApiError::Invalid(format!("There are two limits on {} per {}", l.metric, l.period)));
        }
    }
    let kept: Vec<String> = limits.iter().map(|l| format!("{} {} {}", l.metric, l.period, l.per_person)).collect();
    sqlx::query(
        "delete from limits where org_id = $1 and team_id is not distinct from $2 and user_id is not distinct from $3
         and key_id is not distinct from $4 and metric || ' ' || period || ' ' || per_person::text <> all($5)",
    )
    .bind(org)
    .bind(owner.team)
    .bind(owner.user)
    .bind(owner.key)
    .bind(kept)
    .execute(&mut *tx)
    .await?;
    for l in limits {
        sqlx::query(
            "insert into limits (id, org_id, team_id, user_id, key_id, metric, period, amount, strict, per_person)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             on conflict (org_id, team_id, user_id, key_id, metric, period, per_person)
             do update set amount = excluded.amount, strict = excluded.strict",
        )
        .bind(Uuid::now_v7())
        .bind(org)
        .bind(owner.team)
        .bind(owner.user)
        .bind(owner.key)
        .bind(&l.metric)
        .bind(&l.period)
        .bind(l.amount)
        .bind(l.strict)
        .bind(l.per_person)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Tidies a list of allowed models or tools. An empty list stays empty: it allows nothing.
pub fn check_models(models: Vec<String>) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for m in models {
        let m = m.trim();
        if m.is_empty() || out.iter().any(|o| o == m) {
            continue;
        }
        if m.len() > 500 || out.len() >= 1000 {
            return Err(ApiError::Invalid("That list is too long".into()));
        }
        out.push(m.into());
    }
    Ok(out)
}

/// Tells a field that was left out from one that was set to null.
pub fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(d).map(Some)
}

/// A field for changing allowed models or tools: missing leaves them, null allows all.
pub type Models = Option<Option<Vec<String>>>;

/// What a change of access looks like in the audit log.
pub fn describe(details: &mut Value, models: &Models, tools: &Models, limits: &Option<Vec<LimitEdit>>) {
    if let Some(m) = models {
        details["models"] = json!(m);
    }
    if let Some(t) = tools {
        details["tools"] = json!(t);
    }
    if let Some(l) = limits {
        details["limits"] = json!(l);
    }
}

#[derive(Serialize, sqlx::FromRow)]
pub struct KeyView {
    id: Uuid,
    name: String,
    key_hint: String,
    enabled: bool,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    team_id: Option<Uuid>,
    team: Option<String>,
    user_id: Option<Uuid>,
    /// Who a personal key belongs to.
    owner: Option<String>,
    models: Option<Vec<String>>,
    tools: Option<Vec<String>>,
    /// Its own.
    limits: Value,
    /// Who else has limits that count for it: `organization`, `team` or `person`.
    limited_by: Vec<String>,
    /// Whether the caller can have the full key shown.
    viewable: bool,
}

const KEY_SELECT: &str = concat!(
    "select k.id, k.name, k.key_hint, k.enabled, k.expires_at, k.created_at, k.team_id, t.name as team, k.user_id,
        coalesce(nullif(u.name, ''), u.email) as owner, k.models, k.tools, ",
    limits_json!("l.key_id = k.id"),
    " as limits,
        array_remove(array[
            case when exists (select 1 from limits l where l.org_id = k.org_id
                and num_nonnulls(l.team_id, l.user_id, l.key_id) = 0) then 'organization' end,
            case when exists (select 1 from limits l where l.team_id = k.team_id
                and (k.user_id is not null or not l.per_person)) then 'team' end,
            case when exists (select 1 from limits l where l.org_id = k.org_id and l.user_id = k.user_id) then 'person' end
        ], null) as limited_by,
        k.key_enc is not null and o.show_keys and (k.user_id is null or k.user_id = $4) as viewable
     from virtual_keys k join orgs o on o.id = k.org_id left join users u on u.id = k.user_id
        left join teams t on t.id = k.team_id
     where k.org_id = $1 and ($2::uuid is null or k.id = $2)
       and ($3 or k.user_id = $4 or k.team_id = any($5))
     order by k.created_at desc, k.id"
);

/// Leaves out keys the caller may not see, so asking for one of those finds nothing.
async fn select(state: &AppState, m: &Member, id: Option<Uuid>) -> Result<Vec<KeyView>> {
    Ok(sqlx::query_as(KEY_SELECT)
        .bind(m.org)
        .bind(id)
        .bind(m.perms.has(Perm::Keys))
        .bind(m.actor.user.id)
        .bind(m.teams_run())
        .fetch_all(&state.db)
        .await?)
}

async fn find(state: &AppState, m: &Member, id: Uuid) -> Result<KeyView> {
    select(state, m, Some(id)).await?.pop().ok_or(ApiError::NotFound)
}

pub async fn list(State(state): State<AppState>, m: Member) -> Result<Json<Vec<KeyView>>> {
    Ok(Json(select(&state, &m, None).await?))
}

fn key_name(name: &str) -> Result<&str> {
    match name.trim() {
        "" => Err(ApiError::Invalid("Give the key a name".into())),
        n if n.chars().count() > 100 => Err(ApiError::Invalid("That name is too long".into())),
        n => Ok(n),
    }
}

#[derive(Deserialize)]
pub struct NewKey {
    name: String,
    expires_at: Option<DateTime<Utc>>,
    /// Whose key it is, or who pays for a personal one.
    team_id: Option<Uuid>,
    /// Belongs to the caller, and goes when they leave.
    #[serde(default)]
    personal: bool,
    models: Option<Vec<String>>,
    tools: Option<Vec<String>>,
    #[serde(default)]
    limits: Vec<LimitEdit>,
}

pub async fn create(
    State(state): State<AppState>,
    m: Member,
    Json(req): Json<NewKey>,
) -> Result<(StatusCode, Json<Value>)> {
    let name = key_name(&req.name)?;
    if req.expires_at.is_some_and(|t| t <= Utc::now()) {
        return Err(ApiError::Invalid("The expiry date must be in the future".into()));
    }
    let mut tx = state.db.begin().await?;
    let team = if req.personal {
        if !m.actor.orgs.contains_key(&m.org) {
            return Err(ApiError::Invalid("Join this organization to have a personal key in it".into()));
        }
        // Joining a team waits for this, so it also finds the key made here.
        sqlx::query("select 1 from org_members where org_id = $1 and user_id = $2 for update")
            .bind(m.org)
            .bind(m.actor.user.id)
            .execute(&mut *tx)
            .await?;
        m.paying_team(&mut *tx, req.team_id).await?
    } else {
        m.need_for(Perm::Keys, req.team_id)?;
        req.team_id
    };
    let secret = crypto::new_virtual_key();
    let hint = format!("{}…{}", crypto::VIRTUAL_KEY_PREFIX, &secret[secret.len() - 4..]);
    let id = Uuid::now_v7();
    // The lock makes switching this off wait for us, so it also deletes the copy stored here.
    let keep: bool = sqlx::query_scalar("select show_keys from orgs where id = $1 for share")
        .bind(m.org)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query(
        "insert into virtual_keys
         (id, org_id, team_id, user_id, name, models, key_hash, key_hint, expires_at, tools, key_enc)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(id)
    .bind(m.org)
    .bind(team)
    .bind(req.personal.then_some(m.actor.user.id))
    .bind(name)
    .bind(req.models.map(check_models).transpose()?)
    .bind(crypto::token_hash(&secret).as_slice())
    .bind(hint)
    .bind(req.expires_at)
    .bind(req.tools.map(check_models).transpose()?)
    .bind(keep.then(|| state.vault.seal(secret.as_bytes(), id.as_bytes())))
    .execute(&mut *tx)
    .await?;
    save_limits(&mut tx, m.org, Owner { key: Some(id), ..Default::default() }, &req.limits).await?;
    audit(&mut tx, &m.actor.user, Some(m.org), "key.create", name, json!({ "personal": req.personal })).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok((StatusCode::CREATED, Json(json!({ "key": find(&state, &m, id).await?, "secret": secret }))))
}

/// Shows a key again. Personal keys are for their owner only: they can use that person's connected accounts.
pub async fn reveal(State(state): State<AppState>, m: Member, Path(id): Path<Uuid>) -> Result<Json<Value>> {
    let key = find(&state, &m, id).await?;
    if key.user_id.is_some_and(|u| u != m.actor.user.id) {
        return Err(ApiError::Forbidden("Only its owner can view a personal key"));
    }
    let mut tx = state.db.begin().await?;
    let sealed: Option<Vec<u8>> = sqlx::query_scalar(
        "select k.key_enc from virtual_keys k join orgs o on o.id = k.org_id
         where k.id = $1 and o.show_keys and k.key_enc is not null",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let sealed = sealed.ok_or_else(|| ApiError::Invalid("This key cannot be shown again. Create a new one".into()))?;
    let secret = String::from_utf8(state.vault.unseal(&sealed, id.as_bytes())?).map_err(anyhow::Error::from)?;
    audit(&mut tx, &m.actor.user, Some(m.org), "key.view", &key.name, json!({})).await?;
    tx.commit().await?;
    Ok(Json(json!({ "secret": secret })))
}

#[derive(Deserialize)]
pub struct EditKey {
    name: Option<String>,
    enabled: Option<bool>,
    /// Has another of the owner's teams pay for a personal key.
    team_id: Option<Uuid>,
    #[serde(default, deserialize_with = "present")]
    models: Models,
    #[serde(default, deserialize_with = "present")]
    tools: Models,
    limits: Option<Vec<LimitEdit>>,
}

pub async fn update(
    State(state): State<AppState>,
    m: Member,
    Path(id): Path<Uuid>,
    Json(req): Json<EditKey>,
) -> Result<Json<KeyView>> {
    let key = find(&state, &m, id).await?;
    // People decide about their own keys, as they could also make a new one. What they may not go
    // beyond is set on their team or themselves.
    let own = key.user_id == Some(m.actor.user.id);
    if !own && (req.models.is_some() || req.tools.is_some() || req.limits.is_some()) {
        m.need_for(Perm::Limits, key.team_id)?;
    }
    if !own && (req.name.is_some() || req.enabled.is_some()) {
        m.need_for(Perm::Keys, key.team_id)?;
    }
    if req.team_id.is_some() {
        if !own {
            return Err(ApiError::Forbidden("Only its owner can choose which team pays for a personal key"));
        }
        m.paying_team(&state.db, req.team_id).await?;
    }
    let name = req.name.as_deref().map(key_name).transpose()?;
    let mut details = json!({});
    describe(&mut details, &req.models, &req.tools, &req.limits);
    if let Some(n) = name {
        details["name"] = n.into();
    }
    if let Some(e) = req.enabled {
        details["enabled"] = e.into();
    }
    if let Some(t) = req.team_id {
        details["team_id"] = json!(t);
    }
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "update virtual_keys set name = coalesce($2, name), enabled = coalesce($3, enabled),
         models = case when $4 then $5 else models end, tools = case when $6 then $7 else tools end,
         team_id = coalesce($8, team_id) where id = $1",
    )
    .bind(id)
    .bind(name)
    .bind(req.enabled)
    .bind(req.models.is_some())
    .bind(req.models.flatten().map(check_models).transpose()?)
    .bind(req.tools.is_some())
    .bind(req.tools.flatten().map(check_models).transpose()?)
    .bind(req.team_id)
    .execute(&mut *tx)
    .await?;
    if let Some(l) = &req.limits {
        save_limits(&mut tx, m.org, Owner { key: Some(id), ..Default::default() }, l).await?;
    }
    audit(&mut tx, &m.actor.user, Some(m.org), "key.update", &key.name, details).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(Json(find(&state, &m, id).await?))
}

pub async fn delete(State(state): State<AppState>, m: Member, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let key = find(&state, &m, id).await?;
    if key.user_id != Some(m.actor.user.id) {
        m.need_for(Perm::Keys, key.team_id)?;
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("delete from virtual_keys where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, &m.actor.user, Some(m.org), "key.delete", &key.name, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}
