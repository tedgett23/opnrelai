//! Orgs, teams, people, roles, invitations and the audit log.
use crate::{
    access::{Actor, Admin, Member, Perm, Perms, audit, perms_of, role_details},
    admin::{Result, saved},
    auth, crypto,
    error::ApiError,
    keys::{LimitEdit, Owner, limits_json, present, save_limits},
    policies,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    response::Response,
};
use chrono::{DateTime, Utc};
use http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

const INVITE_DAYS: i32 = 7;

pub fn named(name: &str) -> Result<&str> {
    match name.trim() {
        "" => Err(ApiError::Invalid("Enter a name".into())),
        n if n.chars().count() > 100 => Err(ApiError::Invalid("That name is too long".into())),
        n => Ok(n),
    }
}

// ---- Orgs ----

#[derive(Serialize, sqlx::FromRow)]
pub struct OrgView {
    id: Uuid,
    name: String,
    limits: Value,
    people: i64,
    teams: i64,
    /// Spent since the first of the month.
    cost_nanos: i64,
}

const ORG_SELECT: &str = concat!(
    "select o.id, o.name, ",
    limits_json!("l.org_id = o.id and num_nonnulls(l.team_id, l.user_id, l.key_id) = 0"),
    " as limits,
        (select count(*) from org_members m where m.org_id = o.id) as people,
        (select count(*) from teams t where t.org_id = o.id) as teams,
        (select coalesce(sum(cost_nanos), 0)::bigint from request_logs r
         where r.org_id = o.id and r.ts >= date_trunc('month', now(), 'UTC')) as cost_nanos
     from orgs o where $1::uuid is null or o.id = $1 order by o.created_at, o.id"
);

pub async fn list_orgs(State(state): State<AppState>, _: Admin) -> Result<Json<Vec<OrgView>>> {
    Ok(Json(sqlx::query_as(ORG_SELECT).bind(None::<Uuid>).fetch_all(&state.db).await?))
}

#[derive(Deserialize)]
pub struct Named {
    name: String,
}

