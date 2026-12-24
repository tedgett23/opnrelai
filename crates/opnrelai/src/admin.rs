//! JSON API behind the web UI.
use crate::{
    access::{Member, Perm, audit},
    auth, chat,
    error::ApiError,
    keys, mcp, models, people, policies,
    pricing::{self, Price},
    providers::Kind,
    snapshot::Provider,
    sso,
    state::AppState,
    stats,
    used_by::{self, Manager, UsedBy, What},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    middleware,
    routing::{get, patch, post, put},
};
use chrono::{DateTime, Utc};
use http::{HeaderName, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json as Jsonb};
use uuid::Uuid;

pub type Result<T, E = ApiError> = std::result::Result<T, E>;

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/status", get(auth::status))
        .route("/setup", post(auth::setup))
        .route("/login", post(auth::login))
        .route("/logout", post(auth::logout))
        .route("/password", post(auth::change_password))
        .route("/account", get(sso::account))
        .route("/sso", get(sso::list).post(sso::create))
        .route("/sso/try", post(sso::try_rules))
        .route("/sso/callback", get(sso::callback))
        .route("/sso/{id}", put(sso::update).delete(sso::delete))
        .route("/sso/{id}/sample", get(sso::sample))
        .route("/sso/{id}/start", post(sso::start))
        .route("/sso/{id}/link", axum::routing::delete(sso::unlink))
        .route("/users/{id}/sso", axum::routing::delete(sso::unlink_user))
        .route("/providers", get(list_providers).post(create_provider))
        .route("/providers/{id}", patch(update_provider).delete(delete_provider))
        .route("/providers/{id}/sync", post(sync_provider))
        .route("/providers/{id}/models", get(list_models).put(set_price))
        .route("/places", get(used_by::list))
        .route("/routes", get(list_routes).post(create_route))
        .route("/routes/{id}", put(update_route).delete(delete_route))
        .route("/settings", get(get_settings).patch(update_settings))
        .route("/logs", get(stats::list_logs))
        .route("/logs/{id}", get(stats::get_log))
        .route("/stats", get(stats::overview))
        .route("/models", get(all_models))
        .route("/keys", get(keys::list).post(keys::create))
        .route("/keys/{id}", patch(keys::update).delete(keys::delete))
        .route("/keys/{id}/reveal", post(keys::reveal))
        .route("/orgs", get(people::list_orgs).post(people::create_org))
        .route("/orgs/{id}", patch(people::update_org).delete(people::delete_org))
        .route("/policies", get(policies::list).post(policies::create))
        .route("/policies/{id}", put(policies::update).delete(policies::delete))
        .route("/teams", get(people::list_teams).post(people::create_team))
        .route("/teams/{id}", patch(people::update_team).delete(people::delete_team))
        .route("/teams/{id}/members/{user}", put(people::put_team_member).delete(people::delete_team_member))
        .route("/members", get(people::list_members).post(people::add_member))
        .route("/members/{user}", patch(people::update_member).delete(people::remove_member))
        .route("/members/{user}/invite", post(people::invite_member))
        .route("/users", get(people::list_users))
        .route("/users/{id}", patch(people::update_user).delete(people::delete_user))
        .route("/users/{id}/invite", post(people::link_user))
        .route("/invites/{token}", get(people::show_invite).post(people::accept_invite))
        .route("/roles", get(people::list_roles).post(people::create_role))
        .route("/roles/{id}", put(people::update_role).delete(people::delete_role))
        .route("/audit", get(people::list_audit))
        .nest("/chats", chat::router(state.config.max_body_bytes))
        .nest("/mcp", mcp::admin::router())
        .fallback(|| async { ApiError::NotFound })
        .layer(middleware::from_fn(auth::same_origin))
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .with_state(state)
}

/// Makes a change visible on this node before the UI hears back. Other nodes are notified.
pub async fn saved(state: &AppState) {
    if let Err(e) = state.refresh().await {
        tracing::warn!("saved, but could not reload configuration yet: {e:#}");
    }
}

// ---- Providers ----

#[derive(Serialize, sqlx::FromRow)]
struct ProviderView {
    id: Uuid,
    used_by: Jsonb<UsedBy>,
    /// The org that added it. Null for a global admin.
    owner_id: Option<Uuid>,
    /// Whether the person asking may change it.
    #[sqlx(skip)]
    can_edit: bool,
    name: String,
    kind: String,
    base_url: String,
    enabled: bool,
    forward_headers: Vec<String>,
    /// Named by hand. Empty when the provider is asked.
    models: Vec<String>,
    keys: Value,
    model_count: i64,
    /// Any listed model, for the examples in the UI.
    example_model: Option<String>,
    created_at: DateTime<Utc>,
}

