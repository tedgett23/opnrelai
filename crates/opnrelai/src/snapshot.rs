//! Everything the relay needs to serve a request, held in memory and swapped atomically.
use crate::{
    crypto::Vault,
    limits::{Limit, LimitRow, Metric},
    mcp::{Server, ServerRow, ToolRow},
    models::Thinking,
    pricing::{self, Price},
    providers::Kind,
    used_by::{Place, Shared, UsedBy, Who, closest, visible},
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use http::{HeaderName, HeaderValue};
use sqlx::{PgPool, types::Json};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use uuid::Uuid;

/// An endpoint, as seen by clients and by providers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api {
    Chat,
    Completions,
    Responses,
    /// OpenAI's way to shorten a conversation, which Codex uses.
    Compact,
    Embeddings,
    Messages,
    CountTokens,
    /// Not something a provider serves: a call of an MCP tool, which is logged like a request.
    Tool,
    /// A code mode script, which calls tools itself.
    Script,
}

impl Api {
    pub fn path(self) -> &'static str {
        match self {
            Self::Chat => "/chat/completions",
            Self::Completions => "/completions",
            Self::Responses => "/responses",
            Self::Compact => "/responses/compact",
            Self::Embeddings => "/embeddings",
            Self::Messages => "/messages",
            Self::CountTokens => "/messages/count_tokens",
            Self::Tool => "tools/call",
            Self::Script => "tools/code",
        }
    }

    /// Whether this is about MCP tools instead of a model.
    pub fn is_tool(self) -> bool {
        matches!(self, Self::Tool | Self::Script)
    }

    /// Whether clients of this API expect Anthropic's conventions.
    pub fn is_anthropic(self) -> bool {
        matches!(self, Self::Messages | Self::CountTokens)
    }
}

pub struct ProviderKey {
    pub id: Uuid,
    pub secret: HeaderValue,
    pub weight: i32,
}

pub struct Provider {
    pub id: Uuid,
    pub used_by: UsedBy,
    pub name: String,
    pub kind: Kind,
    pub base_url: String,
    pub keys: Vec<Arc<ProviderKey>>,
    pub forward_headers: Vec<HeaderName>,
    pub models: Vec<String>,
    /// Only prices that are not in the built-in catalog.
    pub prices: HashMap<String, Arc<Price>>,
    /// Models whose price beats the cost the provider reports.
    pub price_first: HashSet<String>,
    /// How many tokens models can read, where that is known.
    pub contexts: HashMap<String, i64>,
    /// How much models can be told to think, where that is known.
    pub thinking: HashMap<String, Thinking>,
}

impl Provider {
    pub fn price(&self, model: &str) -> Option<Price> {
        self.prices
            .get(model)
            .map(|p| (**p).clone())
            .or_else(|| pricing::known(self.kind, model).map(|m| m.price.clone()))
    }

    #[cfg(test)]
    pub fn empty(name: &str, kind: Kind) -> Self {
        Self {
            id: Uuid::nil(),
            used_by: UsedBy::EVERYONE,
            name: name.into(),
            kind,
            base_url: String::new(),
            keys: vec![],
            forward_headers: vec![],
            models: vec![],
            prices: HashMap::new(),
            price_first: HashSet::new(),
            contexts: HashMap::new(),
            thinking: HashMap::new(),
        }
    }
}

#[derive(Clone)]
pub struct Target {
    pub provider: Arc<Provider>,
    pub model: String,
    pub weight: i32,
}

pub struct Route {
    /// Tried in order. Targets within a tier share traffic.
    pub tiers: Vec<Vec<Target>>,
}

struct NamedRoute {
    used_by: UsedBy,
    name: String,
    route: Arc<Route>,
}

impl Shared for NamedRoute {
    fn name(&self) -> &str {
        &self.name
    }
    fn used_by(&self) -> &UsedBy {
        &self.used_by
    }
}

impl Shared for Provider {
    fn name(&self) -> &str {
        &self.name
    }
    fn used_by(&self) -> &UsedBy {
        &self.used_by
    }
}

impl Shared for Server {
    fn name(&self) -> &str {
        &self.name
    }
    fn used_by(&self) -> &UsedBy {
        &self.used_by
    }
}

/// The model lists that apply to a key, from its org down to itself. A model must pass every one,
/// so each level can only narrow what the one above allows.
#[derive(Clone, Default)]
pub struct Access(Vec<Arc<Vec<String>>>);

