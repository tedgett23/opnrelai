//! Access policies: which of the models and MCP tools an org has a team may use. Every org has a
//! default one, for everyone whose team has no other.
use crate::{
    access::{Member, Perm, audit},
    admin::{Result, saved},
    error::ApiError,
    keys::check_models,
    people::named,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
};
use http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

#[derive(Serialize, sqlx::FromRow)]
pub struct PolicyView {
    id: Uuid,
    name: String,
    is_default: bool,
    /// Null allows everything the org has.
    models: Option<Vec<String>>,
    tools: Option<Vec<String>>,
    /// Those it was given to. For the default policy, those without another.
    teams: Value,
}

pub async fn list(State(state): State<AppState>, m: Member) -> Result<Json<Vec<PolicyView>>> {
    m.need(Perm::Limits)?;
    let all = sqlx::query_as(
        "select p.id, p.name, p.is_default, p.models, p.tools,
            (select coalesce(jsonb_agg(jsonb_build_object('id', t.id, 'name', t.name) order by lower(t.name)), '[]') from teams t
             where t.org_id = p.org_id and (t.policy_id = p.id or p.is_default and t.policy_id is null)) as teams
         from policies p where p.org_id = $1 order by p.is_default desc, lower(p.name)",
    )
    .bind(m.org)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(all))
}

#[derive(Deserialize)]
pub struct PolicyEdit {
    name: String,
    models: Option<Vec<String>>,
    tools: Option<Vec<String>>,
    /// Who gets it. Teams that are left out go back to the default policy.
    teams: Option<Vec<Uuid>>,
}

impl PolicyEdit {
    /// Stores its teams, and answers with what to put in the audit log.
    async fn save_teams(&self, tx: &mut PgConnection, org: Uuid, id: Uuid) -> Result<Value> {
        let mut details = json!({ "models": self.models, "tools": self.tools });
        let Some(teams) = &self.teams else { return Ok(details) };
        sqlx::query("update teams set policy_id = null where policy_id = $1 and id <> all($2)")
            .bind(id)
            .bind(teams)
            .execute(&mut *tx)
            .await?;
        let names: Vec<String> =
            sqlx::query_scalar("update teams set policy_id = $1 where org_id = $2 and id = any($3) returning name")
                .bind(id)
                .bind(org)
                .bind(teams)
                .fetch_all(&mut *tx)
                .await?;
        if names.len() != teams.len() {
            return Err(ApiError::Invalid("One of those teams no longer exists".into()));
        }
        details["teams"] = json!(names);
        Ok(details)
    }
}

pub async fn create(
    State(state): State<AppState>,
    m: Member,
    Json(mut req): Json<PolicyEdit>,
) -> Result<(StatusCode, Json<Value>)> {
    m.need(Perm::Limits)?;
    let id = Uuid::now_v7();
    (req.models, req.tools) = (req.models.map(check_models).transpose()?, req.tools.map(check_models).transpose()?);
    let name = named(&req.name)?;
    let mut tx = state.db.begin().await?;
    sqlx::query("insert into policies (id, org_id, name, models, tools) values ($1, $2, $3, $4, $5)")
        .bind(id)
        .bind(m.org)
        .bind(name)
        .bind(&req.models)
        .bind(&req.tools)
        .execute(&mut *tx)
        .await?;
    let details = req.save_teams(&mut tx, m.org, id).await?;
    audit(&mut tx, &m.actor.user, Some(m.org), "policy.create", name, details).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

pub async fn update(
    State(state): State<AppState>,
    m: Member,
    Path(id): Path<Uuid>,
    Json(mut req): Json<PolicyEdit>,
) -> Result<StatusCode> {
    m.need(Perm::Limits)?;
    (req.models, req.tools) = (req.models.map(check_models).transpose()?, req.tools.map(check_models).transpose()?);
    let name = named(&req.name)?;
    let mut tx = state.db.begin().await?;
    let is_default: bool = sqlx::query_scalar(
        "update policies set name = $3, models = $4, tools = $5 where id = $1 and org_id = $2 returning is_default",
    )
    .bind(id)
    .bind(m.org)
    .bind(name)
    .bind(&req.models)
    .bind(&req.tools)
    .fetch_one(&mut *tx)
    .await?;
    if is_default {
        // Its teams are those without another one.
        req.teams = None;
    }
    let details = req.save_teams(&mut tx, m.org, id).await?;
    audit(&mut tx, &m.actor.user, Some(m.org), "policy.update", name, details).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete(State(state): State<AppState>, m: Member, Path(id): Path<Uuid>) -> Result<StatusCode> {
    m.need(Perm::Limits)?;
    let mut tx = state.db.begin().await?;
    // The lock keeps teams from being given it in the meantime.
    let (name, is_default): (String, bool) =
        sqlx::query_as("select name, is_default from policies where id = $1 and org_id = $2 for update")
            .bind(id)
            .bind(m.org)
            .fetch_one(&mut *tx)
            .await?;
    if is_default {
        return Err(ApiError::Invalid("The default policy cannot be deleted".into()));
    }
    // Going back to the default policy could give them more than they had.
    if sqlx::query_scalar("select exists(select 1 from teams where policy_id = $1)")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(ApiError::Invalid("Some teams still have this policy. Give them another one first".into()));
    }
    sqlx::query("delete from policies where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, &m.actor.user, Some(m.org), "policy.delete", &name, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Gives a team a policy, or with none the default one. Answers with the name of what it has now.
pub async fn set(tx: &mut PgConnection, org: Uuid, team: Uuid, policy: Option<Uuid>) -> Result<String> {
    let chosen: Option<(Uuid, String, bool)> = sqlx::query_as(
        "select id, name, is_default from policies where org_id = $1 and (id = $2 or $2 is null and is_default)",
    )
    .bind(org)
    .bind(policy)
    .fetch_optional(&mut *tx)
    .await?;
    let (id, name, is_default) =
        chosen.ok_or_else(|| ApiError::Invalid("That access policy no longer exists".into()))?;
    sqlx::query("update teams set policy_id = $2 where id = $1")
        .bind(team)
        .bind((!is_default).then_some(id))
        .execute(&mut *tx)
        .await?;
    Ok(name)
}
