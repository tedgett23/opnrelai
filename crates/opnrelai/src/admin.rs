//! JSON API behind the web UI.
use crate::{
    access::{Admin, Member, Perm, audit},
    auth,
    error::ApiError,
    keys, mcp, people,
    pricing::{self, Price},
    snapshot::Kind,
    sso,
    state::AppState,
    stats,
};
use anyhow::Context;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    middleware,
    routing::{get, patch, post, put},
};
use chrono::{DateTime, Utc};
use http::{HeaderName, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json as Jsonb};
use std::time::Duration;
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
    /// Null when every org may use it.
    org_id: Option<Uuid>,
    name: String,
    kind: String,
    base_url: String,
    enabled: bool,
    forward_headers: Vec<String>,
    keys: Value,
    model_count: i64,
    /// Any listed model, for the examples in the UI.
    example_model: Option<String>,
    created_at: DateTime<Utc>,
}

const PROVIDER_SELECT: &str = "select p.id, p.org_id, p.name, p.kind, p.base_url, p.enabled, p.forward_headers, p.created_at,
    (select coalesce(jsonb_agg(jsonb_build_object('id', k.id, 'hint', k.key_hint, 'weight', k.weight) order by k.created_at, k.id), '[]')
     from provider_keys k where k.provider_id = p.id) as keys,
    (select count(*) from provider_models m where m.provider_id = p.id and m.listed) as model_count,
    (select min(model) from provider_models m where m.provider_id = p.id and m.listed) as example_model
    from providers p where $1::uuid is null or p.id = $1 order by p.created_at, p.id";

async fn provider(state: &AppState, id: Uuid) -> Result<ProviderView> {
    Ok(sqlx::query_as(PROVIDER_SELECT).bind(id).fetch_one(&state.db).await?)
}

async fn list_providers(State(state): State<AppState>, _: Admin) -> Result<Json<Vec<ProviderView>>> {
    Ok(Json(sqlx::query_as(PROVIDER_SELECT).bind(None::<Uuid>).fetch_all(&state.db).await?))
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
    org_id: Option<Uuid>,
    name: String,
    kind: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    keys: Vec<KeyEdit>,
    #[serde(default)]
    forward_headers: Vec<String>,
    #[serde(default)]
    acknowledge_sensitive: bool,
}

async fn create_provider(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Json(req): Json<NewProvider>,
) -> Result<(StatusCode, Json<Value>)> {
    let name = provider_name(&req.name)?;
    let kind = Kind::parse(&req.kind).ok_or_else(|| ApiError::Invalid("Unknown provider type".into()))?;
    let base_url = match (req.base_url.trim(), kind.default_url()) {
        ("", Some(url)) => url.into(),
        (url, _) => check_url(url)?,
    };
    let headers = check_headers(&req.forward_headers, &[], req.acknowledge_sensitive)?;
    if req.keys.iter().any(|k| k.id.is_some()) {
        return Err(ApiError::Invalid("A new provider cannot use another provider's key".into()));
    }
    check_keys(&req.keys)?;
    let id = Uuid::now_v7();
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "insert into providers (id, org_id, name, kind, base_url, forward_headers) values ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(req.org_id)
    .bind(&name)
    .bind(&req.kind)
    .bind(&base_url)
    .bind(&headers)
    .execute(&mut *tx)
    .await?;
    save_keys(&mut tx, &state, id, &req.keys).await?;
    let details = json!({ "kind": req.kind, "base_url": base_url, "forward_headers": headers });
    audit(&mut tx, &actor.user, None, "provider.create", &name, details).await?;
    tx.commit().await?;
    // The provider is saved either way: some endpoints have no model list, and the key can be fixed later.
    let warning = sync_models(&state, id).await.err().map(|e| e.to_string());
    saved(&state).await;
    Ok((StatusCode::CREATED, Json(json!({ "provider": provider(&state, id).await?, "warning": warning }))))
}

