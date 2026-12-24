//! Who may do what in the admin API, and the record of what they did.
use crate::{auth, error::ApiError, state::AppState};
use axum::extract::{FromRequestParts, Query};
use http::request::Parts;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgConnection;
use std::collections::HashMap;
use uuid::Uuid;

/// What a role can allow within an org.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Perm {
    /// Manage every key, not just one's own.
    Keys,
    /// Add and remove people, and manage teams.
    People,
    /// Set access policies, and budgets and rate limits below the org.
    Limits,
    /// See usage and logs of the whole org.
    Logs,
    /// Read saved prompts and responses of the whole org.
    Content,
    /// Decide what is saved in logs.
    Settings,
    /// Read the audit log.
    Audit,
    /// Add providers, routes and MCP servers for the org.
    Services,
}

const ALL: [Perm; 8] =
    [Perm::Keys, Perm::People, Perm::Limits, Perm::Logs, Perm::Content, Perm::Settings, Perm::Audit, Perm::Services];

/// What running a team includes, for that team.
const TEAM_ADMIN: [Perm; 5] = [Perm::Keys, Perm::People, Perm::Limits, Perm::Logs, Perm::Content];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Perms(u8);

impl Perms {
    pub fn all() -> Self {
        ALL.into_iter().collect()
    }

    pub fn has(self, p: Perm) -> bool {
        self.0 & (1 << p as u8) != 0
    }

    pub fn includes(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn list(self) -> Vec<Perm> {
        ALL.into_iter().filter(|p| self.has(*p)).collect()
    }

    /// Unknown names are ignored, so a role saved by a newer version still loads.
    pub fn parse(names: &[String]) -> Self {
        names.iter().filter_map(|n| serde_json::from_value(Value::from(n.as_str())).ok()).collect()
    }
}

impl FromIterator<Perm> for Perms {
    fn from_iter<T: IntoIterator<Item = Perm>>(perms: T) -> Self {
        Self(perms.into_iter().fold(0, |all, p| all | 1 << p as u8))
    }
}

/// What a membership allows, from its role and the extra role that may come with it.
pub fn perms_of(role: &str, extra: Option<&[String]>) -> Perms {
    if role == "admin" { Perms::all() } else { extra.map(Perms::parse).unwrap_or_default() }
}

/// The signed-in person, with everything they belong to.
pub struct Actor {
    pub user: auth::User,
    pub orgs: HashMap<Uuid, Perms>,
    /// Teams they belong to, and whether they run them.
    pub teams: HashMap<Uuid, bool>,
}

impl Actor {
    pub async fn load(state: &AppState, user: auth::User) -> Result<Self, ApiError> {
        let orgs: Vec<(Uuid, String, Option<Vec<String>>)> = sqlx::query_as(
            "select m.org_id, m.role, r.permissions from org_members m left join roles r on r.id = m.role_id where m.user_id = $1",
        )
        .bind(user.id)
        .fetch_all(&state.db)
        .await?;
        let teams: Vec<(Uuid, bool)> =
            sqlx::query_as("select team_id, role = 'admin' from team_members where user_id = $1")
                .bind(user.id)
                .fetch_all(&state.db)
                .await?;
        let orgs = orgs.into_iter().map(|(org, role, extra)| (org, perms_of(&role, extra.as_deref()))).collect();
        Ok(Self { user, orgs, teams: teams.into_iter().collect() })
    }
}

impl FromRequestParts<AppState> for Actor {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let user = auth::session_user(state, &parts.headers).await?.ok_or(ApiError::Unauthenticated)?;
        Self::load(state, user).await
    }
}

/// Someone who administers the whole install.
pub struct Admin(pub Actor);

impl FromRequestParts<AppState> for Admin {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let actor = Actor::from_request_parts(parts, state).await?;
        if !actor.user.is_admin {
            return Err(ApiError::Forbidden("Only global admins can do this"));
        }
        Ok(Self(actor))
    }
}

/// The signed-in person acting within one org: the one in `?org=`, or else their first.
pub struct Member {
    pub actor: Actor,
    pub org: Uuid,
    pub perms: Perms,
}

const NOT_ALLOWED: ApiError = ApiError::Forbidden("You do not have permission to do this");

impl Member {
    pub fn need(&self, p: Perm) -> Result<(), ApiError> {
        if self.perms.has(p) { Ok(()) } else { Err(NOT_ALLOWED) }
    }