const PROVIDER_SELECT: &str = "select p.id, p.owner_id, p.name, p.kind, p.base_url, p.enabled, p.forward_headers, p.models, p.created_at,
    jsonb_build_object('everyone', p.everyone, 'orgs', (select coalesce(jsonb_agg(g.org_id order by g.org_id), '[]') from grants g where g.provider_id = p.id)) as used_by,
    (select coalesce(jsonb_agg(jsonb_build_object('id', k.id, 'hint', k.key_hint, 'weight', k.weight) order by k.created_at, k.id), '[]')
     from provider_keys k where k.provider_id = p.id) as keys,
    (select count(*) from provider_models m where m.provider_id = p.id and m.listed) as model_count,
    (select min(model) from provider_models m where m.provider_id = p.id and m.listed) as example_model
    from providers p where $1::uuid is null or p.id = $1 order by p.created_at, p.id";

impl ProviderView {
    /// As this person may see it.
    fn shown(mut self, m: &Manager) -> Option<Self> {
        self.can_edit = m.edits(self.owner_id, &self.used_by);
        if !self.can_edit {
            self.base_url.clear();
            self.forward_headers.clear();
            self.keys = json!([]);
        }
        let sees = m.sees(self.owner_id, &self.used_by);
        m.narrow(&mut self.used_by);
        sees.then_some(self)
    }
}

async fn provider(state: &AppState, id: Uuid) -> Result<ProviderView> {
    Ok(sqlx::query_as(PROVIDER_SELECT).bind(id).fetch_one(&state.db).await?)
}

/// The same, but only for those who may change it.
async fn own_provider(state: &AppState, m: &Manager, id: Uuid) -> Result<ProviderView> {
    let p = provider(state, id).await?;
    m.need_edit(p.owner_id, &p.used_by)?;
    Ok(p)
}

async fn shown_provider(state: &AppState, m: &Manager, id: Uuid) -> Result<ProviderView> {
    provider(state, id).await?.shown(m).ok_or(ApiError::NotFound)
}

async fn list_providers(State(state): State<AppState>, m: Manager) -> Result<Json<Vec<ProviderView>>> {
    let all: Vec<ProviderView> = sqlx::query_as(PROVIDER_SELECT).bind(None::<Uuid>).fetch_all(&state.db).await?;
    Ok(Json(all.into_iter().filter_map(|p| p.shown(&m)).collect()))
}

/// A stored key has an `id`; a new one has a `key`.
#[derive(Deserialize)]
struct KeyEdit {
    id: Option<Uuid>,
    #[serde(default)]
    key: String,
    #[serde(default = "one")]
    weight: i32,
}

fn one() -> i32 {
    1
}

fn check_weight(w: i32) -> Result<()> {
    if (1..=1000).contains(&w) { Ok(()) } else { Err(ApiError::Invalid("Weights go from 1 to 1000".into())) }
}

fn check_keys(keys: &[KeyEdit]) -> Result<()> {
    for k in keys {
        check_weight(k.weight)?;
        if k.id.is_none() && check_api_key(&k.key)?.is_none() {
            return Err(ApiError::Invalid("Enter the API key, or remove the empty row".into()));
        }
    }
    Ok(())
}

fn check_models(kind: Kind, names: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for n in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
        if n.len() > 500 {
            return Err(ApiError::Invalid("That model name is too long".into()));
        }
        if !out.iter().any(|o| o == n) {
            out.push(n.into());
        }
    }
    if kind == Kind::Azure && out.is_empty() {
        return Err(ApiError::Invalid("Enter your deployments, as Azure does not list them".into()));
    }
    Ok(out)
}

