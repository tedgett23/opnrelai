//! Who may use a provider, route or MCP server: everyone, or some orgs or teams.
use crate::{
    access::{Member, Perm},
    admin::Result,
    error::ApiError,
    state::AppState,
};
use axum::{
    Json,
    extract::{FromRequestParts, State},
};
use http::request::Parts;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgConnection, PgPool};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UsedBy {
    pub everyone: bool,
    /// Only counts when it is not for everyone. With none, nobody may use it.
    #[serde(default)]
    pub places: Vec<Place>,
}

/// An org, or one team in it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub org_id: Uuid,
    pub team_id: Option<Uuid>,
}

/// Someone asking: the org they act in, and the teams there that count for them.
#[derive(Clone, Default)]
pub struct Who {
    pub org: Uuid,
    pub teams: Arc<[Uuid]>,
}

/// How closely something was given to someone. The first is the closest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Through {
    Team,
    Org,
    Everyone,
}

impl UsedBy {
    pub const EVERYONE: Self = Self { everyone: true, places: vec![] };

    /// None when they may not use it.
    pub fn through(&self, who: &Who) -> Option<Through> {
        if self.everyone {
            return Some(Through::Everyone);
        }
        let here = self.places.iter().filter(|p| p.org_id == who.org);
        here.filter_map(|p| match p.team_id {
            None => Some(Through::Org),
            Some(t) => who.teams.contains(&t).then_some(Through::Team),
        })
        .min()
    }

    /// Without what makes no difference: teams of an org that has it as a whole, and repeats.
    fn tidy(&self) -> Self {
        let mut places = if self.everyone { vec![] } else { self.places.clone() };
        let whole: Vec<Uuid> = places.iter().filter(|p| p.team_id.is_none()).map(|p| p.org_id).collect();
        places.retain(|p| p.team_id.is_none() || !whole.contains(&p.org_id));
        places.sort();
        places.dedup();
        Self { everyone: self.everyone, places }
    }
}

/// Someone who manages these things: global admins all of them, and others what their org
/// added. What a global admin added holds secrets of theirs, so an org only gets to see
/// that it is there.
pub struct Manager(pub Member);

impl FromRequestParts<AppState> for Manager {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let m = Member::from_request_parts(parts, state).await?;
        m.need(Perm::Services)?;
        Ok(Self(m))
    }
}

impl Manager {
    fn install(&self) -> bool {
        self.0.actor.user.is_admin
    }

    /// Who owns what they add, and whose audit log it is in. None for the install.
    pub fn org(&self) -> Option<Uuid> {
        (!self.install()).then_some(self.0.org)
    }

    pub fn sees(&self, owner: Option<Uuid>, used_by: &UsedBy) -> bool {
        let org = self.0.org;
        self.install() || owner == Some(org) || used_by.everyone || used_by.places.iter().any(|p| p.org_id == org)
    }

    /// Once it is also for others, it is no longer up to the org that added it.
    pub fn edits(&self, owner: Option<Uuid>, used_by: &UsedBy) -> bool {
        self.install() || owner == Some(self.0.org) && self.within(used_by)
    }

    pub fn need_edit(&self, owner: Option<Uuid>, used_by: &UsedBy) -> Result<()> {
        match (self.edits(owner, used_by), self.sees(owner, used_by)) {
            (true, _) => Ok(()),
            (_, true) => Err(ApiError::Forbidden("Only global admins can change this")),
            _ => Err(ApiError::NotFound),
        }
    }

    fn within(&self, used_by: &UsedBy) -> bool {
        !used_by.everyone && used_by.places.iter().all(|p| p.org_id == self.0.org)
    }

    /// Who it should be for, once it is clear that they may decide that.
    pub fn give(&self, to: Option<&UsedBy>) -> Result<UsedBy> {
        match (to, self.org()) {
            (None, None) => Ok(UsedBy::EVERYONE),
            (None, Some(org_id)) => Ok(UsedBy { everyone: false, places: vec![Place { org_id, team_id: None }] }),
            (Some(u), _) if self.install() || self.within(u) => Ok(u.clone()),
            _ => Err(ApiError::Forbidden("Only global admins can share this with other organizations")),
        }
    }