pub async fn create_org(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Json(req): Json<Named>,
) -> Result<(StatusCode, Json<Value>)> {
    let (id, name) = (Uuid::now_v7(), named(&req.name)?);
    let mut tx = state.db.begin().await?;
    sqlx::query("insert into orgs (id, name) values ($1, $2)").bind(id).bind(name).execute(&mut *tx).await?;
    audit(&mut tx, &actor.user, Some(id), "org.create", name, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

#[derive(Deserialize)]
pub struct EditOrg {
    name: Option<String>,
    limits: Option<Vec<LimitEdit>>,
}

/// An org's budget comes from the install, so its own admins cannot change this.
pub async fn update_org(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(id): Path<Uuid>,
    Json(req): Json<EditOrg>,
) -> Result<StatusCode> {
    let mut details = json!({});
    let new = req.name.as_deref().map(named).transpose()?;
    if let Some(n) = new {
        details["name"] = n.into();
    }
    let mut tx = state.db.begin().await?;
    let name: String = sqlx::query_scalar("update orgs set name = coalesce($2, name) where id = $1 returning name")
        .bind(id)
        .bind(new)
        .fetch_one(&mut *tx)
        .await?;
    if let Some(l) = &req.limits {
        save_limits(&mut tx, id, Owner::default(), l).await?;
        details["limits"] = json!(l);
    }
    audit(&mut tx, &actor.user, Some(id), "org.update", &name, details).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_org(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    let mut tx = state.db.begin().await?;
    // Two deletions at once must not remove the last two orgs.
    let orgs: Vec<Uuid> = sqlx::query_scalar("select id from orgs order by id for update").fetch_all(&mut *tx).await?;
    if orgs == [id] {
        return Err(ApiError::Invalid("This is the only organization, so it cannot be deleted".into()));
    }
    let name: String =
        sqlx::query_scalar("delete from orgs where id = $1 returning name").bind(id).fetch_one(&mut *tx).await?;
    audit(&mut tx, &actor.user, None, "org.delete", &name, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

// ---- Teams ----

#[derive(Serialize, sqlx::FromRow)]
pub struct TeamView {
    id: Uuid,
    name: String,
    /// Null for the org's default policy.
    policy_id: Option<Uuid>,
    policy: Option<String>,
    limits: Value,
    members: Value,
    keys: i64,
}

const TEAM_SELECT: &str = concat!(
    "select t.id, t.name, t.policy_id, (select p.name from policies p where p.id = t.policy_id) as policy, ",
    limits_json!("l.team_id = t.id"),
    " as limits,
        (select coalesce(jsonb_agg(jsonb_build_object('user_id', u.id, 'name', coalesce(nullif(u.name, ''), u.email),
            'role', m.role,
            'keys', (select count(*) from virtual_keys k where k.team_id = t.id and k.user_id = u.id),
            'sso', (select s.name from sso_connections s where s.id = m.sso_id)) order by lower(u.email)), '[]')
         from team_members m join users u on u.id = m.user_id where m.team_id = t.id) as members,
        (select count(*) from virtual_keys k where k.team_id = t.id) as keys
     from teams t where t.org_id = $1 and ($2::uuid is null or t.id = $2) and ($3 or t.id = any($4))
     order by lower(t.name)"
);

async fn select_teams(state: &AppState, m: &Member, id: Option<Uuid>) -> Result<Vec<TeamView>> {
    let all = [Perm::People, Perm::Limits, Perm::Keys, Perm::Logs].iter().any(|p| m.perms.has(*p));
    let mine: Vec<Uuid> = m.teams.keys().copied().collect();
    Ok(sqlx::query_as(TEAM_SELECT).bind(m.org).bind(id).bind(all).bind(mine).fetch_all(&state.db).await?)
}

async fn find_team(state: &AppState, m: &Member, id: Uuid) -> Result<TeamView> {
    select_teams(state, m, Some(id)).await?.pop().ok_or(ApiError::NotFound)
}

pub async fn list_teams(State(state): State<AppState>, m: Member) -> Result<Json<Vec<TeamView>>> {
    Ok(Json(select_teams(&state, &m, None).await?))
}

pub async fn create_team(
    State(state): State<AppState>,
    m: Member,
    Json(req): Json<Named>,
) -> Result<(StatusCode, Json<Value>)> {
    m.need(Perm::People)?;
    let (id, name) = (Uuid::now_v7(), named(&req.name)?);
    let mut tx = state.db.begin().await?;
    sqlx::query("insert into teams (id, org_id, name) values ($1, $2, $3)")
        .bind(id)
        .bind(m.org)
        .bind(name)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx, &m.actor.user, Some(m.org), "team.create", name, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

#[derive(Deserialize)]
pub struct EditTeam {
    name: Option<String>,
    /// Null for the default policy.
    #[serde(default, deserialize_with = "present")]
    policy_id: Option<Option<Uuid>>,
    limits: Option<Vec<LimitEdit>>,
}

pub async fn update_team(
    State(state): State<AppState>,
    m: Member,
    Path(id): Path<Uuid>,
    Json(req): Json<EditTeam>,
) -> Result<StatusCode> {
    let team = find_team(&state, &m, id).await?;
    // A team's policy and limits are set from above, not by the team's admins.
    if req.policy_id.is_some() || req.limits.is_some() {
        m.need(Perm::Limits)?;
    }
    if req.name.is_some() {
        m.need(Perm::People)?;
    }
    let mut details = json!({});
    let mut tx = state.db.begin().await?;
    if let Some(name) = req.name.as_deref().map(named).transpose()? {
        sqlx::query("update teams set name = $2 where id = $1").bind(id).bind(name).execute(&mut *tx).await?;
        details["name"] = name.into();
    }
    if let Some(policy) = req.policy_id {
        details["policy"] = policies::set(&mut tx, m.org, id, policy).await?.into();
    }
    if let Some(l) = &req.limits {
        save_limits(&mut tx, m.org, Owner { team: Some(id), ..Default::default() }, l).await?;
        details["limits"] = json!(l);
    }
    audit(&mut tx, &m.actor.user, Some(m.org), "team.update", &team.name, details).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_team(State(state): State<AppState>, m: Member, Path(id): Path<Uuid>) -> Result<StatusCode> {
    m.need(Perm::People)?;
    // Its keys go with it.
    m.need(Perm::Keys)?;
    let team = find_team(&state, &m, id).await?;
    // The rule would go too, and with it the access of whoever is only here because of it.
    let used: Option<String> = sqlx::query_scalar(
        "select c.name from sso_rules r join sso_connections c on c.id = r.connection_id where r.team_id = $1 limit 1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?;
    if let Some(name) = used {
        return Err(ApiError::Invalid(format!(
            "A single sign-on rule of {name} puts people in this team. A global admin has to change it first"
        )));
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("delete from teams where id = $1").bind(id).execute(&mut *tx).await?;
    audit(&mut tx, &m.actor.user, Some(m.org), "team.delete", &team.name, json!({ "keys": team.keys })).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct TeamRole {
    role: String,
}

fn check_role(role: &str) -> Result<()> {
    if matches!(role, "admin" | "member") { Ok(()) } else { Err(ApiError::Invalid("Unknown role".into())) }
}

async fn team_role(state: &AppState, team: Uuid, user: Uuid) -> Result<Option<String>> {
    Ok(sqlx::query_scalar("select role from team_members where team_id = $1 and user_id = $2")
        .bind(team)
        .bind(user)
        .fetch_optional(&state.db)
        .await?)
}

pub async fn put_team_member(
    State(state): State<AppState>,
    m: Member,
    Path((id, user)): Path<(Uuid, Uuid)>,
    Json(req): Json<TeamRole>,
) -> Result<StatusCode> {
    let team = find_team(&state, &m, id).await?;
    m.need_for(Perm::People, Some(id))?;
    check_role(&req.role)?;
    // Whether giving or taking the role, it takes the powers that come with it.
    if req.role == "admin" || team_role(&state, id, user).await?.as_deref() == Some("admin") {
        m.need_team_admin(id)?;
    }
    let member = find_member(&state, m.org, user).await?;
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "insert into team_members (org_id, team_id, user_id, role) values ($1, $2, $3, $4)
         on conflict (team_id, user_id) do update set role = excluded.role, sso_id = null",
    )
    .bind(m.org)
    .bind(id)
    .bind(user)
    .bind(&req.role)
    .execute(&mut *tx)
    .await?;
    let details = json!({ "person": member.email, "role": req.role });
    audit(&mut tx, &m.actor.user, Some(m.org), "team.member", &team.name, details).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_team_member(
    State(state): State<AppState>,
    m: Member,
    Path((id, user)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode> {
    let team = find_team(&state, &m, id).await?;
    m.need_for(Perm::People, Some(id))?;
    if team_role(&state, id, user).await?.ok_or(ApiError::NotFound)? == "admin" {
        m.need_team_admin(id)?;
    }
    let member = find_member(&state, m.org, user).await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("delete from team_members where team_id = $1 and user_id = $2")
        .bind(id)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx, &m.actor.user, Some(m.org), "team.remove", &team.name, json!({ "person": member.email })).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

// ---- People in an org ----

#[derive(Serialize, sqlx::FromRow)]
pub struct MemberView {
    user_id: Uuid,
    email: String,
    name: String,
    disabled: bool,
    /// Has no way to sign in yet.
    pending: bool,
    /// The connection that gave them this place, and may change it or take it away.
    sso: Option<String>,
    #[serde(skip)]
    is_admin: bool,
    #[serde(skip)]
    orgs: i64,
    role: String,
    role_id: Option<Uuid>,
    role_name: Option<String>,
    #[serde(skip)]
    permissions: Option<Vec<String>>,
    limits: Value,
    /// What they used of limits that their teams set for each person.
    shares: Value,
    teams: Vec<String>,
}

impl MemberView {
    fn perms(&self) -> Perms {
        perms_of(&self.role, self.permissions.as_deref())
    }
}

const MEMBER_SELECT: &str = concat!(
    "select u.id as user_id, u.email, u.name, u.disabled, u.is_admin,
        u.password_hash is null and not exists (select 1 from sso_identities i where i.user_id = u.id) as pending,
        (select s.name from sso_connections s where s.id = m.sso_id) as sso,
        (select count(*) from org_members o where o.user_id = u.id) as orgs,
        m.role, m.role_id, r.name as role_name, r.permissions, ",
    limits_json!("l.org_id = m.org_id and l.user_id = m.user_id"),
    " as limits,
        (select coalesce(jsonb_agg(jsonb_build_object('team', t.name, 'metric', l.metric, 'period', l.period, 'amount', l.amount,
            'strict', l.strict, 'per_person', true, 'used', coalesce((select u.used from limit_usage u where u.limit_id = l.id
                and u.user_id = m.user_id and u.window_start = date_trunc(l.period, now(), 'UTC')), 0))
            order by lower(t.name), l.metric, l.amount), '[]')
         from limits l join teams t on t.id = l.team_id
         join team_members tm on tm.team_id = t.id and tm.user_id = m.user_id where l.per_person and l.org_id = m.org_id) as shares,
        array(select t.name from team_members tm join teams t on t.id = tm.team_id
              where tm.org_id = m.org_id and tm.user_id = m.user_id order by lower(t.name)) as teams
     from org_members m join users u on u.id = m.user_id left join roles r on r.id = m.role_id
     where m.org_id = $1 and ($2::uuid is null or m.user_id = $2) order by lower(u.email)"
);

async fn find_member(state: &AppState, org: Uuid, user: Uuid) -> Result<MemberView> {
    Ok(sqlx::query_as(MEMBER_SELECT).bind(org).bind(user).fetch_one(&state.db).await?)
}

/// Also for team admins, who need to find people to add.
pub async fn list_members(State(state): State<AppState>, m: Member) -> Result<Json<Vec<MemberView>>> {
    if !m.perms.has(Perm::Limits) && m.teams_run().is_empty() {
        m.need(Perm::People)?;
    }
    Ok(Json(sqlx::query_as(MEMBER_SELECT).bind(m.org).bind(None::<Uuid>).fetch_all(&state.db).await?))
}

/// What a role allows, and its name if it is a custom one.
async fn role_perms(state: &AppState, role: &str, role_id: Option<Uuid>) -> Result<(Perms, Option<String>)> {
    check_role(role)?;
    let custom: Option<(String, Vec<String>)> = match role_id {
        Some(id) => Some(
            sqlx::query_as("select name, permissions from roles where id = $1")
                .bind(id)
                .fetch_optional(&state.db)
                .await?
                .ok_or_else(|| ApiError::Invalid("That role no longer exists".into()))?,
        ),
        None => None,
    };
    let (name, extra) = custom.unzip();
    Ok((perms_of(role, extra.as_deref()), name))
}

async fn invite(tx: &mut PgConnection, user: Uuid) -> Result<String> {
    let token = crypto::new_session_token();
    // A new link replaces any older one.
    sqlx::query("delete from invites where user_id = $1").bind(user).execute(&mut *tx).await?;
    sqlx::query(
        "insert into invites (token_hash, user_id, expires_at) values ($1, $2, now() + make_interval(days => $3))",
    )
    .bind(crypto::token_hash(&token).as_slice())
    .bind(user)
    .bind(INVITE_DAYS)
    .execute(&mut *tx)
    .await?;
    Ok(token)
}

#[derive(Deserialize)]
pub struct NewMember {
    email: String,
    #[serde(default)]
    name: String,
    role: String,
    role_id: Option<Uuid>,
}

/// Adds someone to the org. New people get an invitation link; those who already have an account
/// can use it straight away.
pub async fn add_member(
    State(state): State<AppState>,
    m: Member,
    Json(req): Json<NewMember>,
) -> Result<(StatusCode, Json<Value>)> {
    m.need(Perm::People)?;
    let (perms, custom) = role_perms(&state, &req.role, req.role_id).await?;
    m.need_all(perms)?;
    let email = auth::check_email(&req.email)?;
    let mut tx = state.db.begin().await?;
    let known: Option<Uuid> = sqlx::query_scalar("select id from users where lower(email) = lower($1)")
        .bind(email)
        .fetch_optional(&mut *tx)
        .await?;
    let user = known.unwrap_or_else(Uuid::now_v7);
    if known.is_none() {
        sqlx::query("insert into users (id, email, name) values ($1, $2, $3)")
            .bind(user)
            .bind(email)
            .bind(req.name.trim())
            .execute(&mut *tx)
            .await?;
    }
    let added = sqlx::query(
        "insert into org_members (org_id, user_id, role, role_id) values ($1, $2, $3, $4) on conflict do nothing",
    )
    .bind(m.org)
    .bind(user)
    .bind(&req.role)
    .bind(req.role_id)
    .execute(&mut *tx)
    .await?;
    if added.rows_affected() == 0 {
        return Err(ApiError::Conflict("They already belong to this organization".into()));
    }
    let token = if known.is_none() { Some(invite(&mut tx, user).await?) } else { None };
    audit(&mut tx, &m.actor.user, Some(m.org), "person.add", email, role_details(&req.role, custom.as_deref())).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok((StatusCode::CREATED, Json(json!({ "user_id": user, "invite": token }))))
}

#[derive(Deserialize)]
pub struct EditMember {
    role: Option<String>,
    /// Goes with `role`; leaving it out clears it.
    role_id: Option<Uuid>,
    limits: Option<Vec<LimitEdit>>,
}

pub async fn update_member(
    State(state): State<AppState>,
    m: Member,
    Path(user): Path<Uuid>,
    Json(req): Json<EditMember>,
) -> Result<StatusCode> {
    let member = find_member(&state, m.org, user).await.map_err(|e| hide(&m, e))?;
    let mut details = json!({});
    if let Some(l) = &req.limits {
        m.need(Perm::Limits)?;
        details["limits"] = json!(l);
    }
    if let Some(role) = &req.role {
        m.need(Perm::People)?;
        m.need_all(member.perms())?;
        let (perms, custom) = role_perms(&state, role, req.role_id).await?;
        m.need_all(perms)?;
        let now = role_details(role, custom.as_deref());
        details.as_object_mut().unwrap().extend(now.as_object().unwrap().clone());
        details["role_before"] = member.role_name.as_deref().unwrap_or(&member.role).into();
    }
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "update org_members set role = coalesce($3, role), role_id = case when $3 is null then role_id else $4 end,
         sso_id = case when $3 is null then sso_id end where org_id = $1 and user_id = $2",
    )
    .bind(m.org)
    .bind(user)
    .bind(&req.role)
    .bind(req.role_id)
    .execute(&mut *tx)
    .await?;
    if let Some(l) = &req.limits {
        save_limits(&mut tx, m.org, Owner { user: Some(user), ..Default::default() }, l).await?;
    }
    audit(&mut tx, &m.actor.user, Some(m.org), "person.update", &member.email, details).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether someone exists is not for everyone to find out.
fn hide(m: &Member, e: ApiError) -> ApiError {
    m.need(Perm::People).err().unwrap_or(e)
}

pub async fn remove_member(State(state): State<AppState>, m: Member, Path(user): Path<Uuid>) -> Result<StatusCode> {
    m.need(Perm::People)?;
    let member = find_member(&state, m.org, user).await?;
    m.need_all(member.perms())?;
    let mut tx = state.db.begin().await?;
    sqlx::query("delete from org_members where org_id = $1 and user_id = $2")
        .bind(m.org)
        .bind(user)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx, &m.actor.user, Some(m.org), "person.remove", &member.email, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

/// A fresh link for someone who has not used theirs. Anyone with an account, or with a place in
/// another org, is out of reach here: the link lets its holder become that person.
pub async fn invite_member(State(state): State<AppState>, m: Member, Path(user): Path<Uuid>) -> Result<Json<Value>> {
    m.need(Perm::People)?;
    let member = find_member(&state, m.org, user).await?;
    m.need_all(member.perms())?;
    if !m.actor.user.is_admin && (!member.pending || member.is_admin || member.orgs > 1) {
        return Err(ApiError::Forbidden("Ask a global admin for this link"));
    }
    make_link(&state, &m.actor, Some(m.org), user, &member.email).await
}

async fn make_link(state: &AppState, actor: &Actor, org: Option<Uuid>, user: Uuid, email: &str) -> Result<Json<Value>> {
    let mut tx = state.db.begin().await?;
    let token = invite(&mut tx, user).await?;
    audit(&mut tx, &actor.user, org, "person.link", email, json!({})).await?;
    tx.commit().await?;
    Ok(Json(json!({ "invite": token })))
}

// ---- Everyone in the install ----

#[derive(Serialize, sqlx::FromRow)]
pub struct UserView {
    id: Uuid,
    email: String,
    name: String,
    is_admin: bool,
    disabled: bool,
    pending: bool,
    orgs: Vec<String>,
    /// What they sign in with, besides a password.
    sso: Vec<String>,
    /// The connection that made them a global admin. Null when done by hand.
    admin_sso: Option<String>,
}

const USER_SELECT: &str = "select u.id, u.email, u.name, u.is_admin, u.disabled,
        (select c.name from sso_connections c where c.id = u.admin_sso_id) as admin_sso,
        u.password_hash is null and not exists (select 1 from sso_identities i where i.user_id = u.id) as pending,
        array(select c.name from sso_identities i join sso_connections c on c.id = i.connection_id where i.user_id = u.id order by c.created_at) as sso,
        array(select o.name from org_members m join orgs o on o.id = m.org_id where m.user_id = u.id order by lower(o.name)) as orgs
     from users u where $1::uuid is null or u.id = $1 order by lower(u.email)";

pub async fn list_users(State(state): State<AppState>, _: Admin) -> Result<Json<Vec<UserView>>> {
    Ok(Json(sqlx::query_as(USER_SELECT).bind(None::<Uuid>).fetch_all(&state.db).await?))
}

async fn find_user(state: &AppState, id: Uuid) -> Result<UserView> {
    Ok(sqlx::query_as(USER_SELECT).bind(id).fetch_one(&state.db).await?)
}

#[derive(Deserialize)]
pub struct EditUser {
    is_admin: Option<bool>,
    disabled: Option<bool>,
}

fn not_self(actor: &Actor, id: Uuid) -> Result<()> {
    if actor.user.id == id {
        // This also means an install can never lose its last administrator.
        return Err(ApiError::Invalid("Ask another administrator to do this to your own account".into()));
    }
    Ok(())
}

/// Two administrators demoting each other at the same moment would leave none.
async fn keep_an_admin(tx: &mut PgConnection) -> Result<()> {
    let left: Vec<Uuid> =
        sqlx::query_scalar("select id from users where is_admin and not disabled order by id for update")
            .fetch_all(tx)
            .await?;
    if left.is_empty() {
        return Err(ApiError::Conflict("That would leave the install without an administrator".into()));
    }
    Ok(())
}

pub async fn update_user(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(id): Path<Uuid>,
    Json(req): Json<EditUser>,
) -> Result<StatusCode> {
    not_self(&actor, id)?;
    let user = find_user(&state, id).await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("lock table users in share row exclusive mode").execute(&mut *tx).await?;
    sqlx::query(
        "update users set is_admin = coalesce($2, is_admin), disabled = coalesce($3, disabled),
         admin_sso_id = case when $2 is null then admin_sso_id end where id = $1",
    )
    .bind(id)
    .bind(req.is_admin)
    .bind(req.disabled)
    .execute(&mut *tx)
    .await?;
    keep_an_admin(&mut tx).await?;
    let mut details = json!({});
    for (name, v) in [("is_admin", req.is_admin), ("disabled", req.disabled)] {
        if let Some(v) = v {
            details[name] = v.into();
        }
    }
    audit(&mut tx, &actor.user, None, "user.update", &user.email, details).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_user(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    not_self(&actor, id)?;
    let user = find_user(&state, id).await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("lock table users in share row exclusive mode").execute(&mut *tx).await?;
    sqlx::query("delete from users where id = $1").bind(id).execute(&mut *tx).await?;
    keep_an_admin(&mut tx).await?;
    audit(&mut tx, &actor.user, None, "user.delete", &user.email, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn link_user(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>> {
    let user = find_user(&state, id).await?;
    make_link(&state, &actor, None, id, &user.email).await
}

// ---- Invitation links ----

const INVITED: &str = "select u.id, u.email, u.name, u.is_admin from invites i join users u on u.id = i.user_id
    where i.token_hash = $1 and i.expires_at > now() and not u.disabled";

fn bad_link() -> ApiError {
    ApiError::Invalid("This link has been used or has expired. Ask for a new one".into())
}

pub async fn show_invite(State(state): State<AppState>, Path(token): Path<String>) -> Result<Json<Value>> {
    let user: Option<auth::User> =
        sqlx::query_as(INVITED).bind(crypto::token_hash(&token).as_slice()).fetch_optional(&state.db).await?;
    Ok(Json(json!({ "email": user.ok_or_else(bad_link)?.email })))
}

#[derive(Deserialize)]
pub struct AcceptInvite {
    password: String,
}

pub async fn accept_invite(
    State(state): State<AppState>,
    Path(token): Path<String>,
    Json(req): Json<AcceptInvite>,
) -> Result<Response> {
    auth::check_password(&req.password)?;
    let hash = crypto::token_hash(&token);
    let user: Option<auth::User> = sqlx::query_as(INVITED).bind(hash.as_slice()).fetch_optional(&state.db).await?;
    let user = user.ok_or_else(bad_link)?;
    let password = crypto::hash_password(req.password).await?;
    let mut tx = state.db.begin().await?;
    // Only one of two people opening the link at once can win.
    let used = sqlx::query("delete from invites where token_hash = $1").bind(hash.as_slice()).execute(&mut *tx).await?;
    if used.rows_affected() == 0 {
        return Err(bad_link());
    }
    auth::replace_password(&mut tx, user.id, &password).await?;
    audit(&mut tx, &user, None, "user.password", &user.email, json!({ "link": true })).await?;
    tx.commit().await?;
    auth::sign_in(&state, user).await
}

// ---- Roles ----

#[derive(Serialize, sqlx::FromRow)]
pub struct RoleView {
    id: Uuid,
    name: String,
    permissions: Vec<String>,
    people: i64,
}

pub async fn list_roles(State(state): State<AppState>, _: Member) -> Result<Json<Vec<RoleView>>> {
    let q = "select r.id, r.name, r.permissions, (select count(*) from org_members m where m.role_id = r.id) as people
        from roles r order by lower(r.name)";
    Ok(Json(sqlx::query_as(q).fetch_all(&state.db).await?))
}

#[derive(Deserialize)]
pub struct EditRole {
    name: String,
    permissions: Vec<Perm>,
}

async fn save_role(state: &AppState, actor: &Actor, id: Uuid, req: EditRole, action: &str) -> Result<()> {
    let name = named(&req.name)?;
    let permissions = json!(req.permissions.iter().copied().collect::<Perms>().list());
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "insert into roles (id, name, permissions) values ($1, $2, array(select jsonb_array_elements_text($3)))
         on conflict (id) do update set name = excluded.name, permissions = excluded.permissions",
    )
    .bind(id)
    .bind(name)
    .bind(&permissions)
    .execute(&mut *tx)
    .await?;
    audit(&mut tx, &actor.user, None, action, name, json!({ "permissions": permissions })).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn create_role(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Json(req): Json<EditRole>,
) -> Result<(StatusCode, Json<Value>)> {
    let id = Uuid::now_v7();
    save_role(&state, &actor, id, req, "role.create").await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

pub async fn update_role(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(id): Path<Uuid>,
    Json(req): Json<EditRole>,
) -> Result<StatusCode> {
    sqlx::query("select 1 from roles where id = $1").bind(id).fetch_one(&state.db).await?;
    save_role(&state, &actor, id, req, "role.update").await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whoever had the role goes back to being an ordinary member.
pub async fn delete_role(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    let mut tx = state.db.begin().await?;
    let name: String =
        sqlx::query_scalar("delete from roles where id = $1 returning name").bind(id).fetch_one(&mut *tx).await?;
    audit(&mut tx, &actor.user, None, "role.delete", &name, json!({})).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- Audit log ----

#[derive(Serialize, sqlx::FromRow)]
pub struct AuditRow {
    id: Uuid,
    ts: DateTime<Utc>,
    actor: String,
    action: String,
    target: String,
    details: Value,
    /// About the whole install rather than this org.
    install: bool,
}

#[derive(Deserialize)]
pub struct AuditQuery {
    before: Option<Uuid>,
    #[serde(default)]
    q: String,
}

/// Global admins also see what was done outside any org.
pub async fn list_audit(State(state): State<AppState>, m: Member, Query(q): Query<AuditQuery>) -> Result<Json<Value>> {
    m.need(Perm::Audit)?;
    let mut rows: Vec<AuditRow> = sqlx::query_as(
        "select id, ts, actor, action, target, details, org_id is null as install from audit_log
         where (org_id = $1 or ($2 and org_id is null)) and ($3::uuid is null or id < $3)
           and ($4 = '' or strpos(lower(actor || ' ' || action || ' ' || target), lower($4)) > 0)
         order by id desc limit 51",
    )
    .bind(m.org)
    .bind(m.actor.user.is_admin)
    .bind(q.before)
    .bind(q.q.trim())
    .fetch_all(&state.db)
    .await?;
    let more = rows.len() > 50;
    rows.truncate(50);
    Ok(Json(json!({ "entries": rows, "more": more })))
}