#[derive(Deserialize)]
struct EditProvider {
    name: Option<String>,
    base_url: Option<String>,
    /// The full list; stored keys left out of it are deleted. Missing changes nothing.
    keys: Option<Vec<KeyEdit>>,
    enabled: Option<bool>,
    forward_headers: Option<Vec<String>>,
    #[serde(default)]
    acknowledge_sensitive: bool,
}

async fn update_provider(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(id): Path<Uuid>,
    Json(req): Json<EditProvider>,
) -> Result<Json<ProviderView>> {
    let current = provider(&state, id).await?;
    let name = req.name.as_deref().map(provider_name).transpose()?;
    let base_url = req.base_url.as_deref().map(check_url).transpose()?;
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
         enabled = coalesce($4, enabled), forward_headers = coalesce($5, forward_headers) where id = $1",
    )
    .bind(id)
    .bind(name)
    .bind(base_url)
    .bind(req.enabled)
    .bind(headers)
    .execute(&mut *tx)
    .await?;
    if let Some(keys) = &req.keys {
        save_keys(&mut tx, &state, id, keys).await?;
    }
    audit(&mut tx, &actor.user, None, "provider.update", &current.name, details).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(Json(provider(&state, id).await?))
}

async fn delete_provider(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(id): Path<Uuid>,
) -> Result<StatusCode> {
    let mut tx = state.db.begin().await?;
    let name: String =
        sqlx::query_scalar("delete from providers where id = $1 returning name").bind(id).fetch_one(&mut *tx).await?;
    audit(&mut tx, &actor.user, None, "provider.delete", &name, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn sync_provider(State(state): State<AppState>, _: Admin, Path(id): Path<Uuid>) -> Result<Json<ProviderView>> {
    provider(&state, id).await?;
    sync_models(&state, id).await.map_err(|e| ApiError::Invalid(e.to_string()))?;
    saved(&state).await;
    Ok(Json(provider(&state, id).await?))
}

/// OpenRouter's prices, in USD per token and written as strings.
fn listed_price(p: &Value) -> Option<Price> {
    let n = |k: &str| p[k].as_str()?.parse::<f64>().ok().map(|v| (v * 1e12).round() / 1e6);
    let price = Price {
        input: n("prompt")?,
        output: n("completion")?,
        cache_read: n("input_cache_read"),
        cache_write: n("input_cache_write"),
        cache_write_1h: n("input_cache_write_1h"),
        long: None,
    };
    // Routers that pick a model for you list -1, meaning it depends.
    price.valid().then_some(price)
}

/// Replaces the stored model list with the provider's own. Errors are worded for the UI.
async fn sync_models(state: &AppState, id: Uuid) -> anyhow::Result<()> {
    #[derive(Deserialize)]
    struct List {
        data: Vec<Model>,
    }
    #[derive(Deserialize)]
    struct Model {
        id: String,
        #[serde(default)]
        pricing: Value,
    }
    let (base, kind): (String, String) =
        sqlx::query_as("select base_url, kind from providers where id = $1").bind(id).fetch_one(&state.db).await?;
    let kind = Kind::parse(&kind).context("unknown provider type")?;
    let key: Option<(Uuid, Vec<u8>)> =
        sqlx::query_as("select id, key_enc from provider_keys where provider_id = $1 order by created_at, id limit 1")
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
    let mut url = format!("{base}/models");
    if kind == Kind::Anthropic {
        url += "?limit=1000";
    }
    let mut req = state.http.get(url).timeout(Duration::from_secs(15));
    // Not for the others: OpenRouter answers this header with a short list in Anthropic's format.
    if kind == Kind::Anthropic {
        req = req.header("anthropic-version", "2023-06-01");
    }
    if let Some((key_id, sealed)) = key {
        let (name, value) = kind.credential(&state.vault.unseal(&sealed, key_id.as_bytes())?)?;
        req = req.header(name, value);
    }
    let mut res = req.send().await.map_err(|e| {
        tracing::warn!("model list request failed: {:#}", anyhow::Error::from(e));
        anyhow::anyhow!("Could not reach the provider to list its models. Check the URL")
    })?;
    match res.status() {
        s if s.is_success() => {}
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => anyhow::bail!("The provider rejected the API key"),
        s => anyhow::bail!("The provider did not return a model list (HTTP {})", s.as_u16()),
    }
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.context("The provider's model list was cut off")? {
        body.extend_from_slice(&chunk);
        anyhow::ensure!(body.len() <= 16 * 1024 * 1024, "The provider's model list is too large");
    }
    let list: List =
        serde_json::from_slice(&body).context("The provider returned a model list in an unknown format")?;
    let prices: Vec<Option<Value>> = list
        .data
        .iter()
        .map(|m| listed_price(&m.pricing).map(|p| serde_json::to_value(p).expect("a price is valid JSON")))
        .collect();
    let models: Vec<String> = list.data.into_iter().map(|m| m.id).collect();
    let mut tx = state.db.begin().await?;
    sqlx::query("delete from provider_models where provider_id = $1 and custom_price is null and model <> all($2)")
        .bind(id)
        .bind(&models)
        .execute(&mut *tx)
        .await?;
    sqlx::query("update provider_models set listed = false where provider_id = $1 and model <> all($2)")
        .bind(id)
        .bind(&models)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "insert into provider_models (provider_id, model, list_price)
         select distinct on (m) $1, m, p from unnest($2::text[], $3::jsonb[]) as t (m, p)
         on conflict (provider_id, model) do update set listed = true, list_price = excluded.list_price",
    )
    .bind(id)
    .bind(&models)
    .bind(&prices)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Serialize)]