impl Access {
    /// `route` is the name the caller asked for, when it is a route. Allowing a route by name
    /// allows whatever it leads to.
    fn allows(&self, route: Option<&str>, provider: &str, model: &str) -> bool {
        let full = format!("{provider}/{model}");
        self.0.iter().all(|list| list.iter().any(|p| glob(p, &full) || route.is_some_and(|r| glob(p, r))))
    }

    /// Whether every list has this, for things that are not reached through routes.
    pub fn permits(&self, name: &str) -> bool {
        self.0.iter().all(|list| list.iter().any(|p| glob(p, name)))
    }

    /// The part of a route this key may use. None when that is nothing. A route does not open up
    /// providers that were not given to them, so one route can lead each org to its own provider.
    fn narrow(&self, who: &Who, name: Option<&str>, route: &Arc<Route>) -> Option<Arc<Route>> {
        let given = |t: &Target| t.provider.used_by.through(who).is_some();
        if self.0.is_empty() && route.tiers.iter().flatten().all(given) {
            return Some(route.clone());
        }
        let tiers: Vec<Vec<Target>> = route
            .tiers
            .iter()
            .map(|t| t.iter().filter(|t| given(t) && self.allows(name, &t.provider.name, &t.model)).cloned().collect())
            .collect();
        tiers.iter().any(|t| !t.is_empty()).then(|| Arc::new(Route { tiers }))
    }
}

/// Matches `*` against any run of characters, including none.
pub fn glob(pattern: &str, text: &str) -> bool {
    let Some((head, mut rest)) = pattern.split_once('*') else { return pattern == text };
    let Some(mut text) = text.strip_prefix(head) else { return false };
    while let Some((part, tail)) = rest.split_once('*') {
        let Some(at) = text.find(part) else { return false };
        text = &text[at + part.len()..];
        rest = tail;
    }
    text.ends_with(rest)
}

#[derive(Debug, PartialEq)]
pub enum NoRoute {
    Unknown,
    NotAllowed,
}

pub struct VirtualKey {
    pub id: Uuid,
    pub org_id: Uuid,
    pub team_id: Option<Uuid>,
    /// Decides what was given to it.
    pub who: Who,
    /// The owner of a personal key.
    pub user_id: Option<Uuid>,
    pub name: Arc<str>,
    pub access: Access,
    /// MCP tools, as `server/tool`.
    pub tools: Access,
    /// Every limit a request with this key must fit within.
    pub limits: Arc<[Arc<Limit>]>,
    /// The same for tool calls.
    pub tool_limits: Arc<[Arc<Limit>]>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Copy, Default)]
pub struct OrgSettings {
    pub log_content: bool,
    pub log_headers: bool,
}

/// What was set above keys, by org, team or person in an org.
#[derive(Default)]
struct Rules {
    models: HashMap<Level, Arc<Vec<String>>>,
    tools: HashMap<Level, Arc<Vec<String>>>,
    limits: HashMap<Level, Vec<Arc<Limit>>>,
    /// The teams of people in an org, as far as anything was given to those teams.
    teams: HashMap<(Uuid, Uuid), Vec<Uuid>>,
}

/// An org, team or key, or an org and a person in it.
type Level = (Uuid, Option<Uuid>);

impl Rules {
    fn apply(&self, k: KeyRow) -> VirtualKey {
        let levels = [
            Some((k.org_id, None)),
            k.team_id.map(|t| (t, None)),
            k.user_id.map(|u| (k.org_id, Some(u))),
            Some((k.id, None)),
        ];
        let access = |lists: &HashMap<Level, Arc<Vec<String>>>, own: Option<Vec<String>>| {
            let above = levels.iter().flatten().filter_map(|l| lists.get(l).cloned());
            Access(above.chain(own.map(Arc::new)).collect())
        };
        let (tool_limits, limits): (Vec<_>, Vec<_>) = levels
            .iter()
            .flatten()
            .filter_map(|l| self.limits.get(l))
            .flatten()
            .cloned()
            .partition(|l| l.metric == Metric::ToolCalls);
        // A key for a team is that team's. One without a team is as good as its owner.
        let teams = match (k.team_id, k.user_id) {
            (Some(t), _) => vec![t],
            (None, Some(u)) => self.teams.get(&(k.org_id, u)).cloned().unwrap_or_default(),
            (None, None) => vec![],
        };
        VirtualKey {
            who: Who { org: k.org_id, teams: teams.into() },
            id: k.id,
            org_id: k.org_id,
            team_id: k.team_id,
            user_id: k.user_id,
            name: k.name.into(),
            access: access(&self.models, k.models),
            tools: access(&self.tools, k.tools),
            limits: limits.into(),
            tool_limits: tool_limits.into(),
            expires_at: k.expires_at,
        }
    }
}