/// Makes the provider's keys match the list exactly.
async fn save_keys(tx: &mut PgConnection, state: &AppState, provider: Uuid, keys: &[KeyEdit]) -> Result<()> {
    let kept: Vec<Uuid> = keys.iter().filter_map(|k| k.id).collect();
    sqlx::query("delete from provider_keys where provider_id = $1 and id <> all($2)")
        .bind(provider)
        .bind(&kept)
        .execute(&mut *tx)
        .await?;
    for k in keys {
        if let Some(id) = k.id {
            sqlx::query("update provider_keys set weight = $3 where id = $1 and provider_id = $2")
                .bind(id)
                .bind(provider)
                .bind(k.weight)
                .execute(&mut *tx)
                .await?;
        } else if let Some(key) = check_api_key(&k.key)? {
            let id = Uuid::now_v7();
            sqlx::query(
                "insert into provider_keys (id, provider_id, key_enc, key_hint, weight) values ($1, $2, $3, $4, $5)",
            )
            .bind(id)
            .bind(provider)
            .bind(state.vault.seal(key.as_bytes(), id.as_bytes()))
            .bind(hint(key))
            .bind(k.weight)
            .execute(&mut *tx)
            .await?;
        }
    }
    Ok(())
}

/// Enough to tell keys apart, and nothing at all for short ones.
fn hint(key: &str) -> String {
    if key.len() >= 20 { format!("…{}", &key[key.len() - 4..]) } else { "…".into() }
}

#[derive(Deserialize)]
struct NewProvider {
    /// Everyone when left out.
    used_by: Option<UsedBy>,
    name: String,
    kind: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    keys: Vec<KeyEdit>,
    #[serde(default)]
    models: Vec<String>,
    #[serde(default)]
    forward_headers: Vec<String>,
    #[serde(default)]
    acknowledge_sensitive: bool,
}

async fn create_provider(
    State(state): State<AppState>,
    m: Manager,
    Json(req): Json<NewProvider>,
) -> Result<(StatusCode, Json<Value>)> {
    let name = provider_name(&req.name)?;
    let kind = Kind::parse(&req.kind).ok_or_else(|| ApiError::Invalid("Unknown provider type".into()))?;
    let base_url = match (req.base_url.trim(), kind.default_url()) {
        ("", Some(url)) => url.into(),
        (url, _) => kind.tidy_url(check_url(url)?),
    };
    let named = check_models(kind, &req.models)?;
    let headers = check_headers(&req.forward_headers, &[], req.acknowledge_sensitive)?;
    if req.keys.iter().any(|k| k.id.is_some()) {
        return Err(ApiError::Invalid("A new provider cannot use another provider's key".into()));
    }
    check_keys(&req.keys)?;
    let used_by = m.give(req.used_by.as_ref())?;
    let id = Uuid::now_v7();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "insert into providers (id, name, kind, base_url, forward_headers, models, owner_id)
         values ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(&name)
    .bind(&req.kind)
    .bind(&base_url)
    .bind(&headers)
    .bind(&named)
    .bind(m.org())
    .execute(&mut *tx)
    .await?;
    save_keys(&mut tx, &state, id, &req.keys).await?;
    let used_by = used_by::save(&mut tx, What::Provider, id, &used_by).await?;
    used_by::check_name(&mut tx, What::Provider, id).await?;
    let details = json!({ "kind": req.kind, "base_url": base_url, "forward_headers": headers, "used_by": used_by });
    audit(&mut tx, &m.0.actor.user, m.org(), "provider.create", &name, details).await?;
    tx.commit().await?;
    // The provider is saved either way: some endpoints have no model list, and the key can be fixed later.
    let warning = models::sync(&state, id, false).await.err().map(|e| e.to_string());
    saved(&state).await;
    Ok((StatusCode::CREATED, Json(json!({ "provider": shown_provider(&state, &m, id).await?, "warning": warning }))))
}

#[derive(Deserialize)]
struct EditProvider {
    used_by: Option<UsedBy>,
    name: Option<String>,
    base_url: Option<String>,
    /// The full list; stored keys left out of it are deleted. Missing changes nothing.
    keys: Option<Vec<KeyEdit>>,
    models: Option<Vec<String>>,
    enabled: Option<bool>,
    forward_headers: Option<Vec<String>>,
    #[serde(default)]
    acknowledge_sensitive: bool,
}