struct ModelView {
    model: String,
    price: Option<Price>,
    custom: bool,
}

async fn list_models(State(state): State<AppState>, _: Admin, Path(id): Path<Uuid>) -> Result<Json<Vec<ModelView>>> {
    let kind = Kind::parse(&provider(&state, id).await?.kind);
    type Row = (String, Option<Jsonb<Price>>, Option<Jsonb<Price>>);
    let rows: Vec<Row> = sqlx::query_as(
        "select model, list_price, custom_price from provider_models where provider_id = $1 order by model",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    let view = |(model, listed, custom): Row| {
        let is_custom = custom.is_some();
        let known = || pricing::known(kind?, &model).map(|m| m.price.clone());
        let price = custom.or(listed).map(|p| p.0).or_else(known);
        ModelView { model, price, custom: is_custom }
    };
    Ok(Json(rows.into_iter().map(view).collect()))
}

#[derive(Deserialize)]
struct SetPrice {
    model: String,
    /// Null goes back to the standard price.
    price: Option<Price>,
}

async fn set_price(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(id): Path<Uuid>,
    Json(req): Json<SetPrice>,
) -> Result<StatusCode> {
    let name = provider(&state, id).await?.name;
    let model = req.model.trim();
    if model.is_empty() || model.len() > 500 {
        return Err(ApiError::Invalid("Enter the model's name".into()));
    }
    if req.price.as_ref().is_some_and(|p| !p.valid()) {
        return Err(ApiError::Invalid("Prices must be zero or more, in USD per million tokens".into()));
    }
    let details = json!({ "price": req.price });
    let mut tx = state.db.begin().await?;
    audit(&mut tx, &actor.user, None, "price.update", &format!("{name}/{model}"), details).await?;
    sqlx::query(
        "insert into provider_models (provider_id, model, listed, custom_price) values ($1, $2, false, $3)
         on conflict (provider_id, model) do update set custom_price = excluded.custom_price",
    )
    .bind(id)
    .bind(model)
    .bind(req.price.map(Jsonb))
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
    org_id: Option<Uuid>,
    name: String,
    targets: Value,
}

const ROUTE_SELECT: &str = "select r.id, r.org_id, r.name, (select coalesce(jsonb_agg(jsonb_build_object(
        'provider_id', t.provider_id, 'model', t.model, 'tier', t.tier, 'weight', t.weight) order by t.tier, t.position), '[]')
    from route_targets t where t.route_id = r.id) as targets
    from routes r where $1::uuid is null or r.id = $1 order by r.name, r.id";