#[derive(Default)]
pub struct Snapshot {
    pub version: i64,
    /// Oldest first, which decides who serves a model name that several providers offer.
    pub providers: Vec<Arc<Provider>>,
    routes: Vec<NamedRoute>,
    by_name: HashMap<String, Vec<Arc<Provider>>>,
    by_model: HashMap<String, Vec<Arc<Provider>>>,
    keys: HashMap<[u8; 32], Arc<VirtualKey>>,
    /// By name.
    mcp: Vec<Arc<Server>>,
    orgs: HashMap<Uuid, OrgSettings>,
    rules: Rules,
    pub has_limits: bool,
}

#[derive(sqlx::FromRow)]
struct ProviderRow {
    id: Uuid,
    everyone: bool,
    name: String,
    kind: String,
    base_url: String,
    forward_headers: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct ProviderKeyRow {
    id: Uuid,
    provider_id: Uuid,
    key_enc: Vec<u8>,
    weight: i32,
}

#[derive(sqlx::FromRow)]
struct ModelRow {
    provider_id: Uuid,
    model: String,
    listed: bool,
    price: Option<Json<Price>>,
    custom_first: bool,
    context: Option<i64>,
    thinking: Option<Json<Thinking>>,
}

#[derive(sqlx::FromRow)]
struct TargetRow {
    route_id: Uuid,
    everyone: bool,
    name: String,
    provider_id: Uuid,
    model: String,
    tier: i32,
    weight: i32,
}

#[derive(sqlx::FromRow)]
struct KeyRow {
    id: Uuid,
    org_id: Uuid,
    team_id: Option<Uuid>,
    user_id: Option<Uuid>,
    name: String,
    models: Option<Vec<String>>,
    tools: Option<Vec<String>>,
    key_hash: Vec<u8>,
    expires_at: Option<DateTime<Utc>>,
}

pub async fn current_version(db: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("select version from config_version").fetch_one(db).await
}

fn group<T>(rows: Vec<T>, id: impl Fn(&T) -> Uuid) -> HashMap<Uuid, Vec<T>> {
    let mut out: HashMap<Uuid, Vec<T>> = HashMap::new();
    for r in rows {
        out.entry(id(&r)).or_default().push(r);
    }
    out
}

impl Snapshot {
    pub async fn load(db: &PgPool, vault: &Vault) -> Result<Self> {
        // One consistent view, so the version always matches the data it was read with.
        let mut tx = db.begin().await?;
        sqlx::query("set transaction isolation level repeatable read, read only").execute(&mut *tx).await?;
        let version = sqlx::query_scalar("select version from config_version").fetch_one(&mut *tx).await?;
        let providers: Vec<ProviderRow> = sqlx::query_as(
            "select id, everyone, name, kind, base_url, forward_headers from providers where enabled order by created_at, id",
        )
        .fetch_all(&mut *tx)
        .await?;
        let provider_keys: Vec<ProviderKeyRow> =
            sqlx::query_as("select id, provider_id, key_enc, weight from provider_keys order by created_at, id")
                .fetch_all(&mut *tx)
                .await?;
        let models: Vec<ModelRow> = sqlx::query_as(
            "select provider_id, model, listed, custom_first, coalesce(custom_price, list_price, catalog_price) as price,
                coalesce(loaded_context, context, catalog_context) as context, thinking
             from provider_models order by model",
        )
        .fetch_all(&mut *tx)
        .await?;
        let targets: Vec<TargetRow> = sqlx::query_as(
            "select r.id as route_id, r.everyone, r.name, t.provider_id, t.model, t.tier, t.weight
             from routes r join route_targets t on t.route_id = r.id order by r.name, r.id, t.tier, t.position",
        )
        .fetch_all(&mut *tx)
        .await?;
        let keys: Vec<KeyRow> = sqlx::query_as(
            "select k.id, k.org_id, k.team_id, k.user_id, k.name, k.models, k.tools, k.key_hash, k.expires_at
             from virtual_keys k left join users u on u.id = k.user_id
             where k.enabled and not coalesce(u.disabled, false)",
        )
        .fetch_all(&mut *tx)
        .await?;
        let orgs: Vec<(Uuid, bool, bool)> =
            sqlx::query_as("select id, log_content, log_headers from orgs").fetch_all(&mut *tx).await?;
        // Everyone who has a list of models or tools: orgs, teams, and people within an org.
        type Lists = (Uuid, Option<Uuid>, Option<Vec<String>>, Option<Vec<String>>);
        let lists: Vec<Lists> = sqlx::query_as(
            "select id, null::uuid, models, tools from orgs where num_nonnulls(models, tools) > 0
             union all select id, null, models, tools from teams where num_nonnulls(models, tools) > 0
             union all select org_id, user_id, models, tools from org_members where num_nonnulls(models, tools) > 0",
        )
        .fetch_all(&mut *tx)
        .await?;
        let limits: Vec<LimitRow> = sqlx::query_as(
            "select l.id, l.org_id, l.team_id, l.user_id, l.key_id, l.metric, l.period, l.amount, l.strict,
                coalesce(k.name, t.name, nullif(u.name, ''), u.email, o.name) as owner
             from limits l join orgs o on o.id = l.org_id left join teams t on t.id = l.team_id
             left join users u on u.id = l.user_id left join virtual_keys k on k.id = l.key_id",
        )
        .fetch_all(&mut *tx)
        .await?;
        let servers: Vec<ServerRow> = sqlx::query_as(
            "select id, everyone, name, url, auth, headers_enc, forward_headers, disabled_tools, version, capabilities, instructions, code_mode
             from mcp_servers where enabled order by name, id",
        )
        .fetch_all(&mut *tx)
        .await?;
        let tools: Vec<ToolRow> =
            sqlx::query_as("select server_id, definition::text as definition from mcp_tools order by name")
                .fetch_all(&mut *tx)
                .await?;
        let grants: Vec<(Uuid, Uuid, Option<Uuid>)> =
            sqlx::query_as("select coalesce(provider_id, route_id, server_id), org_id, team_id from grants")
                .fetch_all(&mut *tx)
                .await?;
        let members: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
            "select org_id, user_id, team_id from team_members where team_id in (select team_id from grants)",
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;

        let mut places: HashMap<Uuid, Vec<Place>> = HashMap::new();
        for (id, org_id, team_id) in grants {
            places.entry(id).or_default().push(Place { org_id, team_id });
        }
        let mut used_by = |id, everyone| UsedBy { everyone, places: places.remove(&id).unwrap_or_default() };
        let mut snap = Snapshot { version, ..Default::default() };
        let mut provider_keys = group(provider_keys, |k| k.provider_id);
        let mut models = group(models, |m| m.provider_id);
        let mut by_id = HashMap::new();
        for row in providers {
            let Some(kind) = Kind::parse(&row.kind) else { continue };
            let mut keys = Vec::new();
            for k in provider_keys.remove(&row.id).unwrap_or_default() {
                match vault.unseal(&k.key_enc, k.id.as_bytes()).and_then(|s| Ok(HeaderValue::from_bytes(&s)?)) {
                    Ok(mut secret) => {
                        secret.set_sensitive(true);
                        keys.push(Arc::new(ProviderKey { id: k.id, secret, weight: k.weight }));
                    }
                    Err(e) => tracing::error!("skipping a key of provider {}: {e:#}", row.name),
                }
            }
            let (mut names, mut prices) = (Vec::new(), HashMap::new());
            let (mut price_first, mut contexts, mut thinking) = (HashSet::new(), HashMap::new(), HashMap::new());
            for m in models.remove(&row.id).unwrap_or_default() {
                if let Some(Json(p)) = m.price {
                    prices.insert(m.model.clone(), Arc::new(p));
                }
                if m.custom_first {
                    price_first.insert(m.model.clone());
                }
                contexts.extend(m.context.map(|c| (m.model.clone(), c)));
                thinking.extend(m.thinking.map(|t| (m.model.clone(), t.0)));
                if m.listed {
                    names.push(m.model);
                }
            }
            let p = Arc::new(Provider {
                id: row.id,
                used_by: used_by(row.id, row.everyone),
                name: row.name,
                kind,
                base_url: row.base_url,
                keys,
                forward_headers: row.forward_headers.iter().filter_map(|h| h.parse().ok()).collect(),
                models: names,
                prices,
                price_first,
                contexts,
                thinking,
            });
            by_id.insert(p.id, p.clone());
            snap.by_name.entry(p.name.clone()).or_default().push(p.clone());
            for m in &p.models {
                snap.by_model.entry(m.clone()).or_default().push(p.clone());
            }
            snap.providers.push(p);
        }

        // Rows arrive sorted by route and tier. Targets on a disabled provider drop out here.
        for rows in targets.chunk_by(|a, b| a.route_id == b.route_id) {
            let tiers: Vec<Vec<Target>> = rows
                .chunk_by(|a, b| a.tier == b.tier)
                .map(|tier| {
                    tier.iter()
                        .filter_map(|t| {
                            let provider = by_id.get(&t.provider_id)?.clone();
                            Some(Target { provider, model: t.model.clone(), weight: t.weight })
                        })
                        .collect()
                })
                .collect();
            let route = Arc::new(Route { tiers });
            let used_by = used_by(rows[0].route_id, rows[0].everyone);
            snap.routes.push(NamedRoute { used_by, name: rows[0].name.clone(), route });
        }
        let mut tools = group(tools, |t| t.server_id);
        for row in servers {
            let tools = tools.remove(&row.id).unwrap_or_default();
            let name = row.name.clone();
            let used_by = used_by(row.id, row.everyone);
            match Server::from_row(row, used_by, tools, vault) {
                Ok(s) => snap.mcp.push(Arc::new(s)),
                Err(e) => tracing::error!("skipping the MCP server {name}: {e:#}"),
            }
        }
        let mut rules = Rules::default();
        for (id, user, models, tools) in lists {
            rules.models.extend(models.map(|m| ((id, user), Arc::new(m))));
            rules.tools.extend(tools.map(|t| ((id, user), Arc::new(t))));
        }
        for (org, user, team) in members {
            rules.teams.entry((org, user)).or_default().push(team);
        }
        snap.has_limits = !limits.is_empty();
        for row in limits {
            let owner = match row.user_id {
                Some(user) => (row.org_id, Some(user)),
                None => (row.key_id.or(row.team_id).unwrap_or(row.org_id), None),
            };
            if let Some(limit) = Limit::from_row(row) {
                rules.limits.entry(owner).or_default().push(Arc::new(limit));
            }
        }
        for mut k in keys {
            if let Ok(hash) = std::mem::take(&mut k.key_hash).try_into() {
                snap.keys.insert(hash, Arc::new(rules.apply(k)));
            }
        }
        snap.rules = rules;
        snap.orgs = orgs
            .into_iter()
            .map(|(id, log_content, log_headers)| (id, OrgSettings { log_content, log_headers }))
            .collect();
        Ok(snap)
    }