    /// Leaves out other orgs, which are none of theirs to know about.
    pub fn narrow(&self, used_by: &mut UsedBy) {
        if !self.install() {
            used_by.places.retain(|p| p.org_id == self.0.org);
        }
    }
}

/// Something that is given out by name.
pub trait Shared {
    fn name(&self) -> &str;
    fn used_by(&self) -> &UsedBy;
}

impl<T: Shared> Shared for Arc<T> {
    fn name(&self) -> &str {
        (**self).name()
    }
    fn used_by(&self) -> &UsedBy {
        (**self).used_by()
    }
}

/// The one that was given most closely, and the first of those.
pub fn closest<'a, T: Shared>(all: impl Iterator<Item = &'a T>, who: &Who) -> Option<&'a T> {
    all.filter_map(|t| Some((t.used_by().through(who)?, t))).min_by_key(|(through, _)| *through).map(|(_, t)| t)
}

/// All that someone may use. Of several with the same name, only the closest.
pub fn visible<'a, T: Shared>(all: &'a [T], who: &'a Who) -> impl Iterator<Item = &'a T> {
    all.iter()
        .filter(move |t| closest(all.iter().filter(|o| o.name() == t.name()), who).is_some_and(|c| std::ptr::eq(c, *t)))
}

#[derive(Clone, Copy)]
pub enum What {
    Provider,
    Route,
    Server,
}

impl What {
    /// Its table, and its column in `grants`.
    fn sql(self) -> (&'static str, &'static str) {
        match self {
            Self::Provider => ("providers", "provider_id"),
            Self::Route => ("routes", "route_id"),
            Self::Server => ("mcp_servers", "server_id"),
        }
    }
}

/// Stores who may use it. Answers with a description for the audit log.
pub async fn save(tx: &mut PgConnection, what: What, id: Uuid, to: &UsedBy) -> Result<Value> {
    let (to, (table, column)) = (to.tidy(), what.sql());
    let sql = format!("update {table} set everyone = $2 where id = $1");
    sqlx::query(AssertSqlSafe(sql)).bind(id).bind(to.everyone).execute(&mut *tx).await?;
    let sql = format!("delete from grants where {column} = $1");
    sqlx::query(AssertSqlSafe(sql)).bind(id).execute(&mut *tx).await?;
    let (orgs, teams): (Vec<Uuid>, Vec<Option<Uuid>>) = to.places.iter().map(|p| (p.org_id, p.team_id)).unzip();
    let sql = format!(
        "insert into grants ({column}, org_id, team_id) select $1, o, t from unnest($2::uuid[], $3::uuid[]) x (o, t)"
    );
    sqlx::query(AssertSqlSafe(sql)).bind(id).bind(orgs).bind(teams).execute(&mut *tx).await?;
    if to.everyone {
        return Ok(json!("everyone"));
    }
    let sql = format!(
        "select o.name || coalesce(' / ' || t.name, '') from grants g join orgs o on o.id = g.org_id
         left join teams t on t.id = g.team_id where g.{column} = $1 order by 1"
    );
    let names: Vec<String> = sqlx::query_scalar(AssertSqlSafe(sql)).bind(id).fetch_all(&mut *tx).await?;
    Ok(json!(names))
}

