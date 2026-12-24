//! Signing in with an OpenID Connect provider, and the places in orgs and teams that come with it.
use crate::{
    access::{Actor, Admin, audit, role_details},
    admin::{Result, check_url, saved},
    auth::{self, User, cookie},
    crypto,
    error::ApiError,
    mcp::oauth::{Found, PATIENCE, check, fetch, post_form, secret_method, small_body, strings},
    snapshot::glob,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    response::{AppendHeaders, IntoResponse, Redirect, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use http::{HeaderMap, StatusCode, header};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, jwk::Jwk};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

const CALLBACK: &str = "/api/sso/callback";
/// Holds a sign-in that is under way, encrypted. Being a cookie ties it to the browser that started it.
const PENDING: &str = "opnrelai_sso";
/// A message for the page someone ends up on. Not in the address, where anyone could write one.
const NOTICE: &str = "opnrelai_notice";
const MINUTES: i64 = 15;
/// Shorter than after a password, because groups are only looked at when signing in.
const SESSION_DAYS: i32 = 1;
const GOOGLE: &str = "https://accounts.google.com";

// ---- Rules ----

#[derive(Clone, Debug, Serialize, Deserialize, sqlx::FromRow)]
pub struct Rule {
    group_name: String,
    /// Without one, the rule makes global admins.
    org_id: Option<Uuid>,
    /// Without one, the rule is about the org itself.
    team_id: Option<Uuid>,
    role: String,
    role_id: Option<Uuid>,
    /// Leads to a team for each group that matches, made when first needed.
    #[serde(default)]
    team_from_group: bool,
}

/// Where someone's groups say they belong.
#[derive(Debug, Default, PartialEq, Serialize)]
struct Places {
    /// A global admin.
    install: bool,
    orgs: Vec<OrgPlace>,
    teams: Vec<TeamPlace>,
    /// Teams that have to be made first.
    new_teams: Vec<NewTeam>,
    /// Org, group and the team that stands for it.
    #[serde(skip)]
    stand_for: Vec<(Uuid, String, Uuid)>,
}

impl Places {
    fn join(&mut self, r: &Rule, org_id: Uuid, team_id: Uuid) {
        if !self.teams.iter().any(|t| t.team_id == team_id) {
            self.teams.push(TeamPlace { org_id, team_id, role: r.role.clone() });
        }
    }
}

#[derive(Debug, PartialEq, Serialize)]
struct NewTeam {
    org_id: Uuid,
    name: String,
    role: String,
}

#[derive(Debug, PartialEq, Serialize, sqlx::FromRow)]
struct OrgPlace {
    org_id: Uuid,
    role: String,
    role_id: Option<Uuid>,
}

#[derive(Debug, PartialEq, Serialize, sqlx::FromRow)]
struct TeamPlace {
    org_id: Uuid,
    team_id: Uuid,
    role: String,
}

/// The teams that groups can lead to by name.
#[derive(Default)]
struct Teams {
    /// Org, group and team, from earlier sign-ins.
    known: Vec<(Uuid, String, Uuid)>,
    /// Org, name and team.
    named: Vec<(Uuid, String, Uuid)>,
}

impl Teams {
    async fn load(state: &AppState, connection: Option<Uuid>, rules: &[Rule]) -> Result<Self> {
        let orgs: Vec<Uuid> = rules.iter().filter(|r| r.team_from_group).filter_map(|r| r.org_id).collect();
        if orgs.is_empty() {
            return Ok(Self::default());
        }
        let known = sqlx::query_as("select org_id, group_name, team_id from sso_teams where connection_id = $1")
            .bind(connection)
            .fetch_all(&state.db)
            .await?;
        let named = sqlx::query_as("select org_id, name, id from teams where org_id = any($1) order by created_at, id")
            .bind(orgs)
            .fetch_all(&state.db)
            .await?;
        Ok(Self { known, named })
    }

    fn find(&self, org: Uuid, group: &str) -> Option<Uuid> {
        let known = self.known.iter().find(|(o, g, _)| *o == org && g == group);
        let named = || self.named.iter().find(|(o, n, _)| *o == org && same_name(n, group));
        known.or_else(named).map(|(_, _, team)| *team)
    }
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Whether a team can be called this.
fn can_name_team(group: &str) -> bool {
    !group.trim().is_empty() && group.chars().count() <= 100 && !group.contains(char::is_control)
}

/// The first rule that matches decides the role in each org and each team.
fn places(rules: &[Rule], groups: &[String], teams: &Teams) -> Places {
    let mut out = Places::default();
    for r in rules {
        let Some(org_id) = r.org_id else {
            // No wildcards for something this powerful.
            out.install |= groups.contains(&r.group_name);
            continue;
        };
        if r.team_from_group {
            for g in groups.iter().filter(|g| glob(&r.group_name, g) && can_name_team(g)) {
                let team = teams.find(org_id, g);
                match team {
                    Some(team_id) => out.join(r, org_id, team_id),
                    None if !out.new_teams.iter().any(|t| t.org_id == org_id && same_name(&t.name, g)) => {
                        out.new_teams.push(NewTeam { org_id, name: g.clone(), role: r.role.clone() });
                    }
                    None => {}
                }
                if let Some(team) = team {
                    out.stand_for.push((org_id, g.clone(), team));
                }
            }
        } else if r.group_name == "*" || groups.iter().any(|g| glob(&r.group_name, g)) {
            match r.team_id {
                Some(team_id) => out.join(r, org_id, team_id),
                None if !out.orgs.iter().any(|o| o.org_id == org_id) => {
                    out.orgs.push(OrgPlace { org_id, role: r.role.clone(), role_id: r.role_id });
                }
                None => {}
            }
        }
    }
    // Being in a team takes being in its org.
    let needed = out.teams.iter().map(|t| t.org_id).chain(out.new_teams.iter().map(|t| t.org_id));
    for org_id in needed.collect::<Vec<_>>() {
        if !out.orgs.iter().any(|o| o.org_id == org_id) {
            out.orgs.push(OrgPlace { org_id, role: "member".into(), role_id: None });
        }
    }
    out
}

// ---- Claims ----

/// Finds a claim by its name, or else by a path of names with dots between them.
fn claim<'a>(claims: &'a Value, path: &str) -> Option<&'a Value> {
    claims.get(path).or_else(|| path.split('.').try_fold(claims, |v, name| v.get(name))).filter(|v| !v.is_null())
}

/// Most providers send a list of names. Some send one name, or an object with names as its keys.
fn groups(claims: &Value, path: &str) -> Vec<String> {
    match claim(claims, path) {
        Some(Value::String(one)) => vec![one.clone()],
        Some(Value::Object(names)) => names.keys().cloned().collect(),
        Some(list) => strings(list),
        None => vec![],
    }
}

/// Entra ID leaves groups out when there are too many. Taking that for none would cost people their access.
fn groups_left_out(claims: &Value, path: &str) -> bool {
    claim(claims, path).is_none() && (claims["_claim_names"].get(path).is_some() || claims["hasgroups"] == true)
}

/// What a connection asks of the claims.
#[derive(Clone, Deserialize)]
struct Terms {
    issuer: String,
    groups_claim: String,
    domains: Vec<String>,
    trust_email: bool,
}