    pub fn key(&self, token: &str) -> Option<&Arc<VirtualKey>> {
        self.keys.get(&crate::crypto::token_hash(token)).filter(|k| k.expires_at.is_none_or(|t| t > Utc::now()))
    }

    /// A person without a key, on the chat page. It is as if they had a personal key with no
    /// restrictions of its own. Their id stands in for the key's.
    pub fn person(&self, org_id: Uuid, user: Uuid, name: String) -> VirtualKey {
        self.rules.apply(KeyRow {
            id: user,
            org_id,
            team_id: None,
            user_id: Some(user),
            name,
            models: None,
            tools: None,
            key_hash: vec![],
            expires_at: None,
        })
    }

    pub fn org(&self, id: Uuid) -> OrgSettings {
        self.orgs.get(&id).copied().unwrap_or_default()
    }

    /// Anyone at all in an org: what this may use, someone there may use.
    pub fn anyone_in(&self, org: Uuid) -> Who {
        let given = self.providers.iter().map(|p| &p.used_by).chain(self.routes.iter().map(|r| &r.used_by));
        let places = given.chain(self.mcp.iter().map(|s| &s.used_by)).flat_map(|u| &u.places);
        Who { org, teams: places.filter(|p| p.org_id == org).filter_map(|p| p.team_id).collect() }
    }