async fn list_routes(State(state): State<AppState>, _: Admin) -> Result<Json<Vec<RouteView>>> {
    Ok(Json(sqlx::query_as(ROUTE_SELECT).bind(None::<Uuid>).fetch_all(&state.db).await?))
}

#[derive(Deserialize)]
struct RouteEdit {
    /// Only read when creating. Null shares the route with every org.
    org_id: Option<Uuid>,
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

    fn check(&self) -> Result<()> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 200 || name.contains(char::is_whitespace) {
            return Err(ApiError::Invalid("Give the route a model name without spaces".into()));
        }
        if self.targets.is_empty() || self.targets.len() > 50 {
            return Err(ApiError::Invalid("A route needs between 1 and 50 targets".into()));
        }
        for t in &self.targets {
            check_weight(t.weight)?;
            if t.model.trim().is_empty() || t.model.len() > 500 {
                return Err(ApiError::Invalid("Choose a model for every target".into()));
            }
        }
        Ok(())
    }

    async fn save_targets(&self, tx: &mut PgConnection, route: Uuid) -> Result<()> {
        // Otherwise a route would let one org use another's provider.
        let ids: Vec<Uuid> = self.targets.iter().map(|t| t.provider_id).collect();
        let foreign: bool = sqlx::query_scalar(
            "select exists(select 1 from providers p, routes r where p.id = any($1) and r.id = $2
             and p.org_id is not null and p.org_id is distinct from r.org_id)",
        )
        .bind(ids)
        .bind(route)
        .fetch_one(&mut *tx)
        .await?;
        if foreign {
            return Err(ApiError::Invalid(
                "One of the providers belongs to a different organization than the route".into(),
            ));
        }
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
    Admin(actor): Admin,
    Json(req): Json<RouteEdit>,
) -> Result<(StatusCode, Json<RouteView>)> {
    req.check()?;
    let id = Uuid::now_v7();
    let mut tx = state.db.begin().await?;
    sqlx::query("insert into routes (id, org_id, name) values ($1, $2, $3)")
        .bind(id)
        .bind(req.org_id)
        .bind(req.name.trim())
        .execute(&mut *tx)
        .await?;
    req.save_targets(&mut tx, id).await?;
    audit(&mut tx, &actor.user, None, "route.create", req.name.trim(), req.describe()).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok((StatusCode::CREATED, Json(sqlx::query_as(ROUTE_SELECT).bind(id).fetch_one(&state.db).await?)))
}

async fn update_route(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(id): Path<Uuid>,
    Json(req): Json<RouteEdit>,
) -> Result<Json<RouteView>> {
    req.check()?;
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
    audit(&mut tx, &actor.user, None, "route.update", req.name.trim(), req.describe()).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(Json(sqlx::query_as(ROUTE_SELECT).bind(id).fetch_one(&state.db).await?))
}

async fn delete_route(State(state): State<AppState>, Admin(actor): Admin, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let mut tx = state.db.begin().await?;
    let name: String =
        sqlx::query_scalar("delete from routes where id = $1 returning name").bind(id).fetch_one(&mut *tx).await?;
    audit(&mut tx, &actor.user, None, "route.delete", &name, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Everything the org could allow someone to use, for the pickers in the UI.
async fn all_models(State(state): State<AppState>, m: Member) -> Json<Value> {
    let snap = state.snapshot.load_full();
    let (routes, models) = snap.models_for(m.org, &Default::default());
    let models: Vec<String> = models.into_iter().map(|(p, m)| format!("{p}/{m}")).collect();
    let tools: Vec<String> =
        snap.mcp_for(m.org).flat_map(|s| s.tools.iter().map(|t| format!("{}/{}", s.name, t.name))).collect();
    Json(json!({ "routes": routes, "models": models, "tools": tools }))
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
        return Err(ApiError::Forbidden("Only install administrators can change how long logs are kept"));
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