async fn update_provider(
    State(state): State<AppState>,
    m: Manager,
    Path(id): Path<Uuid>,
    Json(req): Json<EditProvider>,
) -> Result<Json<ProviderView>> {
    let current = own_provider(&state, &m, id).await?;
    let name = req.name.as_deref().map(provider_name).transpose()?;
    let kind = Kind::parse(&current.kind).ok_or_else(|| ApiError::Invalid("Unknown provider type".into()))?;
    let base_url = req.base_url.as_deref().map(check_url).transpose()?.map(|u| kind.tidy_url(u));
    let named = req.models.as_deref().map(|m| check_models(kind, m)).transpose()?;
    let headers = req
        .forward_headers
        .map(|h| check_headers(&h, &current.forward_headers, req.acknowledge_sensitive))
        .transpose()?;
    check_keys(req.keys.as_deref().unwrap_or_default())?;
    let mut details = json!({});
    for (field, value) in [
        ("name", name.as_ref().map(|v| json!(v))),
        ("base_url", base_url.as_ref().map(|v| json!(v))),
        ("enabled", req.enabled.map(|v| json!(v))),
        ("models", named.as_ref().filter(|v| **v != current.models).map(|v| json!(v))),
        ("forward_headers", headers.as_ref().map(|v| json!(v))),
        // Which keys were added stays out of the audit log; that they changed does not.
        (
            "keys",
            req.keys
                .as_ref()
                .map(|k| json!({ "added": k.iter().filter(|k| k.id.is_none()).count(), "total": k.len() })),
        ),
    ] {
        if let Some(v) = value {
            details[field] = v;
        }
    }
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "update providers set name = coalesce($2, name), base_url = coalesce($3, base_url),
         enabled = coalesce($4, enabled), forward_headers = coalesce($5, forward_headers),
         models = coalesce($6, models) where id = $1",
    )
    .bind(id)
    .bind(name)
    .bind(base_url)
    .bind(req.enabled)
    .bind(headers)
    .bind(&named)
    .execute(&mut *tx)
    .await?;
    if let Some(keys) = &req.keys {
        save_keys(&mut tx, &state, id, keys).await?;
    }
    if let Some(u) = req.used_by.filter(|u| *u != current.used_by.0) {
        details["used_by"] = used_by::save(&mut tx, What::Provider, id, &m.give(Some(&u))?).await?;
    }
    used_by::check_name(&mut tx, What::Provider, id).await?;
    audit(&mut tx, &m.0.actor.user, m.org(), "provider.update", &current.name, details).await?;
    tx.commit().await?;
    if named.is_some_and(|n| n != current.models)
        && let Err(e) = models::sync(&state, id, false).await
    {
        tracing::info!("could not refresh the models of provider {}: {e:#}", current.name);
    }
    saved(&state).await;
    Ok(Json(shown_provider(&state, &m, id).await?))
}