    pub fn mcp_for<'a>(&'a self, who: &'a Who) -> impl Iterator<Item = &'a Arc<Server>> {
        visible(&self.mcp, who)
    }

    pub fn mcp_server(&self, id: Uuid) -> Option<&Arc<Server>> {
        self.mcp.iter().find(|s| s.id == id)
    }

    /// What a key may ask for: route names, then `(provider, model)` pairs.
    pub fn models_for<'a>(&'a self, who: &'a Who, access: &Access) -> (Vec<&'a str>, Vec<(&'a str, &'a str)>) {
        let routes = visible(&self.routes, who)
            .filter(|r| access.narrow(who, Some(&r.name), &r.route).is_some())
            .map(|r| r.name.as_str())
            .collect();
        let models = visible(&self.providers, who)
            .flat_map(|p| p.models.iter().map(|m| (p.name.as_str(), m.as_str())))
            .filter(|(p, m)| access.allows(None, p, m))
            .collect();
        (routes, models)
    }

    /// Routes come first. Otherwise `provider/model` picks the provider and accepts any model
    /// name, listed or not, and a bare model name goes to the first provider that lists it.
    pub fn resolve(&self, who: &Who, access: &Access, model: &str) -> Result<Arc<Route>, NoRoute> {
        if let Some(r) = closest(self.routes.iter().filter(|r| r.name == model), who) {
            return access.narrow(who, Some(model), &r.route).ok_or(NoRoute::NotAllowed);
        }
        let prefixed = model
            .split_once('/')
            .filter(|(_, rest)| !rest.is_empty())
            .and_then(|(name, rest)| Some((pick(self.by_name.get(name), who, |_| true)?, rest)));
        // For a bare name, prefer a provider the key may use over an older one that it may not.
        let bare = || {
            let list = self.by_model.get(model);
            let found = pick(list, who, |p| access.allows(None, &p.name, model)).or_else(|| pick(list, who, |_| true));
            Some((found?, model))
        };
        let (provider, model) = prefixed.or_else(bare).ok_or(NoRoute::Unknown)?;
        let target = Target { provider: provider.clone(), model: model.into(), weight: 1 };
        access.narrow(who, None, &Arc::new(Route { tiers: vec![vec![target]] })).ok_or(NoRoute::NotAllowed)
    }
}