/// Refuses two things of the same name that are given to the same org or team, as it would not be
/// clear which is meant. Call this last, after any change to the name or to who may use it.
pub async fn check_name(tx: &mut PgConnection, what: What, id: Uuid) -> Result<()> {
    let (table, column) = what.sql();
    // Two changes at once must see each other.
    sqlx::query("select pg_advisory_xact_lock(hashtext('opnrelai_names'))").execute(&mut *tx).await?;
    let sql = format!(
        "select exists(select 1 from {table} a join {table} b on b.name = a.name and b.id <> a.id where a.id = $1 and (
            a.everyone and b.everyone or exists(select 1 from grants x join grants y
                on y.org_id = x.org_id and y.team_id is not distinct from x.team_id
                where x.{column} = a.id and y.{column} = b.id)))"
    );
    if sqlx::query_scalar(AssertSqlSafe(sql)).bind(id).fetch_one(&mut *tx).await? {
        return Err(ApiError::Conflict("Some of the same people already have one with that name".into()));
    }
    Ok(())
}

/// Orgs and their teams, by age and name. All of them, or one.
pub async fn places(db: &PgPool, only: Option<Uuid>) -> Result<Value> {
    Ok(sqlx::query_scalar(
        "select coalesce(jsonb_agg(jsonb_build_object('id', o.id, 'name', o.name, 'teams',
            (select coalesce(jsonb_agg(jsonb_build_object('id', t.id, 'name', t.name) order by lower(t.name)), '[]')
             from teams t where t.org_id = o.id)) order by o.created_at, o.id), '[]') from orgs o
         where $1::uuid is null or o.id = $1",
    )
    .bind(only)
    .fetch_one(db)
    .await?)
}

pub async fn list(State(state): State<AppState>, m: Manager) -> Result<Json<Value>> {
    Ok(Json(places(&state.db, m.org()).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Thing(&'static str, UsedBy);
    impl Shared for Thing {
        fn name(&self) -> &str {
            self.0
        }
        fn used_by(&self) -> &UsedBy {
            &self.1
        }
    }

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }
    fn only(places: &[(u128, u128)]) -> UsedBy {
        let place = |&(org, team): &(u128, u128)| Place { org_id: id(org), team_id: (team > 0).then(|| id(team)) };
        UsedBy { everyone: false, places: places.iter().map(place).collect() }
    }
    fn who(org: u128, teams: &[u128]) -> Who {
        Who { org: id(org), teams: teams.iter().map(|t| id(*t)).collect() }
    }

    #[test]
    fn things_reach_who_they_were_given_to() {
        // All of org 1, and only team 21 of org 2.
        let u = only(&[(1, 0), (2, 21)]);
        assert_eq!(u.through(&who(1, &[])), Some(Through::Org));
        assert_eq!(u.through(&who(2, &[21, 22])), Some(Through::Team));
        assert_eq!(u.through(&who(2, &[22])), None);
        assert_eq!(u.through(&who(2, &[])), None);
        assert_eq!(u.through(&who(3, &[21])), None);
        assert_eq!(only(&[]).through(&who(1, &[])), None);
        assert_eq!(UsedBy::EVERYONE.through(&who(3, &[])), Some(Through::Everyone));
    }

    #[test]
    fn the_closest_of_a_name_wins() {
        let all = [
            Thing("x", UsedBy::EVERYONE),
            Thing("x", only(&[(1, 0)])),
            Thing("x", only(&[(1, 11)])),
            Thing("x", only(&[(1, 12)])),
            Thing("y", only(&[(2, 0)])),
        ];
        let seen = |w: Who| {
            visible(&all, &w).map(|t| all.iter().position(|a| std::ptr::eq(a, t)).unwrap()).collect::<Vec<_>>()
        };
        assert_eq!(seen(who(1, &[12, 11])), [2], "the first, when both are as close");
        assert_eq!(seen(who(1, &[])), [1]);
        assert_eq!(seen(who(2, &[])), [0, 4]);
    }

    #[test]
    fn what_makes_no_difference_is_dropped() {
        assert_eq!(only(&[(2, 21), (1, 11), (1, 0), (2, 21)]).tidy(), only(&[(1, 0), (2, 21)]));
        assert_eq!(UsedBy { everyone: true, ..only(&[(1, 0)]) }.tidy(), UsedBy::EVERYONE);
    }
}