    /// For things that belong to a team, whose admins may manage them too.
    pub fn need_for(&self, p: Perm, team: Option<Uuid>) -> Result<(), ApiError> {
        if self.perms_for(team).has(p) { Ok(()) } else { Err(NOT_ALLOWED) }
    }

    pub fn perms_for(&self, team: Option<Uuid>) -> Perms {
        let runs = team.is_some_and(|t| self.actor.teams.get(&t) == Some(&true));
        if runs { Perms(self.perms.0 | TEAM_ADMIN.into_iter().collect::<Perms>().0) } else { self.perms }
    }

    /// Nobody can hand out, or take away, more than they have themselves.
    pub fn need_all(&self, wanted: Perms) -> Result<(), ApiError> {
        if self.perms.includes(wanted) { Ok(()) } else { Err(NOT_ALLOWED) }
    }

    pub fn need_team_admin(&self, team: Uuid) -> Result<(), ApiError> {
        let wanted = TEAM_ADMIN.into_iter().collect();
        if self.perms_for(Some(team)).includes(wanted) { Ok(()) } else { Err(NOT_ALLOWED) }
    }

    /// The teams of this org they are in, oldest first.
    pub async fn own_teams(&self, state: &AppState) -> Result<Vec<(Uuid, String)>, ApiError> {
        Ok(sqlx::query_as(
            "select t.id, t.name from team_members m join teams t on t.id = m.team_id
             where m.user_id = $1 and m.org_id = $2 order by t.id",
        )
        .bind(self.actor.user.id)
        .bind(self.org)
        .fetch_all(&state.db)
        .await?)
    }

    /// The team that pays for what they do for themselves. Whoever is in several has to say which, and
    /// nobody in a team can go without.
    pub async fn paying_team(&self, state: &AppState, asked: Option<Uuid>) -> Result<Option<Uuid>, ApiError> {
        let teams = self.own_teams(state).await?;
        match (asked, &teams[..]) {
            (Some(t), all) if all.iter().any(|(id, _)| *id == t) => Ok(asked),
            (Some(_), _) => Err(ApiError::Invalid("You are not in the team that should pay for this".into())),
            (None, []) => Ok(None),
            (None, [(only, _)]) => Ok(Some(*only)),
            _ => Err(ApiError::Invalid("You are in several teams. Choose which one pays for this".into())),
        }
    }

    /// Teams whose logs, usage and keys this person may see in full.
    pub fn teams_run(&self) -> Vec<Uuid> {
        self.actor.teams.iter().filter(|(_, admin)| **admin).map(|(t, _)| *t).collect()
    }
}

impl FromRequestParts<AppState> for Member {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        #[derive(Deserialize)]
        struct Org {
            org: Option<Uuid>,
        }
        let actor = Actor::from_request_parts(parts, state).await?;
        let Query(asked) =
            Query::<Org>::try_from_uri(&parts.uri).map_err(|_| ApiError::Invalid("Unknown organization".into()))?;
        let mine: Vec<Uuid> = actor.orgs.keys().copied().collect();
        let org: Option<Uuid> = sqlx::query_scalar(
            "select id from orgs where ($1::uuid is null or id = $1) and ($2 or id = any($3)) order by created_at, id limit 1",
        )
        .bind(asked.org)
        .bind(actor.user.is_admin)
        .bind(mine)
        .fetch_optional(&state.db)
        .await?;
        let org = org.ok_or(ApiError::Forbidden("You do not belong to this organization"))?;
        let perms = if actor.user.is_admin { Perms::all() } else { actor.orgs.get(&org).copied().unwrap_or_default() };
        Ok(Self { actor, org, perms })
    }
}

/// Records a change in the same transaction that makes it. `details` must never hold a secret.
pub async fn audit(
    tx: &mut PgConnection,
    actor: &auth::User,
    org: Option<Uuid>,
    action: &str,
    target: &str,
    details: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query("insert into audit_log (id, org_id, user_id, actor, action, target, details) values ($1, $2, $3, $4, $5, $6, $7)")
        .bind(Uuid::now_v7())
        .bind(org)
        .bind(actor.id)
        .bind(&actor.email)
        .bind(action)
        .bind(target)
        .bind(details)
        .execute(tx)
        .await
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions() {
        let some = Perms::parse(&["keys".into(), "logs".into(), "from-the-future".into()]);
        assert_eq!(some.list(), [Perm::Keys, Perm::Logs]);
        assert!(Perms::all().includes(some) && !some.includes(Perms::all()));
        assert_eq!(perms_of("member", None), Perms::default());
        assert_eq!(perms_of("admin", None), Perms::all());
    }
}