fn pick<'a>(
    list: Option<&'a Vec<Arc<Provider>>>,
    who: &Who,
    ok: impl Fn(&Provider) -> bool,
) -> Option<&'a Arc<Provider>> {
    closest(list?.iter().filter(|p| ok(p)), who)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        for (p, t, want) in [
            ("a/b", "a/b", true),
            ("a/b", "a/bc", false),
            ("a/*", "a/b/c", true),
            ("a/*", "ab/c", false),
            ("*", "", true),
            ("*/claude-*-5", "x/claude-opus-5", true),
            ("*/claude-*-5", "x/claude-opus-5-6", false),
            ("a*a", "a", false),
        ] {
            assert_eq!(glob(p, t), want, "{p} {t}");
        }
    }

    #[test]
    fn every_level_must_allow_a_model() {
        let level = |l: &[&str]| Arc::new(l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let target = |name: &str| Target {
            provider: Arc::new(Provider::empty(name, Kind::Custom)),
            model: "m".into(),
            weight: 1,
        };
        let who = Who::default();
        let route = Arc::new(Route { tiers: vec![vec![target("a")], vec![target("b")]] });
        let access = Access(vec![level(&["a/*", "b/*"]), level(&["b/m"])]);
        let left = access.narrow(&who, Some("fast"), &route).unwrap();
        assert_eq!((left.tiers[0].len(), left.tiers[1].len()), (0, 1));
        // Allowing the route's name at one level does not lift the other level's list.
        let access = Access(vec![level(&["fast"]), level(&["c/*"])]);
        assert!(access.narrow(&who, Some("fast"), &route).is_none());
        assert!(Access(vec![level(&["fast"])]).narrow(&who, Some("fast"), &route).is_some());
        assert!(Access(vec![level(&["fast"])]).narrow(&who, None, &route).is_none());
        assert!(Access(vec![level(&[])]).narrow(&who, Some("fast"), &route).is_none(), "an empty list allows nothing");
    }
}