impl Terms {
    fn check_domain(&self, claims: &Value) -> Found<()> {
        if self.domains.is_empty() {
            return Ok(());
        }
        // Anyone can make a Google account with an address elsewhere. This claim names the
        // organization that manages the account.
        let domain = if self.issuer == GOOGLE {
            claims["hd"].as_str()
        } else {
            claims["email"].as_str().and_then(|e| e.rsplit_once('@')).map(|(_, d)| d)
        };
        match domain {
            Some(d) if self.domains.iter().any(|ok| ok.eq_ignore_ascii_case(d)) => Ok(()),
            _ => Err("Your email address is not from a domain that may sign in here".into()),
        }
    }

    /// The email address, if it can be relied on to say who someone is.
    fn email<'a>(&self, claims: &'a Value) -> Found<&'a str> {
        let email = claims["email"].as_str().ok_or("The provider did not send an email address")?;
        let email = auth::check_email(email).map_err(|_| "The provider sent an email address that is not valid")?;
        // Some send it as text.
        let checked = claims["email_verified"] == true || claims["email_verified"] == "true";
        if checked || self.trust_email {
            Ok(email)
        } else {
            Err("The provider does not say that it has checked your email address. An administrator can choose to trust its addresses in the single sign-on settings".into())
        }
    }
}

/// Checks everything about an ID token but its signature.
fn check_claims(c: &Value, issuer: &str, client: &str, nonce: &str, now: i64) -> Found<()> {
    const LEEWAY: f64 = 60.0;
    let now = now as f64;
    let audience = match &c["aud"] {
        Value::String(one) => vec![one.clone()],
        list => strings(list),
    };
    let problem = if c["iss"] != issuer {
        "it was issued by someone else"
    } else if !audience.iter().any(|a| a == client) || c.get("azp").is_some_and(|a| a != client) {
        "it is meant for another application"
    } else if c["exp"].as_f64().is_none_or(|t| t + LEEWAY < now) {
        "it has expired. Check that both clocks are right"
    } else if c["nbf"].as_f64().is_some_and(|t| t - LEEWAY > now) {
        "it is not valid yet. Check that both clocks are right"
    } else if c["nonce"] != nonce {
        "it belongs to another sign-in"
    } else if c["sub"].as_str().is_none_or(str::is_empty) {
        "it does not say who you are"
    } else {
        return Ok(());
    };
    Err(format!("The provider's ID token was refused: {problem}"))
}

/// Only signatures that take the provider's private key. A shared secret, or none, proves too little.
const SIGNATURES: [Algorithm; 9] = [
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::PS384,
    Algorithm::PS512,
    Algorithm::ES256,
    Algorithm::ES384,
    Algorithm::EdDSA,
];

/// Checks the signature and returns the claims.
fn open_token(token: &str, keys: &Value) -> Found<Value> {
    let unsupported = "The provider signs its ID tokens in a way that is not supported. Choose an RSA or elliptic curve signing key for this application there";
    let head = jsonwebtoken::decode_header(token).map_err(|_| unsupported)?;
    if !SIGNATURES.contains(&head.alg) {
        return Err(unsupported.into());
    }
    let mut rules = Validation::new(head.alg);
    // Claims are checked by check_claims, which can say what is wrong.
    rules.required_spec_claims.clear();
    (rules.validate_exp, rules.validate_aud) = (false, false);
    keys["keys"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|k| k["use"] != "enc" && (head.kid.is_none() || k["kid"] == json!(head.kid)))
        // One key we cannot read must not get in the way of the others.
        .filter_map(|k| DecodingKey::from_jwk(&serde_json::from_value::<Jwk>(k.clone()).ok()?).ok())
        .find_map(|k| jsonwebtoken::decode::<Value>(token, &k, &rules).ok())
        .map(|t| t.claims)
        .ok_or_else(|| "The provider's ID token was refused: its signature does not match the provider's keys".into())
}

// ---- The provider ----

#[derive(sqlx::FromRow)]
struct Connection {
    id: Uuid,
    name: String,
    issuer: String,
    client_id: String,
    secret_enc: Option<Vec<u8>>,
    scopes: String,
    groups_claim: String,
    domains: Vec<String>,
    trust_email: bool,
    enabled: bool,
}

impl Connection {
    async fn find(state: &AppState, id: Uuid) -> Result<Self> {
        let q = "select id, name, issuer, client_id, secret_enc, scopes, groups_claim, domains, trust_email, enabled
            from sso_connections where id = $1";
        Ok(sqlx::query_as(q).bind(id).fetch_one(&state.db).await?)
    }

    fn terms(&self) -> Terms {
        Terms {
            issuer: self.issuer.clone(),
            groups_claim: self.groups_claim.clone(),
            domains: self.domains.clone(),
            trust_email: self.trust_email,
        }
    }

    async fn rules(&self, state: &AppState) -> Result<Vec<Rule>, sqlx::Error> {
        let q = "select group_name, org_id, team_id, role, role_id, team_from_group from sso_rules where connection_id = $1 order by position";
        sqlx::query_as(q).bind(self.id).fetch_all(&state.db).await
    }
}

/// What the provider says about itself.
struct Provider {
    issuer: String,
    authorize: String,
    token: String,
    keys: String,
    userinfo: Option<String>,
    secret_method: &'static str,
    names_itself: bool,
}

async fn discover(state: &AppState, issuer: &str) -> Found<Provider> {
    let at = Url::parse(issuer).map_err(|e| e.to_string())?;
    let m = fetch(state, &format!("{issuer}/.well-known/openid-configuration"))
        .await
        .ok_or_else(|| format!("No OpenID Connect provider answered at {issuer}. Check the issuer address"))?;
    let named = m["issuer"].as_str().unwrap_or_default();
    // Tokens carry the exact name, which may end with a slash that ours does not keep.
    if named.trim_end_matches('/') != issuer {
        return Err(format!("The provider at {issuer} calls itself {named}. Use that as the issuer address"));
    }
    let endpoint = |name: &str| -> Found<String> {
        let address = m[name].as_str().ok_or_else(|| format!("The provider does not give its {name}"))?;
        check(address, &at).map(Into::into)
    };
    Ok(Provider {
        issuer: named.into(),
        authorize: endpoint("authorization_endpoint")?,
        token: endpoint("token_endpoint")?,
        keys: endpoint("jwks_uri")?,
        userinfo: m.get("userinfo_endpoint").is_some().then(|| endpoint("userinfo_endpoint")).transpose()?,
        secret_method: secret_method(&strings(&m["token_endpoint_auth_methods_supported"])),
        names_itself: m["authorization_response_iss_parameter_supported"] == true,
    })
}

// ---- Signing in ----

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    SignIn,
    /// Lets someone who is signed in use the provider from now on.
    Link,
    /// Only fetches claims, to try rules on.
    Test,
}

#[derive(Serialize, Deserialize)]
struct Pending {
    connection: Uuid,
    purpose: Purpose,
    /// Who is linking or testing.
    person: Option<Uuid>,
    state: String,
    nonce: String,
    verifier: String,
    redirect_uri: String,
    expires: i64,
}