async fn delete_provider(State(state): State<AppState>, m: Manager, Path(id): Path<Uuid>) -> Result<StatusCode> {
    own_provider(&state, &m, id).await?;
    let mut tx = state.db.begin().await?;
    let name: String =
        sqlx::query_scalar("delete from providers where id = $1 returning name").bind(id).fetch_one(&mut *tx).await?;
    audit(&mut tx, &m.0.actor.user, m.org(), "provider.delete", &name, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn sync_provider(State(state): State<AppState>, m: Manager, Path(id): Path<Uuid>) -> Result<Json<ProviderView>> {
    own_provider(&state, &m, id).await?;
    models::sync(&state, id, false).await.map_err(|e| ApiError::Invalid(e.to_string()))?;
    saved(&state).await;
    Ok(Json(shown_provider(&state, &m, id).await?))
}

#[derive(Serialize)]
struct ModelView {
    model: String,
    price: Option<Price>,
    /// `custom`, `provider` for the provider's own price, or `list` for the public price list.
    source: Option<&'static str>,
    /// The custom price beats the cost the provider reports.
    first: bool,
}

async fn list_models(State(state): State<AppState>, m: Manager, Path(id): Path<Uuid>) -> Result<Json<Vec<ModelView>>> {
    let kind = Kind::parse(&shown_provider(&state, &m, id).await?.kind);
    type Row = (String, Option<Jsonb<Price>>, Option<Jsonb<Price>>, Option<Jsonb<Price>>, bool);
    let rows: Vec<Row> = sqlx::query_as(
        "select model, custom_price, list_price, catalog_price, custom_first from provider_models
         where provider_id = $1 order by model",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    let view = |(model, custom, listed, catalog, first): Row| {
        let known = || pricing::known(kind?, &model).map(|m| m.price.clone());
        let found = custom.map(|p| ("custom", p.0)).or_else(|| listed.map(|p| ("provider", p.0)));
        let found = found.or_else(|| catalog.map(|p| p.0).or_else(known).map(|p| ("list", p)));
        let (source, price) = found.unzip();
        ModelView { model, price, source, first }
    };
    Ok(Json(rows.into_iter().map(view).collect()))
}

#[derive(Deserialize)]
struct SetPrice {
    model: String,
    /// Null goes back to the standard price.
    price: Option<Price>,
    /// Use this even when the provider reports what a request cost.
    #[serde(default)]
    first: bool,
}

async fn set_price(
    State(state): State<AppState>,
    m: Manager,
    Path(id): Path<Uuid>,
    Json(req): Json<SetPrice>,
) -> Result<StatusCode> {
    let name = own_provider(&state, &m, id).await?.name;
    let model = req.model.trim();
    if model.is_empty() || model.len() > 500 {
        return Err(ApiError::Invalid("Enter the model's name".into()));
    }
    if req.price.as_ref().is_some_and(|p| !p.valid()) {
        return Err(ApiError::Invalid("Prices must be zero or more, in USD per million tokens".into()));
    }
    let first = req.first && req.price.is_some();
    let details = json!({ "price": req.price, "first": first });
    let mut tx = state.db.begin().await?;
    audit(&mut tx, &m.0.actor.user, m.org(), "price.update", &format!("{name}/{model}"), details).await?;
    sqlx::query(
        "insert into provider_models (provider_id, model, listed, custom_price, custom_first) values ($1, $2, false, $3, $4)
         on conflict (provider_id, model) do update
            set custom_price = excluded.custom_price, custom_first = excluded.custom_first",
    )
    .bind(id)
    .bind(model)
    .bind(req.price.map(Jsonb))
    .bind(first)
    .execute(&mut *tx)
    .await?;
    sqlx::query("delete from provider_models where provider_id = $1 and not listed and custom_price is null")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

// ---- Routes ----

#[derive(Serialize, sqlx::FromRow)]
struct RouteView {
    id: Uuid,
    used_by: Jsonb<UsedBy>,
    /// The org that added it. Null for a global admin.
    owner_id: Option<Uuid>,
    /// Whether the person asking may change it.
    #[sqlx(skip)]
    can_edit: bool,
    name: String,
    targets: Value,
}

const ROUTE_SELECT: &str = "select r.id, r.owner_id, r.name, jsonb_build_object('everyone', r.everyone, 'orgs', (select coalesce(jsonb_agg(g.org_id order by g.org_id), '[]') from grants g where g.route_id = r.id)) as used_by,
    (select coalesce(jsonb_agg(jsonb_build_object(
        'provider_id', t.provider_id, 'model', t.model, 'tier', t.tier, 'weight', t.weight) order by t.tier, t.position), '[]')
    from route_targets t where t.route_id = r.id) as targets
    from routes r where $1::uuid is null or r.id = $1 order by r.name, r.id";

impl RouteView {
    /// As this person may see it. `known` are the providers they know of; None for all.
    fn shown(mut self, m: &Manager, known: Option<&[Uuid]>) -> Option<Self> {
        self.can_edit = m.edits(self.owner_id, &self.used_by);
        if let (Some(known), Some(targets)) = (known, self.targets.as_array_mut()) {
            targets.retain(|t| known.iter().any(|k| t["provider_id"] == k.to_string()));
        }
        let sees = m.sees(self.owner_id, &self.used_by);
        m.narrow(&mut self.used_by);
        sees.then_some(self)
    }
}

/// The providers someone may build routes with. None for all.
async fn known_providers(state: &AppState, m: &Manager) -> Result<Option<Vec<Uuid>>> {
    if m.org().is_none() {
        return Ok(None);
    }
    let all: Vec<ProviderView> = sqlx::query_as(PROVIDER_SELECT).bind(None::<Uuid>).fetch_all(&state.db).await?;
    Ok(Some(all.into_iter().filter(|p| m.sees(p.owner_id, &p.used_by)).map(|p| p.id).collect()))
}

async fn list_routes(State(state): State<AppState>, m: Manager) -> Result<Json<Vec<RouteView>>> {
    let known = known_providers(&state, &m).await?;
    let all: Vec<RouteView> = sqlx::query_as(ROUTE_SELECT).bind(None::<Uuid>).fetch_all(&state.db).await?;
    Ok(Json(all.into_iter().filter_map(|r| r.shown(&m, known.as_deref())).collect()))
}

async fn route(state: &AppState, id: Uuid) -> Result<RouteView> {
    Ok(sqlx::query_as(ROUTE_SELECT).bind(id).fetch_one(&state.db).await?)
}

async fn own_route(state: &AppState, m: &Manager, id: Uuid) -> Result<RouteView> {
    let r = route(state, id).await?;
    m.need_edit(r.owner_id, &r.used_by)?;
    Ok(r)
}

#[derive(Deserialize)]
struct RouteEdit {
    /// When left out, a new route is for everyone and an old one stays as it is.
    used_by: Option<UsedBy>,
    name: String,
    targets: Vec<TargetEdit>,
}

#[derive(Deserialize)]
struct TargetEdit {
    provider_id: Uuid,
    model: String,
    tier: i32,
    #[serde(default = "one")]
    weight: i32,
}

impl RouteEdit {
    fn describe(&self) -> Value {
        json!({ "targets": self.targets.iter().map(|t| json!([t.model, t.tier, t.weight])).collect::<Vec<_>>() })
    }

    fn check(&self, known: Option<&[Uuid]>) -> Result<()> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 200 || name.contains(char::is_whitespace) {
            return Err(ApiError::Invalid("Give the route a model name without spaces".into()));
        }
        if self.targets.is_empty() || self.targets.len() > 50 {
            return Err(ApiError::Invalid("A route needs between 1 and 50 targets".into()));
        }
        for t in &self.targets {
            if known.is_some_and(|k| !k.contains(&t.provider_id)) {
                return Err(ApiError::Invalid("One of the providers no longer exists".into()));
            }
            check_weight(t.weight)?;
            if t.model.trim().is_empty() || t.model.len() > 500 {
                return Err(ApiError::Invalid("Choose a model for every target".into()));
            }
        }
        Ok(())
    }

    async fn save_targets(&self, tx: &mut PgConnection, route: Uuid) -> Result<()> {
        sqlx::query("delete from route_targets where route_id = $1").bind(route).execute(&mut *tx).await?;
        for (i, t) in self.targets.iter().enumerate() {
            sqlx::query(
                "insert into route_targets (route_id, position, provider_id, model, tier, weight) values ($1, $2, $3, $4, $5, $6)",
            )
            .bind(route)
            .bind(i as i32)
            .bind(t.provider_id)
            .bind(t.model.trim())
            .bind(t.tier)
            .bind(t.weight)
            .execute(&mut *tx)
            .await
            .map_err(|e| match e {
                sqlx::Error::Database(d) if d.is_foreign_key_violation() => {
                    ApiError::Invalid("One of the providers no longer exists".into())
                }
                e => e.into(),
            })?;
        }
        Ok(())
    }
}

async fn create_route(
    State(state): State<AppState>,
    m: Manager,
    Json(req): Json<RouteEdit>,
) -> Result<(StatusCode, Json<RouteView>)> {
    let known = known_providers(&state, &m).await?;
    req.check(known.as_deref())?;
    let used_by = m.give(req.used_by.as_ref())?;
    let id = Uuid::now_v7();
    let mut tx = state.db.begin().await?;
    sqlx::query("insert into routes (id, name, owner_id) values ($1, $2, $3)")
        .bind(id)
        .bind(req.name.trim())
        .bind(m.org())
        .execute(&mut *tx)
        .await?;
    req.save_targets(&mut tx, id).await?;
    let mut details = req.describe();
    details["used_by"] = used_by::save(&mut tx, What::Route, id, &used_by).await?;
    used_by::check_name(&mut tx, What::Route, id).await?;
    audit(&mut tx, &m.0.actor.user, m.org(), "route.create", req.name.trim(), details).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok((StatusCode::CREATED, Json(route(&state, id).await?.shown(&m, known.as_deref()).ok_or(ApiError::NotFound)?)))
}

async fn update_route(
    State(state): State<AppState>,
    m: Manager,
    Path(id): Path<Uuid>,
    Json(req): Json<RouteEdit>,
) -> Result<Json<RouteView>> {
    own_route(&state, &m, id).await?;
    let known = known_providers(&state, &m).await?;
    req.check(known.as_deref())?;
    let mut tx = state.db.begin().await?;
    let found = sqlx::query("update routes set name = $2 where id = $1")
        .bind(id)
        .bind(req.name.trim())
        .execute(&mut *tx)
        .await?;
    if found.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    req.save_targets(&mut tx, id).await?;
    let mut details = req.describe();
    if let Some(u) = &req.used_by {
        details["used_by"] = used_by::save(&mut tx, What::Route, id, &m.give(Some(u))?).await?;
    }
    used_by::check_name(&mut tx, What::Route, id).await?;
    audit(&mut tx, &m.0.actor.user, m.org(), "route.update", req.name.trim(), details).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(Json(route(&state, id).await?.shown(&m, known.as_deref()).ok_or(ApiError::NotFound)?))
}

async fn delete_route(State(state): State<AppState>, m: Manager, Path(id): Path<Uuid>) -> Result<StatusCode> {
    own_route(&state, &m, id).await?;
    let mut tx = state.db.begin().await?;
    let name: String =
        sqlx::query_scalar("delete from routes where id = $1 returning name").bind(id).fetch_one(&mut *tx).await?;
    audit(&mut tx, &m.0.actor.user, m.org(), "route.delete", &name, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Asked {
    /// About a key that belongs to these, or to the org when neither is given.
    #[serde(default)]
    key: bool,
    team: Option<Uuid>,
    user: Option<Uuid>,
}

/// What there is to use, for the pickers in the UI. Those who decide what others may use see all that
/// the org has, and the rest what they may use themselves. With `key`, it is what that key could use.
async fn all_models(State(state): State<AppState>, m: Member, Query(q): Query<Asked>) -> Result<Json<Value>> {
    let may = |p: crate::access::Perms| [Perm::Limits, Perm::Keys].iter().any(|n| p.has(*n));
    let me = m.actor.user.id;
    let snap = state.snapshot.load_full();
    let (access, tools) = if q.key {
        let known: bool =
            sqlx::query_scalar("select $1::uuid is null or exists(select 1 from teams where id = $1 and org_id = $2)")
                .bind(q.team)
                .bind(m.org)
                .fetch_one(&state.db)
                .await?;
        let own = q.user == Some(me) && q.team.is_none_or(|t| m.actor.teams.contains_key(&t));
        if !known || !(own || may(m.perms_for(q.team))) {
            return Err(ApiError::NotFound);
        }
        let k = snap.key_for(m.org, q.team, q.user);
        (k.access, k.tools)
    } else if may(m.perms) || m.perms.has(Perm::Services) {
        Default::default()
    } else {
        snap.reach(m.org, me)
    };
    let (routes, models) = snap.models_for(m.org, &access);
    // A provider whose models are not known can still be allowed as a whole.
    let some = |p: &Provider| models.iter().any(|(n, _)| *n == p.name) || access.permits(&format!("{}/*", p.name));
    let providers: Vec<&str> = snap.providers_for(m.org).filter(|p| some(p)).map(|p| p.name.as_str()).collect();
    let (mut servers, mut names, mut about) = (vec![], vec![], serde_json::Map::new());
    for s in snap.mcp_for(m.org).filter(|s| tools.reaches(s)) {
        servers.push(s.name.as_str());
        for t in &s.tools {
            let name = format!("{}/{}", s.name, t.name);
            if tools.permits(&name) {
                about.insert(name.clone(), t.description().into());
                names.push(name);
            }
        }
    }
    let models: Vec<String> = models.iter().map(|(p, m)| format!("{p}/{m}")).collect();
    Ok(Json(
        json!({ "routes": routes, "models": models, "tools": names, "providers": providers, "servers": servers, "about": about }),
    ))
}

// ---- Settings ----

#[derive(Serialize, sqlx::FromRow)]
struct Settings {
    log_content: bool,
    log_headers: bool,
    /// Whether virtual keys can be shown again after they are made.
    show_keys: bool,
    /// For the whole install.
    log_retention_days: i32,
}

async fn get_settings(State(state): State<AppState>, m: Member) -> Result<Json<Settings>> {
    let q = "select o.log_content, o.log_headers, o.show_keys, i.log_retention_days from orgs o, instance i where o.id = $1";
    Ok(Json(sqlx::query_as(q).bind(m.org).fetch_one(&state.db).await?))
}

#[derive(Deserialize, Serialize)]
struct EditSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    log_content: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    log_headers: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    show_keys: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    log_retention_days: Option<i32>,
}

async fn update_settings(state: State<AppState>, m: Member, Json(req): Json<EditSettings>) -> Result<Json<Settings>> {
    m.need(Perm::Settings)?;
    if req.log_retention_days.is_some_and(|d| !(1..=3650).contains(&d)) {
        return Err(ApiError::Invalid("Logs can be kept for 1 to 3650 days".into()));
    }
    if req.log_retention_days.is_some() && !m.actor.user.is_admin {
        return Err(ApiError::Forbidden("Only global admins can change how long logs are kept"));
    }
    let mut tx = state.db.begin().await?;
    let name: String = sqlx::query_scalar(
        "update orgs set log_content = coalesce($1, log_content), log_headers = coalesce($2, log_headers),
         show_keys = coalesce($3, show_keys) where id = $4 returning name",
    )
    .bind(req.log_content)
    .bind(req.log_headers)
    .bind(req.show_keys)
    .bind(m.org)
    .fetch_one(&mut *tx)
    .await?;
    if req.show_keys == Some(false) {
        sqlx::query("update virtual_keys set key_enc = null where org_id = $1 and key_enc is not null")
            .bind(m.org)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("update instance set log_retention_days = coalesce($1, log_retention_days)")
        .bind(req.log_retention_days)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx, &m.actor.user, Some(m.org), "settings.update", &name, json!(req)).await?;
    tx.commit().await?;
    saved(&state).await;
    get_settings(state, m).await
}

fn provider_name(name: &str) -> Result<String> {
    let name = name.trim();
    let ok = (1..=63).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
        && name.as_bytes()[0].is_ascii_alphanumeric();
    if !ok {
        return Err(ApiError::Invalid(
            "Provider names use lowercase letters, numbers, dots, dashes and underscores".into(),
        ));
    }
    Ok(name.into())
}

pub fn check_url(raw: &str) -> Result<String> {
    let bad = || ApiError::Invalid("Enter a base URL such as https://example.com/v1".into());
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| bad())?;
    let plain =
        url.query().is_none() && url.fragment().is_none() && url.username().is_empty() && url.password().is_none();
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() || !plain {
        return Err(bad());
    }
    Ok(url.as_str().trim_end_matches('/').into())
}

fn check_api_key(raw: &str) -> Result<Option<&str>> {
    let key = raw.trim();
    if !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(ApiError::Invalid("That API key contains characters a key cannot have".into()));
    }
    Ok((!key.is_empty()).then_some(key))
}

/// Headers that belong to one connection, or that the relay sets itself.
const NEVER_FORWARDED: &[&str] = &[
    "connection",
    "content-length",
    "expect",
    "host",
    "keep-alive",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    crate::relay::KEY_HEADER,
];
const SENSITIVE: &[&str] = &["authorization", "cookie", "x-api-key", "api-key", "x-goog-api-key"];

pub fn check_headers(names: &[String], current: &[String], acknowledged: bool) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for raw in names {
        let name: HeaderName =
            raw.trim().parse().map_err(|_| ApiError::Invalid(format!("\"{raw}\" is not a valid header name")))?;
        let name = name.as_str();
        if NEVER_FORWARDED.contains(&name) {
            return Err(ApiError::Invalid(format!("{name} cannot be forwarded")));
        }
        if SENSITIVE.contains(&name) && !acknowledged && !current.iter().any(|c| c == name) {
            return Err(ApiError::Invalid(format!(
                "Forwarding {name} sends callers' credentials to this address. Confirm that you want this"
            )));
        }
        if !out.iter().any(|o| o == name) {
            out.push(name.into());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn sensitive_headers_need_confirmation_once() {
        assert!(check_headers(&h(&["Authorization"]), &[], false).is_err());
        assert_eq!(check_headers(&h(&["Authorization"]), &[], true).unwrap(), ["authorization"]);
        assert!(check_headers(&h(&["authorization"]), &h(&["authorization"]), false).is_ok());
        assert_eq!(check_headers(&h(&["X-Trace", "x-trace"]), &[], false).unwrap(), ["x-trace"]);
    }

    #[test]
    fn some_headers_are_never_forwarded() {
        for name in ["Host", "content-length", "X-OpnRelAI-Key", "bad header"] {
            assert!(check_headers(&h(&[name]), &[], true).is_err(), "{name}");
        }
    }

    #[test]
    fn urls() {
        assert_eq!(check_url(" http://10.0.0.5:8000/v1/ ").unwrap(), "http://10.0.0.5:8000/v1");
        for bad in ["", "ftp://x/v1", "https://user:pw@x/v1", "https://x/v1?a=b"] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }
}
