//! First-run setup, local login and sessions.
use crate::{
    access::{Actor, Perms, audit},
    crypto,
    error::ApiError,
    sso,
    state::AppState,
};
use axum::{
    Json,
    extract::{Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

const COOKIE: &str = "opnrelai_session";
const SESSION_DAYS: i32 = 14;

#[derive(Serialize, sqlx::FromRow, Clone)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub is_admin: bool,
}

/// Browsers label where a request came from. Anything that changes state must come from our own
/// pages, on top of the cookie being SameSite=Lax.
pub async fn same_origin(req: Request, next: Next) -> Response {
    let site = req.headers().get("sec-fetch-site").map(HeaderValue::as_bytes);
    let safe = matches!(*req.method(), Method::GET | Method::HEAD);
    if !safe && !matches!(site, None | Some(b"same-origin") | Some(b"none")) {
        return ApiError::Forbidden("Cross-site requests are not allowed").into_response();
    }
    next.run(req).await
}

pub fn read_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(name)?.strip_prefix('='))
}

pub async fn session_user(state: &AppState, headers: &HeaderMap) -> Result<Option<User>, ApiError> {
    let Some(token) = read_cookie(headers, COOKIE) else { return Ok(None) };
    Ok(sqlx::query_as(
        "select u.id, u.email, u.name, u.is_admin from sessions s join users u on u.id = s.user_id
         where s.token_hash = $1 and s.expires_at > now() and not u.disabled",
    )
    .bind(crypto::token_hash(token).as_slice())
    .fetch_optional(&state.db)
    .await?)
}

/// `hidden` keeps it from the page's own scripts.
pub fn cookie(state: &AppState, name: &str, value: &str, max_age: i64, hidden: bool) -> (header::HeaderName, String) {
    let secure = if state.config.secure_cookies { "; Secure" } else { "" };
    let hidden = if hidden { "; HttpOnly" } else { "" };
    (header::SET_COOKIE, format!("{name}={value}; Path=/{hidden}; SameSite=Lax; Max-Age={max_age}{secure}"))
}

/// Returns the cookie that signs someone in.
pub async fn new_session(state: &AppState, user: Uuid, days: i32) -> Result<(header::HeaderName, String), ApiError> {
    let token = crypto::new_session_token();
    sqlx::query(
        "insert into sessions (token_hash, user_id, expires_at) values ($1, $2, now() + make_interval(days => $3))",
    )
    .bind(crypto::token_hash(&token).as_slice())
    .bind(user)
    .bind(days)
    .execute(&state.db)
    .await?;
    Ok(cookie(state, COOKIE, &token, i64::from(days) * 86400, true))
}

pub async fn sign_in(state: &AppState, user: User) -> Result<Response, ApiError> {
    let cookie = new_session(state, user.id, SESSION_DAYS).await?;
    Ok(([cookie], Json(json!({ "user": user }))).into_response())
}

/// Tells the UI whether to show setup, login or the app.
pub async fn status(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let ready: bool = sqlx::query_scalar("select exists(select 1 from users)").fetch_one(&state.db).await?;
    let Some(user) = session_user(&state, &headers).await? else {
        let sso = sso::offered(&state).await?;
        return Ok(Json(
            json!({ "setup_done": ready, "user": null, "sso": sso, "version": env!("CARGO_PKG_VERSION") }),
        ));
    };
    let actor = Actor::load(&state, user).await?;
    let mine: Vec<Uuid> = actor.orgs.keys().copied().collect();
    let orgs: Vec<(Uuid, String)> =
        sqlx::query_as("select id, name from orgs where $1 or id = any($2) order by created_at, id")
            .bind(actor.user.is_admin)
            .bind(mine)
            .fetch_all(&state.db)
            .await?;
    let orgs: Vec<Value> = orgs
        .into_iter()
        .map(|(id, name)| {
            let perms = if actor.user.is_admin { Some(Perms::all()) } else { actor.orgs.get(&id).copied() };
            let permissions = perms.unwrap_or_default().list();
            json!({ "id": id, "name": name, "member": actor.orgs.contains_key(&id), "permissions": permissions })
        })
        .collect();
    Ok(Json(json!({
        "setup_done": ready,
        "user": actor.user,
        "orgs": orgs,
        "teams": actor.teams,
        "version": env!("CARGO_PKG_VERSION"),
    })))
}

pub fn check_password(p: &str) -> Result<(), ApiError> {
    match p.chars().count() {
        10..=1000 => Ok(()),
        0..10 => Err(ApiError::Invalid("Use a password of at least 10 characters".into())),
        _ => Err(ApiError::Invalid("That password is too long".into())),
    }
}