#[derive(Deserialize)]
pub struct Start {
    purpose: Purpose,
}

/// Answers with the address to send the browser to.
pub async fn start(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(req): Json<Start>,
) -> Result<Response> {
    let user = auth::session_user(&state, &headers).await?;
    let person = match (req.purpose, user) {
        (Purpose::SignIn, _) => None,
        (Purpose::Test, Some(u)) if !u.is_admin => {
            return Err(ApiError::Forbidden("Only global admins can do this"));
        }
        (_, Some(u)) => Some(u.id),
        (_, None) => return Err(ApiError::Unauthenticated),
    };
    let c = Connection::find(&state, id).await?;
    if !c.enabled && req.purpose != Purpose::Test {
        return Err(ApiError::Invalid(format!("Signing in with {} is switched off", c.name)));
    }
    let origin = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()).and_then(|o| Url::parse(o).ok());
    let origin = origin.ok_or_else(|| ApiError::Invalid("Open this page through the gateway's own address".into()))?;
    let provider = discover(&state, &c.issuer).await.map_err(ApiError::Invalid)?;
    let p = Pending {
        connection: id,
        purpose: req.purpose,
        person,
        state: crypto::new_session_token(),
        nonce: crypto::new_session_token(),
        verifier: crypto::new_session_token(),
        redirect_uri: format!("{}{CALLBACK}", origin.origin().ascii_serialization()),
        expires: Utc::now().timestamp() + MINUTES * 60,
    };
    let mut url = Url::parse(&provider.authorize).map_err(anyhow::Error::from)?;
    url.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", &c.client_id),
        ("redirect_uri", &p.redirect_uri),
        ("scope", &c.scopes),
        ("state", &p.state),
        ("nonce", &p.nonce),
        ("code_challenge", &URL_SAFE_NO_PAD.encode(Sha256::digest(p.verifier.as_bytes()))),
        ("code_challenge_method", "S256"),
    ]);
    let sealed = state.vault.seal(&serde_json::to_vec(&p).expect("plain data"), PENDING.as_bytes());
    let keep = cookie(&state, PENDING, &URL_SAFE_NO_PAD.encode(sealed), MINUTES * 60, true);
    Ok((AppendHeaders([keep]), Json(json!({ "url": url.as_str() }))).into_response())
}

/// What the browser brings back.
#[derive(Deserialize)]
pub struct Returned {
    state: Option<String>,
    code: Option<String>,
    iss: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

fn pending(state: &AppState, headers: &HeaderMap) -> Option<Pending> {
    let sealed = URL_SAFE_NO_PAD.decode(auth::read_cookie(headers, PENDING)?).ok()?;
    let p: Pending = serde_json::from_slice(&state.vault.unseal(&sealed, PENDING.as_bytes()).ok()?).ok()?;
    (p.expires > Utc::now().timestamp()).then_some(p)
}

/// Where a sign-in ends up. This is a page load, so problems are shown on a page too.
pub async fn callback(State(state): State<AppState>, headers: HeaderMap, Query(r): Query<Returned>) -> Response {
    let done = cookie(&state, PENDING, "", 0, true);
    let p = pending(&state, &headers);
    let purpose = p.as_ref().map_or(Purpose::SignIn, |p| p.purpose);
    let result = match p {
        // Otherwise someone could have us finish a sign-in of theirs in this browser.
        Some(p) if r.state.as_deref() == Some(&p.state) => finish(&state, &headers, p, r).await,
        _ => Err(ApiError::Invalid("This sign-in has expired or was already used. Start again".into())),
    };
    let (page, extra) = match result {
        Ok(done) => done,
        Err(e) => {
            let text = match e {
                ApiError::Internal(e) => {
                    tracing::error!("single sign-on failed: {e:#}");
                    "Something went wrong. The server log has details.".into()
                }
                e => e.to_string(),
            };
            let page = match purpose {
                Purpose::SignIn => "/login",
                Purpose::Link => "/account",
                Purpose::Test => "/sso",
            };
            let mut plain = Url::parse("http://x").expect("valid");
            plain.query_pairs_mut().append_pair("m", &text);
            let text = plain.query().unwrap_or_default().trim_start_matches("m=").to_owned();
            (page.into(), Some(cookie(&state, NOTICE, &text, 60, false)))
        }
    };
    (AppendHeaders([Some(done), extra].into_iter().flatten()), Redirect::to(&page)).into_response()
}

type Header = (header::HeaderName, String);

/// Returns the page to show next, and a cookie that goes with it.
async fn finish(state: &AppState, headers: &HeaderMap, p: Pending, r: Returned) -> Result<(String, Option<Header>)> {
    let c = Connection::find(state, p.connection)
        .await
        .map_err(|_| ApiError::Invalid("This way of signing in has been removed".into()))?;
    if let Some(person) = p.person {
        let still = auth::session_user(state, headers).await?.is_some_and(|u| u.id == person);
        if !still {
            return Err(ApiError::Invalid("You signed out in the meantime. Sign in and try again".into()));
        }
    }
    if !c.enabled && p.purpose != Purpose::Test {
        return Err(ApiError::Invalid(format!("Signing in with {} is switched off", c.name)));
    }
    let claims = ask(state, &c, &p, r).await.map_err(|e| {
        tracing::warn!(connection = c.name, "single sign-on failed: {e}");
        ApiError::Invalid(e)
    })?;
    match (p.purpose, p.person) {
        (Purpose::Test, _) => {
            let sample = state.vault.seal(claims.to_string().as_bytes(), c.id.as_bytes());
            sqlx::query("update sso_connections set sample_enc = $2 where id = $1")
                .bind(c.id)
                .bind(sample)
                .execute(&state.db)
                .await?;
            Ok((format!("/sso?tested={}", c.id), None))
        }
        (Purpose::Link, Some(person)) => {
            link(state, &c, person, &claims).await?;
            Ok(("/account".into(), None))
        }
        _ => {
            let user = admit(state, &c, &claims).await?;
            saved(state).await;
            Ok(("/".into(), Some(auth::new_session(state, user, SESSION_DAYS).await?)))
        }
    }
}

/// Trades the code for the claims about whoever signed in.
async fn ask(state: &AppState, c: &Connection, p: &Pending, r: Returned) -> Found<Value> {
    let provider = discover(state, &c.issuer).await?;
    // An answer from another provider is not even worth showing.
    if r.iss.as_ref().is_some_and(|i| *i != provider.issuer) || (provider.names_itself && r.iss.is_none()) {
        return Err("The answer came from a different provider than expected, so it was ignored".into());
    }
    let Some(code) = r.code else {
        let why: String = r.error_description.or(r.error).unwrap_or_default().chars().take(200).collect();
        return Err(format!("{} did not sign you in: {why}", c.name));
    };
    let secret = match &c.secret_enc {
        Some(s) => {
            let plain = state.vault.unseal(s, c.id.as_bytes()).map_err(|e| e.to_string())?;
            Some(String::from_utf8(plain).map_err(|e| e.to_string())?)
        }
        None => None,
    };
    let form = [
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", &p.redirect_uri),
        ("code_verifier", &p.verifier),
    ];
    let (status, body) =
        post_form(state, &provider.token, &c.client_id, secret.as_deref(), provider.secret_method, &form).await?;
    let answer: Value = serde_json::from_slice(&body).unwrap_or_default();
    let Some(token) = answer["id_token"].as_str().filter(|_| status.is_success()) else {
        let why = match answer["error_description"].as_str().or(answer["error"].as_str()) {
            Some(why) => why.chars().take(200).collect(),
            None if status.is_success() => "it sent no ID token. The scopes must include openid".to_owned(),
            None => format!("HTTP {}", status.as_u16()),
        };
        return Err(format!("{} did not complete the sign-in: {why}", c.name));
    };
    let keys = fetch(state, &provider.keys).await.ok_or("The provider's signing keys could not be read")?;
    let mut claims = open_token(token, &keys)?;
    check_claims(&claims, &provider.issuer, &c.client_id, &p.nonce, Utc::now().timestamp())?;
    // Many providers only tell part of it in the token.
    if let (Some(url), Some(access)) = (&provider.userinfo, answer["access_token"].as_str()) {
        match userinfo(state, url, access).await {
            Some(more) if more["sub"] == claims["sub"] => {
                let known = claims.as_object_mut().expect("has a subject");
                for (name, v) in more.as_object().into_iter().flatten() {
                    known.entry(name.as_str()).or_insert_with(|| v.clone());
                }
            }
            // Taking missing groups for none would cost people their access.
            _ if claim(&claims, &c.groups_claim).is_none() => {
                return Err("The provider did not answer when asked for your details. Try again".into());
            }
            _ => {}
        }
    }
    if groups_left_out(&claims, &c.groups_claim) {
        return Err("You are in too many groups for the provider to list. Set it to only send groups that are assigned to this application".into());
    }
    Ok(claims)
}

async fn userinfo(state: &AppState, url: &str, access: &str) -> Option<Value> {
    let req = state.http.get(url).timeout(PATIENCE).bearer_auth(access).header(header::ACCEPT, "application/json");
    let res = req.send().await.ok()?.error_for_status().ok()?;
    serde_json::from_slice(&small_body(res).await.ok()?).ok().filter(Value::is_object)
}

const NO_PLACE: &str = "You signed in, but none of your groups has access here. Ask an administrator";

/// Finds or makes the account, gives it its places, and returns who it is.
async fn admit(state: &AppState, c: &Connection, claims: &Value) -> Result<Uuid> {
    #[derive(sqlx::FromRow)]
    struct Known {
        #[sqlx(flatten)]
        user: User,
        disabled: bool,
        linked: bool,
    }
    let terms = c.terms();
    terms.check_domain(claims).map_err(ApiError::Invalid)?;
    let subject = claims["sub"].as_str().unwrap_or_default();
    let name = claims["name"].as_str().unwrap_or_default().trim().chars().take(100).collect::<String>();
    let rules = c.rules(state).await?;
    let mut wanted = places(&rules, &groups(claims, &c.groups_claim), &Teams::load(state, Some(c.id), &rules).await?);
    let email = terms.email(claims);

    let mut tx = state.db.begin().await?;
    let mut known: Option<Known> = sqlx::query_as(
        "select u.id, u.email, u.name, u.is_admin, u.disabled, true as linked from sso_identities i
         join users u on u.id = i.user_id where i.connection_id = $1 and i.subject = $2 for update of u",
    )
    .bind(c.id)
    .bind(subject)
    .fetch_optional(&mut *tx)
    .await?;
    if known.is_none() {
        known = sqlx::query_as(
            "select u.id, u.email, u.name, u.is_admin, u.disabled, false as linked
             from users u where lower(u.email) = lower($1) for update",
        )
        .bind(email.clone().map_err(ApiError::Invalid)?)
        .fetch_optional(&mut *tx)
        .await?;
    }
    let mut user = match known {
        Some(k) if k.disabled => {
            return Err(ApiError::Invalid("This account is switched off. Ask an administrator".into()));
        }
        // Whoever runs the provider could otherwise become an administrator here by naming one.
        // Not if a rule lets it make them anyway, and has just done so for this person.
        Some(k) if !k.linked && k.user.is_admin && !wanted.install => {
            return Err(ApiError::Invalid(format!(
                "This email address belongs to a global admin. Sign in with your password, then connect {} on your account page",
                c.name
            )));
        }
        Some(k) => {
            if !k.linked {
                attach(&mut tx, c, subject, &k.user).await?;
            }
            k.user
        }
        None if wanted.orgs.is_empty() && !wanted.install => return Err(ApiError::Invalid(NO_PLACE.into())),
        None => {
            let email = email.clone().map_err(ApiError::Invalid)?;
            let user = User { id: Uuid::now_v7(), email: email.into(), name: name.clone(), is_admin: false };
            sqlx::query("insert into users (id, email, name) values ($1, $2, $3)")
                .bind(user.id)
                .bind(&user.email)
                .bind(&user.name)
                .execute(&mut *tx)
                .await?;
            attach(&mut tx, c, subject, &user).await?;
            user
        }
    };
    // Keeps up with changes at the provider, unless someone else has that address here.
    let fresh: Option<String> = sqlx::query_scalar(
        "update users u set name = coalesce(nullif($2, ''), name),
            email = case when $3::text is null or exists (select 1 from users o where lower(o.email) = lower($3) and o.id <> u.id)
                then email else $3 end
         where id = $1 and (name <> coalesce(nullif($2, ''), name) or email <> coalesce($3, email)) returning email",
    )
    .bind(user.id)
    .bind(&name)
    .bind(email.ok())
    .fetch_optional(&mut *tx)
    .await?;
    user.email = fresh.unwrap_or(user.email);
    make_teams(&mut tx, c, &user, &mut wanted).await?;
    place(&mut tx, c, &user, &wanted).await?;
    user.is_admin = administer(&mut tx, c, &user, wanted.install).await?;
    let belongs: bool = sqlx::query_scalar("select exists(select 1 from org_members where user_id = $1)")
        .bind(user.id)
        .fetch_one(&mut *tx)
        .await?;
    // Also when they are turned away: what they lost must stay lost.
    tx.commit().await?;
    if !belongs && !user.is_admin {
        saved(state).await;
        return Err(ApiError::Invalid(NO_PLACE.into()));
    }
    Ok(user.id)
}

/// Makes someone a global admin, or undoes that if this connection did it. Answers with
/// whether they are one now.
async fn administer(tx: &mut PgConnection, c: &Connection, user: &User, wanted: bool) -> Result<bool> {
    let ours: bool = sqlx::query_scalar("select admin_sso_id is not distinct from $2 from users where id = $1")
        .bind(user.id)
        .bind(c.id)
        .fetch_one(&mut *tx)
        .await?;
    if wanted == user.is_admin || !wanted && !ours {
        return Ok(user.is_admin);
    }
    if !wanted {
        // Two administrators losing it at the same moment would leave none.
        sqlx::query("lock table users in share row exclusive mode").execute(&mut *tx).await?;
        let others: bool =
            sqlx::query_scalar("select exists(select 1 from users where is_admin and not disabled and id <> $1)")
                .bind(user.id)
                .fetch_one(&mut *tx)
                .await?;
        if !others {
            tracing::warn!(connection = c.name, "kept the last global admin, whose groups no longer say so");
            return Ok(true);
        }
    }
    sqlx::query("update users set is_admin = $2, admin_sso_id = $3 where id = $1")
        .bind(user.id)
        .bind(wanted)
        .bind(wanted.then_some(c.id))
        .execute(&mut *tx)
        .await?;
    let details = json!({ "is_admin": wanted, "sign_in": c.name });
    audit(tx, user, None, "user.update", &user.email, details).await?;
    Ok(wanted)
}

/// Makes the teams that are missing, and remembers which group each team stands for.
async fn make_teams(tx: &mut PgConnection, c: &Connection, user: &User, wanted: &mut Places) -> Result<()> {
    for t in std::mem::take(&mut wanted.new_teams) {
        let made = sqlx::query(
            "insert into teams (id, org_id, name) values ($1, $2, $3) on conflict (org_id, name) do nothing",
        )
        .bind(Uuid::now_v7())
        .bind(t.org_id)
        .bind(&t.name)
        .execute(&mut *tx)
        .await?;
        // Someone else in the group may have just signed in too.
        let team_id: Uuid = sqlx::query_scalar("select id from teams where org_id = $1 and name = $2")
            .bind(t.org_id)
            .bind(&t.name)
            .fetch_one(&mut *tx)
            .await?;
        if made.rows_affected() > 0 {
            audit(tx, user, Some(t.org_id), "team.create", &t.name, json!({ "sign_in": c.name })).await?;
        }
        wanted.teams.push(TeamPlace { org_id: t.org_id, team_id, role: t.role });
        wanted.stand_for.push((t.org_id, t.name, team_id));
    }
    for (org, group, team) in &wanted.stand_for {
        sqlx::query(
            "insert into sso_teams (connection_id, org_id, group_name, team_id) values ($1, $2, $3, $4) on conflict do nothing",
        )
        .bind(c.id)
        .bind(org)
        .bind(group)
        .bind(team)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

async fn attach(tx: &mut PgConnection, c: &Connection, subject: &str, user: &User) -> Result<()> {
    let added = sqlx::query(
        "insert into sso_identities (connection_id, subject, user_id) values ($1, $2, $3) on conflict do nothing",
    )
    .bind(c.id)
    .bind(subject)
    .bind(user.id)
    .execute(&mut *tx)
    .await?;
    if added.rows_affected() == 0 {
        // Either way round, one of the two is taken. An address may have passed to someone new.
        return Err(ApiError::Conflict(format!(
            "This account is already connected to another one. Ask an administrator to disconnect {} from it first",
            c.name
        )));
    }
    audit(tx, user, None, "sso.connect", &c.name, json!({})).await?;
    Ok(())
}

async fn link(state: &AppState, c: &Connection, person: Uuid, claims: &Value) -> Result<()> {
    c.terms().check_domain(claims).map_err(ApiError::Invalid)?;
    let mut tx = state.db.begin().await?;
    let user: User = sqlx::query_as("select id, email, name, is_admin from users where id = $1")
        .bind(person)
        .fetch_one(&mut *tx)
        .await?;
    attach(&mut tx, c, claims["sub"].as_str().unwrap_or_default(), &user).await?;
    tx.commit().await?;
    Ok(())
}

/// Makes the places this connection gave someone match what their groups say now. Places given by
/// hand, or by another connection, stay as they are.
async fn place(tx: &mut PgConnection, c: &Connection, user: &User, wanted: &Places) -> Result<()> {
    #[derive(sqlx::FromRow)]
    struct Org {
        #[sqlx(flatten)]
        place: OrgPlace,
        ours: bool,
    }
    #[derive(sqlx::FromRow)]
    struct Team {
        #[sqlx(flatten)]
        place: TeamPlace,
        ours: bool,
    }
    let orgs: Vec<Org> = sqlx::query_as(
        "select org_id, role, role_id, sso_id is not distinct from $2 as ours from org_members where user_id = $1 for update",
    )
    .bind(user.id)
    .bind(c.id)
    .fetch_all(&mut *tx)
    .await?;
    let teams: Vec<Team> = sqlx::query_as(
        "select org_id, team_id, role, sso_id is not distinct from $2 as ours from team_members where user_id = $1 for update",
    )
    .bind(user.id)
    .bind(c.id)
    .fetch_all(&mut *tx)
    .await?;

    for t in teams.iter().filter(|t| t.ours && !wanted.teams.iter().any(|w| w.team_id == t.place.team_id)) {
        sqlx::query("delete from team_members where team_id = $1 and user_id = $2")
            .bind(t.place.team_id)
            .bind(user.id)
            .execute(&mut *tx)
            .await?;
        audit_team(tx, c, user, &t.place, "team.remove").await?;
    }
    for o in orgs.iter().filter(|o| o.ours && !wanted.orgs.iter().any(|w| w.org_id == o.place.org_id)) {
        let org = o.place.org_id;
        // A team someone was added to by hand keeps them in the org, as an ordinary member.
        if teams.iter().any(|t| !t.ours && t.place.org_id == org) {
            let plain = OrgPlace { org_id: org, role: "member".into(), role_id: None };
            if o.place != plain {
                set_org(tx, c, user, &plain, "person.update").await?;
            }
            continue;
        }
        sqlx::query("delete from org_members where org_id = $1 and user_id = $2")
            .bind(org)
            .bind(user.id)
            .execute(&mut *tx)
            .await?;
        audit(tx, user, Some(org), "person.remove", &user.email, json!({ "sign_in": c.name })).await?;
    }
    for w in &wanted.orgs {
        match orgs.iter().find(|o| o.place.org_id == w.org_id) {
            None => set_org(tx, c, user, w, "person.add").await?,
            Some(o) if o.ours && o.place != *w => set_org(tx, c, user, w, "person.update").await?,
            Some(_) => {}
        }
    }
    for w in &wanted.teams {
        if teams.iter().any(|t| t.place.team_id == w.team_id && (!t.ours || t.place == *w)) {
            continue;
        }
        sqlx::query(
            "insert into team_members (org_id, team_id, user_id, role, sso_id) values ($1, $2, $3, $4, $5)
             on conflict (team_id, user_id) do update set role = excluded.role",
        )
        .bind(w.org_id)
        .bind(w.team_id)
        .bind(user.id)
        .bind(&w.role)
        .bind(c.id)
        .execute(&mut *tx)
        .await?;
        audit_team(tx, c, user, w, "team.member").await?;
    }
    Ok(())
}

async fn set_org(tx: &mut PgConnection, c: &Connection, user: &User, p: &OrgPlace, action: &str) -> Result<()> {
    sqlx::query(
        "insert into org_members (org_id, user_id, role, role_id, sso_id) values ($1, $2, $3, $4, $5)
         on conflict (org_id, user_id) do update set role = excluded.role, role_id = excluded.role_id",
    )
    .bind(p.org_id)
    .bind(user.id)
    .bind(&p.role)
    .bind(p.role_id)
    .bind(c.id)
    .execute(&mut *tx)
    .await?;
    let custom: Option<String> =
        sqlx::query_scalar("select name from roles where id = $1").bind(p.role_id).fetch_optional(&mut *tx).await?;
    let mut details = role_details(&p.role, custom.as_deref());
    details["sign_in"] = c.name.as_str().into();
    audit(tx, user, Some(p.org_id), action, &user.email, details).await?;
    Ok(())
}

async fn audit_team(tx: &mut PgConnection, c: &Connection, user: &User, p: &TeamPlace, action: &str) -> Result<()> {
    let team: String =
        sqlx::query_scalar("select name from teams where id = $1").bind(p.team_id).fetch_one(&mut *tx).await?;
    let mut details = json!({ "person": user.email, "sign_in": c.name });
    if action == "team.member" {
        details["role"] = p.role.as_str().into();
    }
    audit(tx, user, Some(p.org_id), action, &team, details).await?;
    Ok(())
}

// ---- Settings ----

#[derive(Serialize, sqlx::FromRow)]
pub struct View {
    id: Uuid,
    name: String,
    issuer: String,
    client_id: String,
    has_secret: bool,
    scopes: String,
    groups_claim: String,
    domains: Vec<String>,
    trust_email: bool,
    enabled: bool,
    has_sample: bool,
    rules: Value,
    people: i64,
}

const SELECT: &str = "select c.id, c.name, c.issuer, c.client_id, c.secret_enc is not null as has_secret, c.scopes, c.groups_claim,
        c.domains, c.trust_email, c.enabled, c.sample_enc is not null as has_sample,
        (select coalesce(jsonb_agg(jsonb_build_object('group_name', r.group_name, 'org_id', r.org_id, 'team_id', r.team_id,
            'role', r.role, 'role_id', r.role_id, 'team_from_group', r.team_from_group) order by r.position), '[]') from sso_rules r where r.connection_id = c.id) as rules,
        (select count(*) from sso_identities i where i.connection_id = c.id) as people
     from sso_connections c order by c.created_at, c.id";

/// With the orgs and teams that rules can lead to.
pub async fn list(State(state): State<AppState>, _: Admin) -> Result<Json<Value>> {
    let connections: Vec<View> = sqlx::query_as(SELECT).fetch_all(&state.db).await?;
    let orgs = crate::used_by::places(&state.db, None).await?;
    Ok(Json(json!({ "connections": connections, "orgs": orgs })))
}

#[derive(Deserialize)]
pub struct Edit {
    name: String,
    client_id: String,
    /// Left out to keep the stored one.
    client_secret: Option<String>,
    scopes: String,
    enabled: bool,
    #[serde(flatten)]
    terms: Terms,
    rules: Vec<Rule>,
}

impl Edit {
    fn check(&mut self) -> Result<()> {
        let bad = |text: &str| Err(ApiError::Invalid(text.into()));
        self.name = self.name.trim().into();
        self.client_id = self.client_id.trim().into();
        if self.name.is_empty() || self.name.chars().count() > 50 {
            return bad("Enter a name of up to 50 characters");
        }
        if self.client_id.is_empty() {
            return bad("Enter the client ID");
        }
        let issuer = self.terms.issuer.trim();
        // Many providers show this address instead.
        let issuer = issuer.strip_suffix("/.well-known/openid-configuration").unwrap_or(issuer);
        self.terms.issuer = check_url(issuer)
            .map_err(|_| ApiError::Invalid("Enter an issuer address such as https://login.example.com".into()))?;
        self.scopes = self.scopes.split_whitespace().collect::<Vec<_>>().join(" ");
        if !self.scopes.split(' ').any(|s| s == "openid") {
            return bad("The scopes must include openid");
        }
        self.terms.groups_claim = self.terms.groups_claim.trim().into();
        let domains = self.terms.domains.iter().map(|d| d.trim().trim_start_matches('@').to_lowercase());
        self.terms.domains = domains.filter(|d| !d.is_empty()).collect();
        if self.terms.issuer == GOOGLE && self.terms.domains.is_empty() {
            return bad("Anyone can have a Google account. Enter the email domains that may sign in");
        }
        for r in &mut self.rules {
            r.group_name = r.group_name.trim().into();
            if r.group_name.is_empty() {
                return bad("Enter a group in every rule, or * for everyone");
            }
            if r.org_id.is_none() {
                if r.group_name.contains('*') {
                    return bad("A rule for global admins needs the exact name of a group");
                }
                if r.role != "admin" || r.role_id.is_some() || r.team_id.is_some() || r.team_from_group {
                    return bad("Choose an organization for this rule");
                }
            }
            if !matches!(r.role.as_str(), "admin" | "member") {
                return bad("Unknown role");
            }
            if r.team_from_group && r.team_id.is_some() {
                return bad("A rule leads to one team, or to teams named after groups");
            }
            if r.role_id.is_some() && (r.team_id.is_some() || r.team_from_group || r.role == "admin") {
                return bad("Custom roles are for members of an organization");
            }
        }
        Ok(())
    }

    fn details(&self) -> Value {
        let install = self.rules.iter().filter(|r| r.org_id.is_none()).map(|r| r.group_name.as_str());
        json!({
            "install_admins": install.collect::<Vec<_>>(),
            "issuer": self.terms.issuer, "enabled": self.enabled, "trust_email": self.terms.trust_email,
            "domains": self.terms.domains, "groups": self.rules.iter().map(|r| r.group_name.as_str()).collect::<Vec<_>>(),
        })
    }

    async fn save(&self, state: &AppState, actor: &Actor, id: Uuid, action: &str) -> Result<()> {
        let secret = self.client_secret.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let mut tx = state.db.begin().await?;
        sqlx::query(
            "insert into sso_connections (id, name, issuer, client_id, secret_enc, scopes, groups_claim, domains, trust_email, enabled)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             on conflict (id) do update set name = excluded.name, issuer = excluded.issuer, client_id = excluded.client_id,
                secret_enc = coalesce(excluded.secret_enc, sso_connections.secret_enc), scopes = excluded.scopes,
                groups_claim = excluded.groups_claim, domains = excluded.domains, trust_email = excluded.trust_email,
                enabled = excluded.enabled",
        )
        .bind(id)
        .bind(&self.name)
        .bind(&self.terms.issuer)
        .bind(&self.client_id)
        .bind(secret.map(|s| state.vault.seal(s.as_bytes(), id.as_bytes())))
        .bind(&self.scopes)
        .bind(&self.terms.groups_claim)
        .bind(&self.terms.domains)
        .bind(self.terms.trust_email)
        .bind(self.enabled)
        .execute(&mut *tx)
        .await?;
        sqlx::query("delete from sso_rules where connection_id = $1").bind(id).execute(&mut *tx).await?;
        for (position, r) in (0i32..).zip(&self.rules) {
            sqlx::query(
                "insert into sso_rules (connection_id, position, group_name, org_id, team_id, role, role_id, team_from_group)
                 values ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(id)
            .bind(position)
            .bind(&r.group_name)
            .bind(r.org_id)
            .bind(r.team_id)
            .bind(&r.role)
            .bind(r.role_id)
            .bind(r.team_from_group)
            .execute(&mut *tx)
            .await?;
        }
        audit(&mut tx, &actor.user, None, action, &self.name, self.details()).await?;
        tx.commit().await?;
        Ok(())
    }
}

pub async fn create(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Json(mut req): Json<Edit>,
) -> Result<(StatusCode, Json<Value>)> {
    req.check()?;
    discover(&state, &req.terms.issuer).await.map_err(ApiError::Invalid)?;
    let id = Uuid::now_v7();
    req.save(&state, &actor, id, "sso.create").await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

pub async fn update(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(id): Path<Uuid>,
    Json(mut req): Json<Edit>,
) -> Result<StatusCode> {
    req.check()?;
    let old = Connection::find(&state, id).await?;
    if old.issuer != req.terms.issuer {
        // Names of people only mean something to the provider that gave them.
        let used: bool = sqlx::query_scalar("select exists(select 1 from sso_identities where connection_id = $1)")
            .bind(id)
            .fetch_one(&state.db)
            .await?;
        if used {
            return Err(ApiError::Invalid(
                "People already sign in with this provider. Add the other one separately instead".into(),
            ));
        }
        discover(&state, &req.terms.issuer).await.map_err(ApiError::Invalid)?;
    }
    req.save(&state, &actor, id, "sso.update").await?;
    Ok(StatusCode::NO_CONTENT)
}

/// People keep the places it gave them, as if given by hand: taking those away would also delete
/// their keys.
pub async fn delete(State(state): State<AppState>, Admin(actor): Admin, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let mut tx = state.db.begin().await?;
    let name: String = sqlx::query_scalar("delete from sso_connections where id = $1 returning name")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    audit(&mut tx, &actor.user, None, "sso.delete", &name, json!({})).await?;
    tx.commit().await?;
    saved(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

/// The claims from the last test sign-in.
pub async fn sample(State(state): State<AppState>, _: Admin, Path(id): Path<Uuid>) -> Result<Json<Value>> {
    let sealed: Option<Vec<u8>> = sqlx::query_scalar("select sample_enc from sso_connections where id = $1")
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    let plain = state.vault.unseal(&sealed.ok_or(ApiError::NotFound)?, id.as_bytes())?;
    Ok(Json(serde_json::from_slice(&plain).map_err(anyhow::Error::from)?))
}

#[derive(Deserialize)]
pub struct Try {
    /// The connection, once it has been saved.
    id: Option<Uuid>,
    /// Claims as JSON, or a whole token.
    sample: String,
    #[serde(flatten)]
    terms: Terms,
    rules: Vec<Rule>,
}

fn read_sample(text: &str) -> Option<Value> {
    let text = text.trim();
    let claims: Value = if text.starts_with('{') {
        serde_json::from_str(text).ok()?
    } else {
        // Nothing is decided by this, so its signature does not matter.
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(text.split('.').nth(1)?).ok()?).ok()?
    };
    claims.is_object().then_some(claims)
}

/// Shows what rules would do, before they are saved.
pub async fn try_rules(State(state): State<AppState>, _: Admin, Json(req): Json<Try>) -> Result<Json<Value>> {
    let claims = read_sample(&req.sample)
        .ok_or_else(|| ApiError::Invalid("Paste an ID token, or its claims as a JSON object".into()))?;
    let groups = groups(&claims, &req.terms.groups_claim);
    let places = places(&req.rules, &groups, &Teams::load(&state, req.id, &req.rules).await?);
    let mut problems: Vec<String> =
        [req.terms.email(&claims).err(), req.terms.check_domain(&claims).err()].into_iter().flatten().collect();
    if groups_left_out(&claims, &req.terms.groups_claim) {
        problems.push("The provider left out the groups because there are too many".into());
    } else if places.orgs.is_empty() && !places.install {
        problems.push("No rule matches, so a new person would be turned away".into());
    }
    Ok(Json(json!({
        "email": claims["email"], "groups": groups, "found": claim(&claims, &req.terms.groups_claim).is_some(),
        "places": places, "problems": problems,
    })))
}

// ---- One's own account ----

/// How someone can sign in.
pub async fn account(State(state): State<AppState>, actor: Actor) -> Result<Json<Value>> {
    let has_password: bool = sqlx::query_scalar("select password_hash is not null from users where id = $1")
        .bind(actor.user.id)
        .fetch_one(&state.db)
        .await?;
    let sso: Value = sqlx::query_scalar(
        "select coalesce(jsonb_agg(jsonb_build_object('id', c.id, 'name', c.name, 'linked', i.user_id is not null) order by c.created_at), '[]')
         from sso_connections c left join sso_identities i on i.connection_id = c.id and i.user_id = $1
         where c.enabled or i.user_id is not null",
    )
    .bind(actor.user.id)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(json!({ "has_password": has_password, "sso": sso })))
}

pub async fn unlink(State(state): State<AppState>, actor: Actor, Path(id): Path<Uuid>) -> Result<StatusCode> {
    let mut tx = state.db.begin().await?;
    let gone = sqlx::query(
        "delete from sso_identities i using users u where i.connection_id = $1 and i.user_id = $2 and u.id = i.user_id
         and u.password_hash is not null",
    )
    .bind(id)
    .bind(actor.user.id)
    .execute(&mut *tx)
    .await?;
    if gone.rows_affected() == 0 {
        return Err(ApiError::Invalid("You have no password, so you would not be able to sign in any more".into()));
    }
    let name: String =
        sqlx::query_scalar("select name from sso_connections where id = $1").bind(id).fetch_one(&mut *tx).await?;
    audit(&mut tx, &actor.user, None, "sso.disconnect", &name, json!({ "person": actor.user.email })).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Lets someone be connected afresh, such as after their account at the provider was made again.
pub async fn unlink_user(
    State(state): State<AppState>,
    Admin(actor): Admin,
    Path(user): Path<Uuid>,
) -> Result<StatusCode> {
    let mut tx = state.db.begin().await?;
    let email: String =
        sqlx::query_scalar("select email from users where id = $1").bind(user).fetch_one(&mut *tx).await?;
    let names: Vec<String> = sqlx::query_scalar(
        "delete from sso_identities i using sso_connections c where c.id = i.connection_id and i.user_id = $1 returning c.name",
    )
    .bind(user)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query("delete from sessions where user_id = $1").bind(user).execute(&mut *tx).await?;
    audit(&mut tx, &actor.user, None, "sso.disconnect", &names.join(", "), json!({ "person": email })).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// For the sign-in page.
pub async fn offered(state: &AppState) -> Result<Value> {
    let q = "select coalesce(jsonb_agg(jsonb_build_object('id', id, 'name', name) order by created_at), '[]') from sso_connections where enabled";
    Ok(sqlx::query_scalar(q).fetch_one(&state.db).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(group: &str, org: u128, team: Option<u128>, role: &str) -> Rule {
        Rule {
            group_name: group.into(),
            org_id: Some(Uuid::from_u128(org)),
            team_id: team.map(Uuid::from_u128),
            role: role.into(),
            role_id: None,
            team_from_group: false,
        }
    }

    fn summary(rules: &[Rule], groups: &[&str]) -> String {
        let p = places(rules, &groups.iter().map(|g| g.to_string()).collect::<Vec<_>>(), &Teams::default());
        let orgs = p.orgs.iter().map(|o| format!("{}:{}", o.org_id.as_u128(), o.role));
        let teams = p.teams.iter().map(|t| format!("{}/{}:{}", t.org_id.as_u128(), t.team_id.as_u128(), t.role));
        orgs.chain(teams).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn rules_give_places() {
        let rules = [
            rule("eng", 1, Some(10), "member"),
            rule("eng-leads", 1, Some(10), "admin"),
            rule("it", 1, None, "admin"),
            rule("*", 1, None, "member"),
            rule("ops-*", 2, Some(20), "member"),
        ];
        assert_eq!(summary(&rules, &[]), "1:member");
        assert_eq!(summary(&rules, &["it"]), "1:admin");
        assert_eq!(summary(&rules, &["it", "eng"]), "1:admin 1/10:member");
        assert_eq!(summary(&rules, &["eng-leads", "eng"]), "1:member 1/10:member", "the first rule wins");
        assert_eq!(summary(&rules[..1], &["eng"]), "1:member 1/10:member", "a team brings its org");
        assert_eq!(summary(&rules[4..], &["ops-eu"]), "2:member 2/20:member");
        assert_eq!(summary(&rules[..3], &["Eng", "engineers"]), "", "names must match exactly");
    }

    #[test]
    fn global_admins_are_named_exactly() {
        let root = |group: &str| Rule { org_id: None, ..rule(group, 0, None, "admin") };
        let run = |group: &str, groups: &[&str]| {
            places(&[root(group)], &groups.iter().map(|g| g.to_string()).collect::<Vec<_>>(), &Teams::default())
        };
        assert_eq!(run("root", &["x", "root"]), Places { install: true, ..Places::default() });
        for (group, groups) in [("root", &["Root", "roots"][..]), ("*", &["x"]), ("r*", &["root"]), ("root", &[])] {
            assert!(!run(group, groups).install, "{group}");
        }
    }

    #[test]
    fn groups_can_name_teams() {
        let by_name = |group: &str, role: &str| Rule { team_from_group: true, ..rule(group, 1, None, role) };
        let id = Uuid::from_u128;
        let teams = Teams {
            known: vec![(id(1), "ai-old".into(), id(10))],
            named: vec![
                (id(1), "Renamed".into(), id(10)),
                (id(1), "AI-ops".into(), id(11)),
                (id(2), "ai-new".into(), id(20)),
            ],
        };
        let run = |rules: &[Rule], groups: &[&str]| {
            places(rules, &groups.iter().map(|g| g.to_string()).collect::<Vec<_>>(), &teams)
        };
        let p = run(&[by_name("ai-*", "member")], &["ai-old", "ai-ops", "ai-new", "ai-NEW", "wiki"]);
        assert_eq!(p.teams.iter().map(|t| t.team_id.as_u128()).collect::<Vec<_>>(), [10, 11]);
        assert_eq!(p.new_teams, [NewTeam { org_id: id(1), name: "ai-new".into(), role: "member".into() }]);
        assert_eq!((p.orgs.len(), p.orgs[0].role.as_str()), (1, "member"));
        // The first rule counts, whichever way it leads to the team.
        let p = run(&[rule("ai-ops", 1, Some(11), "admin"), by_name("*", "member")], &["ai-ops"]);
        assert_eq!((p.teams.len(), p.teams[0].role.as_str()), (1, "admin"));
        // Unlike for other rules, being in no group is not enough.
        assert_eq!(run(&[by_name("*", "member")], &[]), Places::default());
        assert_eq!(run(&[by_name("*", "member")], &["", " ", "a\0b", &"x".repeat(101)]), Places::default());
    }

    #[test]
    fn finds_groups_however_they_are_sent() {
        let c = json!({
            "groups": ["a", "b", 3], "role": "one", "realm_access": { "roles": ["x"] },
            "https://example.com/roles": ["y"], "urn:zitadel:roles": { "admin": { "1": "org" } }, "nothing": null,
        });
        assert_eq!(groups(&c, "groups"), ["a", "b"]);
        assert_eq!(groups(&c, "role"), ["one"]);
        assert_eq!(groups(&c, "realm_access.roles"), ["x"]);
        assert_eq!(groups(&c, "https://example.com/roles"), ["y"]);
        assert_eq!(groups(&c, "urn:zitadel:roles"), ["admin"]);
        for missing in ["", "nothing", "realm_access.none", "role.x"] {
            assert!(groups(&c, missing).is_empty(), "{missing}");
        }
        assert!(groups_left_out(&json!({ "_claim_names": { "groups": "src1" } }), "groups"));
        assert!(!groups_left_out(&json!({}), "groups"));
    }

    #[test]
    fn id_tokens_must_be_for_this_sign_in() {
        let good =
            json!({ "iss": "https://idp/", "aud": ["me", "x"], "azp": "me", "exp": 1000, "nonce": "n", "sub": "1" });
        let verdict = |change: Value| {
            let mut c = good.clone();
            c.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            check_claims(&c, "https://idp/", "me", "n", 1030)
        };
        assert_eq!(verdict(json!({})), Ok(()));
        assert_eq!(verdict(json!({ "aud": "me" })), Ok(()));
        for bad in [
            json!({ "iss": "https://idp" }),
            json!({ "aud": "x" }),
            json!({ "azp": "x" }),
            json!({ "exp": 900 }),
            json!({ "exp": null }),
            json!({ "nbf": 2000 }),
            json!({ "nonce": "other" }),
            json!({ "nonce": null }),
            json!({ "sub": "" }),
        ] {
            assert!(verdict(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn emails_must_be_trustworthy() {
        let terms = |issuer: &str, domains: &[&str], trust_email| Terms {
            issuer: issuer.into(),
            groups_claim: "groups".into(),
            domains: domains.iter().map(|d| d.to_string()).collect(),
            trust_email,
        };
        let c = json!({ "email": "a@Example.com" });
        assert!(terms("https://idp", &[], false).email(&c).is_err());
        assert_eq!(terms("https://idp", &[], true).email(&c).unwrap(), "a@Example.com");
        let t = terms("https://idp", &["example.com"], false);
        for yes in [json!(true), json!("true")] {
            assert!(t.email(&json!({ "email": "a@b.c", "email_verified": yes })).is_ok());
        }
        assert!(t.email(&json!({ "email": "a@b.c", "email_verified": "false" })).is_err());
        assert!(t.check_domain(&c).is_ok());
        assert!(t.check_domain(&json!({ "email": "a@evil-example.com" })).is_err());
        assert!(t.check_domain(&json!({})).is_err());
        // A private Google account can have any address.
        let google = terms(GOOGLE, &["example.com"], false);
        assert!(google.check_domain(&c).is_err());
        assert!(google.check_domain(&json!({ "email": "a@example.com", "hd": "example.com" })).is_ok());
    }

    #[test]
    fn samples_can_be_tokens_or_claims() {
        let token = format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(r#"{"sub":"1"}"#));
        assert_eq!(read_sample(&token), Some(json!({ "sub": "1" })));
        assert_eq!(read_sample(" {\"sub\":\"1\"} "), Some(json!({ "sub": "1" })));
        for bad in ["", "abc", "a.b.c", "[1]"] {
            assert_eq!(read_sample(bad), None, "{bad}");
        }
    }
}