pub fn check_email(raw: &str) -> Result<&str, ApiError> {
    let email = raw.trim();
    let ok = (3..=254).contains(&email.len()) && email.contains('@') && !email.contains(char::is_whitespace);
    if ok { Ok(email) } else { Err(ApiError::Invalid("Enter a valid email address".into())) }
}

/// Also signs the person out everywhere.
pub async fn replace_password(tx: &mut PgConnection, user: Uuid, hash: &str) -> Result<(), ApiError> {
    sqlx::query("update users set password_hash = $2 where id = $1").bind(user).bind(hash).execute(&mut *tx).await?;
    sqlx::query("delete from sessions where user_id = $1").bind(user).execute(&mut *tx).await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct Setup {
    email: String,
    #[serde(default)]
    name: String,
    password: String,
}

pub async fn setup(State(state): State<AppState>, Json(req): Json<Setup>) -> Result<Response, ApiError> {
    let email = check_email(&req.email)?;
    check_password(&req.password)?;
    let done = || ApiError::Conflict("Setup is already finished. Sign in instead".into());
    // Checked before hashing so a finished install does no expensive work here, and again under a lock.
    if sqlx::query_scalar("select exists(select 1 from users)").fetch_one(&state.db).await? {
        return Err(done());
    }
    let hash = crypto::hash_password(req.password).await?;
    let mut tx = state.db.begin().await?;
    sqlx::query("lock table users in share row exclusive mode").execute(&mut *tx).await?;
    if sqlx::query_scalar("select exists(select 1 from users)").fetch_one(&mut *tx).await? {
        return Err(done());
    }
    let user = User { id: Uuid::now_v7(), email: email.into(), name: req.name.trim().into(), is_admin: true };
    let org = Uuid::now_v7();
    sqlx::query("insert into users (id, email, name, password_hash, is_admin) values ($1, $2, $3, $4, true)")
        .bind(user.id)
        .bind(&user.email)
        .bind(&user.name)
        .bind(hash)
        .execute(&mut *tx)
        .await?;
    sqlx::query("insert into orgs (id, name) values ($1, 'Default')").bind(org).execute(&mut *tx).await?;
    sqlx::query("insert into org_members (org_id, user_id, role) values ($1, $2, 'admin')")
        .bind(org)
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx, &user, None, "install.setup", &user.email, json!({})).await?;
    tx.commit().await?;
    sign_in(&state, user).await
}

#[derive(Deserialize)]
pub struct Login {
    email: String,
    password: String,
}

pub async fn login(State(state): State<AppState>, Json(req): Json<Login>) -> Result<Response, ApiError> {
    #[derive(sqlx::FromRow)]
    struct Row {
        #[sqlx(flatten)]
        user: User,
        password_hash: Option<String>,
    }
    let row: Option<Row> = sqlx::query_as(
        "select id, email, name, is_admin, password_hash from users where lower(email) = lower($1) and not disabled",
    )
    .bind(req.email.trim())
    .fetch_optional(&state.db)
    .await?;
    let (user, hash) = row.map_or((None, None), |r| (Some(r.user), r.password_hash));
    if req.password.len() <= 4000
        && crypto::verify_password(req.password, hash).await?
        && let Some(user) = user
    {
        return sign_in(&state, user).await;
    }
    Err(ApiError::Invalid("Wrong email or password".into()))
}

pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    if let Some(token) = read_cookie(&headers, COOKIE) {
        sqlx::query("delete from sessions where token_hash = $1")
            .bind(crypto::token_hash(token).as_slice())
            .execute(&state.db)
            .await?;
    }
    Ok(([cookie(&state, COOKIE, "", 0, true)], StatusCode::NO_CONTENT).into_response())
}

#[derive(Deserialize)]
pub struct ChangePassword {
    current: String,
    new: String,
}

pub async fn change_password(
    State(state): State<AppState>,
    Actor { user, .. }: Actor,
    Json(req): Json<ChangePassword>,
) -> Result<Response, ApiError> {
    check_password(&req.new)?;
    let hash: Option<String> =
        sqlx::query_scalar("select password_hash from users where id = $1").bind(user.id).fetch_one(&state.db).await?;
    if !crypto::verify_password(req.current, hash).await? {
        return Err(ApiError::Invalid("Your current password is wrong".into()));
    }
    let new = crypto::hash_password(req.new).await?;
    let mut tx = state.db.begin().await?;
    // The caller gets a fresh session below.
    replace_password(&mut tx, user.id, &new).await?;
    audit(&mut tx, &user, None, "user.password", &user.email, json!({})).await?;
    tx.commit().await?;
    sign_in(&state, user).await
}
