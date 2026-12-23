//! Signing in through a mock OpenID Connect provider that signs real tokens.
mod common;

use aws_lc_rs::{encoding::AsDer, rsa};
use axum::{
    Form, Json, Router,
    extract::State,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use common::*;
use http::{HeaderMap, StatusCode};
use jsonwebtoken::{Algorithm, EncodingKey, Header, jwk::Jwk};
use reqwest::Url;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
};

fn new_key() -> EncodingKey {
    let pair = rsa::KeyPair::generate(rsa::KeySize::Rsa2048).unwrap();
    // The library wants the bare RSA key, which comes after a header of fixed length.
    EncodingKey::from_rsa_der(&AsDer::<aws_lc_rs::encoding::Pkcs8V1Der>::as_der(&pair).unwrap().as_ref()[26..])
}

static KEY: LazyLock<EncodingKey> = LazyLock::new(new_key);
static OTHER_KEY: LazyLock<EncodingKey> = LazyLock::new(new_key);

struct Setup {
    url: String,
    /// What the ID token says, on top of the basics.
    claims: Value,
    /// None makes it fail.
    userinfo: Option<Value>,
    /// PKCE challenge and nonce of the sign-in under way.
    asked: (String, String),
    /// Signs with another key than it publishes.
    forged: bool,
    /// Signs with the client secret.
    shared_secret: bool,
}

#[derive(Clone)]
struct Idp(Arc<Mutex<Setup>>);

impl Idp {
    async fn start() -> Self {
        let idp = Self(Arc::new(Mutex::new(Setup {
            url: String::new(),
            claims: json!({}),
            userinfo: Some(json!({ "sub": "none" })),
            asked: Default::default(),
            forged: false,
            shared_secret: false,
        })));
        async fn about(State(i): State<Idp>) -> Json<Value> {
            let url = i.0.lock().unwrap().url.clone();
            // With a slash at the end, as Authentik has it.
            Json(json!({
                "issuer": format!("{url}/"), "authorization_endpoint": format!("{url}/authorize"),
                "token_endpoint": format!("{url}/token"), "jwks_uri": format!("{url}/keys"),
                "userinfo_endpoint": format!("{url}/userinfo"),
            }))
        }
        async fn keys() -> Json<Value> {
            let mut key = json!(Jwk::from_encoding_key(&KEY, Algorithm::RS256).unwrap());
            key["kid"] = "one".into();
            Json(json!({ "keys": [{ "kty": "future", "kid": "one" }, key] }))
        }
        async fn userinfo(State(i): State<Idp>, headers: HeaderMap) -> Response {
            assert_eq!(headers["authorization"], "Bearer access");
            match i.0.lock().unwrap().userinfo.clone() {
                Some(v) => Json(v).into_response(),
                None => StatusCode::BAD_GATEWAY.into_response(),
            }
        }
        let app = Router::new()
            .route("/.well-known/openid-configuration", get(about))
            .route("/keys", get(keys))
            .route("/userinfo", get(userinfo))
            .route("/token", post(token))
            .with_state(idp.clone());
        let url = serve(app).await;
        idp.0.lock().unwrap().url = url;
        idp
    }

    fn says(&self, claims: Value) {
        self.0.lock().unwrap().claims = claims;
    }

    fn connection(&self, rules: Value) -> Value {
        json!({
            "name": "Company", "issuer": self.0.lock().unwrap().url, "client_id": "gateway", "client_secret": "s:cret",
            "scopes": "openid profile email", "groups_claim": "groups", "domains": [], "trust_email": false,
            "enabled": true, "rules": rules,
        })
    }
}

async fn token(State(i): State<Idp>, headers: HeaderMap, Form(form): Form<HashMap<String, String>>) -> Response {
    let s = i.0.lock().unwrap();
    assert_eq!(headers["authorization"], format!("Basic {}", STANDARD.encode("gateway:s%3Acret")));
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes()));
    if form["code"] != "good" || challenge != s.asked.0 || !form["redirect_uri"].ends_with("/api/sso/callback") {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_grant" }))).into_response();
    }
    let mut claims = json!({
        "iss": format!("{}/", s.url), "aud": "gateway", "nonce": s.asked.1, "email_verified": true,
        "exp": chrono::Utc::now().timestamp() + 60,
    });
    claims.as_object_mut().unwrap().extend(s.claims.as_object().unwrap().clone());
    let secret = EncodingKey::from_secret(b"s:cret").unwrap();
    let (alg, key) = match (s.shared_secret, s.forged) {
        (true, _) => (Algorithm::HS256, &secret),
        (_, true) => (Algorithm::RS256, &*OTHER_KEY),
        _ => (Algorithm::RS256, &*KEY),
    };
    let mut head = Header::new(alg);
    head.kid = Some("one".into());
    let token = jsonwebtoken::encode(&head, &claims, key).unwrap();
    Json(json!({ "id_token": token, "access_token": "access", "token_type": "Bearer" })).into_response()
}

/// Where a sign-in ended.
#[derive(Debug)]
struct End {
    page: String,
    notice: String,
    session: Option<String>,
}

async fn begin(n: &Node, idp: &Idp, id: &str, purpose: &str, cookie: &str) -> (String, String) {
    let res = n
        .http
        .post(format!("{}/api/sso/{id}/start", n.url))
        .header("cookie", cookie)
        .header("origin", &n.url)
        .header("content-type", "application/json")
        .body(json!({ "purpose": purpose }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200, "{}", res.text().await.unwrap());
    let pending = res.headers()["set-cookie"].to_str().unwrap().to_owned();
    assert!(pending.contains("HttpOnly"));
    let body: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
    let url = Url::parse(body["url"].as_str().unwrap()).unwrap();
    let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
    assert_eq!((q["client_id"].as_str(), q["scope"].as_str()), ("gateway", "openid profile email"));
    idp.0.lock().unwrap().asked = (q["code_challenge"].clone(), q["nonce"].clone());
    (q["state"].clone(), format!("{cookie}; {}", pending.split(';').next().unwrap()))
}

async fn come_back(n: &Node, query: &str, cookie: &str) -> End {
    let browser = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let url = format!("{}/api/sso/callback?{query}", n.url);
    // The way browsers label coming back from another site.
    let res = browser.get(url).header("cookie", cookie).header("sec-fetch-site", "cross-site").send().await.unwrap();
    assert_eq!(res.status(), 303);
    let set: HashMap<String, String> = res
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|c| c.to_str().unwrap().split(';').next()?.split_once('='))
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    assert_eq!(set["opnrelai_sso"], "", "a sign-in can only be finished once");
    let notice = set.get("opnrelai_notice").map(|n| format!("m={n}")).unwrap_or_default();
    let mut u = Url::parse("http://x").unwrap();
    u.set_query(Some(&notice));
    End {
        page: res.headers()["location"].to_str().unwrap().into(),
        notice: u.query_pairs().next().map(|(_, v)| v.into_owned()).unwrap_or_default(),
        session: set.get("opnrelai_session").map(|s| format!("opnrelai_session={s}")),
    }
}

async fn run(n: &Node, idp: &Idp, id: &str, purpose: &str, cookie: &str) -> End {
    let (state, cookie) = begin(n, idp, id, purpose, cookie).await;
    come_back(n, &format!("code=good&state={state}"), &cookie).await
}

/// Signs in as whoever the provider says, and must succeed.
async fn enter(n: &Node, idp: &Idp, id: &str) -> Node {
    let end = run(n, idp, id, "sign_in", "").await;
    assert_eq!(end.page, "/", "{end:?}");
    Node { url: n.url.clone(), http: n.http.clone(), cookie: end.session.expect("signed in") }
}

async fn refused(n: &Node, idp: &Idp, id: &str, why: &str) {
    let end = run(n, idp, id, "sign_in", "").await;
    assert!(end.page == "/login" && end.session.is_none() && end.notice.contains(why), "wanted {why:?}: {end:?}");
}

async fn create(n: &Node, body: Value) -> String {
    n.ok("POST", "/sso", body).await["id"].as_str().unwrap().into()
}

async fn person(n: &Node, email: &str) -> Value {
    let all = n.ok("GET", "/members", Value::Null).await;
    all.as_array().unwrap().iter().find(|p| p["email"] == email).cloned().unwrap_or(Value::Null)
}

/// A node with a team, and a connection whose rules lead to it.
async fn ready(db: &Db) -> (Node, Idp, String, String, String) {
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let idp = Idp::start().await;
    let org = n.ok("GET", "/status", Value::Null).await["orgs"][0]["id"].as_str().unwrap().to_owned();
    let team = n.ok("POST", "/teams", json!({ "name": "Engineering" })).await["id"].as_str().unwrap().to_owned();
    let rules = json!([
        { "group_name": "eng", "org_id": org, "team_id": team, "role": "member" },
        { "group_name": "admins", "org_id": org, "team_id": null, "role": "admin" },
        { "group_name": "staff", "org_id": org, "team_id": null, "role": "member" },
    ]);
    let id = create(&n, idp.connection(rules)).await;
    (n, idp, id, org, team)
}

#[tokio::test]
async fn groups_decide_places_at_every_sign_in() {
    let db = Db::new().await;
    let (n, idp, id, _, team) = ready(&db).await;
    let offered = Node { url: n.url.clone(), http: n.http.clone(), cookie: String::new() };
    assert_eq!(offered.ok("GET", "/status", Value::Null).await["sso"], json!([{ "id": id, "name": "Company" }]));

    let says =
        |groups: Value| idp.says(json!({ "sub": "1", "email": "Ada@example.com", "name": "Ada", "groups": groups }));
    says(json!(["other"]));
    refused(&n, &idp, &id, "none of your groups").await;
    assert_eq!(person(&n, "Ada@example.com").await, Value::Null);
    assert_eq!(n.ok("GET", "/users", Value::Null).await.as_array().unwrap().len(), 1, "no account is made");

    says(json!(["eng"]));
    let ada = enter(&n, &idp, &id).await;
    let p = person(&n, "Ada@example.com").await;
    assert_eq!((&p["role"], &p["teams"], &p["sso"]), (&json!("member"), &json!(["Engineering"]), &json!("Company")));
    assert_eq!((&p["name"], &p["pending"]), (&json!("Ada"), &json!(false)));
    let own = ada.ok("POST", "/keys", json!({ "name": "mine", "personal": true, "team_id": team })).await;
    assert!(own["secret"].is_string());

    // A new role, and out of the team. Being renamed there is followed here.
    idp.says(json!({ "sub": "1", "email": "ada.l@example.com", "groups": ["admins", "staff"] }));
    enter(&n, &idp, &id).await;
    let p = person(&n, "ada.l@example.com").await;
    assert_eq!((&p["role"], &p["teams"], &p["name"]), (&json!("admin"), &json!([]), &json!("Ada")));

    // Losing every group means losing access, even though the provider still lets them in.
    idp.says(json!({ "sub": "1", "email": "ada.l@example.com", "groups": [] }));
    refused(&n, &idp, &id, "none of your groups").await;
    assert_eq!(person(&n, "ada.l@example.com").await, Value::Null);
    let audit = n.ok("GET", "/audit?q=ada", Value::Null).await;
    let actions: Vec<_> = audit["entries"].as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap()).collect();
    for wanted in ["person.add", "person.update", "person.remove", "team.member", "team.remove", "sso.connect"] {
        assert!(actions.contains(&wanted), "{wanted} in {actions:?}");
    }
    db.drop().await;
}

#[tokio::test]
async fn places_given_by_hand_stay() {
    let db = Db::new().await;
    let (n, idp, id, _, team) = ready(&db).await;
    let ops = n.ok("POST", "/teams", json!({ "name": "Ops" })).await["id"].as_str().unwrap().to_owned();
    let says = |groups: Value| idp.says(json!({ "sub": "1", "email": "ada@example.com", "groups": groups }));

    // Invited by hand, then signs in with the provider: the same account, and the same place.
    n.ok("POST", "/members", json!({ "email": "ADA@example.com", "role": "member" })).await;
    assert_eq!(person(&n, "ADA@example.com").await["pending"], true);
    says(json!(["eng", "admins"]));
    enter(&n, &idp, &id).await;
    let p = person(&n, "ada@example.com").await;
    assert_eq!((&p["role"], &p["sso"], &p["teams"]), (&json!("member"), &Value::Null, &json!(["Engineering"])));
    says(json!([]));
    enter(&n, &idp, &id).await;
    assert_eq!(person(&n, "ada@example.com").await["teams"], json!([]), "only what the provider gave is taken");

    // The other way round: a team added by hand keeps someone in the org, without the role.
    idp.says(json!({ "sub": "2", "email": "bob@example.com", "groups": ["admins", "eng"] }));
    enter(&n, &idp, &id).await;
    let bob = person(&n, "bob@example.com").await["user_id"].as_str().unwrap().to_owned();
    n.ok("PUT", &format!("/teams/{ops}/members/{bob}"), json!({ "role": "member" })).await;
    idp.says(json!({ "sub": "2", "email": "bob@example.com", "groups": [] }));
    enter(&n, &idp, &id).await;
    let p = person(&n, "bob@example.com").await;
    assert_eq!((&p["role"], &p["teams"]), (&json!("member"), &json!(["Ops"])));

    // Setting a role by hand takes the place over.
    idp.says(json!({ "sub": "3", "email": "cy@example.com", "groups": ["staff"] }));
    enter(&n, &idp, &id).await;
    let cy = person(&n, "cy@example.com").await["user_id"].as_str().unwrap().to_owned();
    n.ok("PATCH", &format!("/members/{cy}"), json!({ "role": "admin" })).await;
    enter(&n, &idp, &id).await;
    let p = person(&n, "cy@example.com").await;
    assert_eq!((&p["role"], &p["sso"]), (&json!("admin"), &Value::Null));

    // A team that a rule leads to cannot disappear from under it.
    assert_eq!(n.api("DELETE", &format!("/teams/{team}"), Value::Null).await.0, 400);
    // Without the connection, people keep their places.
    n.ok("DELETE", &format!("/sso/{id}"), Value::Null).await;
    assert_eq!(person(&n, "bob@example.com").await["role"], "member");
    assert_eq!(n.api("DELETE", &format!("/teams/{team}"), Value::Null).await.0, 204);
    db.drop().await;
}

#[tokio::test]
async fn accounts_cannot_be_taken_over() {
    let db = Db::new().await;
    let (n, idp, id, _, _) = ready(&db).await;
    let who = |sub: &str, email: &str, verified: bool| {
        idp.says(json!({ "sub": sub, "email": email, "email_verified": verified, "groups": ["staff"] }));
    };
    // An address nobody checked, or that of a global admin.
    n.ok("POST", "/members", json!({ "email": "ada@example.com", "role": "admin" })).await;
    who("1", "ada@example.com", false);
    refused(&n, &idp, &id, "has checked your email address").await;
    who("1", "admin@example.com", true);
    refused(&n, &idp, &id, "global admin").await;
    // Someone new who was given an old address.
    who("1", "ada@example.com", true);
    let ada = enter(&n, &idp, &id).await;
    who("2", "ada@example.com", true);
    refused(&n, &idp, &id, "already connected").await;
    // Once connected, an address that is taken here is not taken over.
    who("1", "admin@example.com", true);
    enter(&n, &idp, &id).await;
    assert_eq!(ada.ok("GET", "/status", Value::Null).await["user"]["email"], "ada@example.com");

    // An administrator connects while signed in.
    who("9", "root@elsewhere.example", false);
    let end = run(&n, &idp, &id, "link", &n.cookie).await;
    assert_eq!((end.page.as_str(), end.notice.as_str()), ("/account", ""));
    let admin = enter(&n, &idp, &id).await;
    assert_eq!(admin.ok("GET", "/status", Value::Null).await["user"]["is_admin"], true);
    let account = n.ok("GET", "/account", Value::Null).await;
    assert_eq!((&account["has_password"], &account["sso"][0]["linked"]), (&json!(true), &json!(true)));
    // Someone else's session cannot finish what this one started.
    let (state, cookie) = begin(&n, &idp, &id, "link", &n.cookie).await;
    let swapped = cookie.replace(&n.cookie, &ada.cookie);
    assert!(come_back(&n, &format!("code=good&state={state}"), &swapped).await.notice.contains("signed out"));

    // Whoever has no password would lock themselves out.
    assert_eq!(ada.api("DELETE", &format!("/sso/{id}/link"), Value::Null).await.0, 400);
    n.ok("DELETE", &format!("/sso/{id}/link"), Value::Null).await;
    // An administrator can undo a connection, which also signs the person out.
    let user = ada.ok("GET", "/status", Value::Null).await["user"]["id"].as_str().unwrap().to_owned();
    assert_eq!(ada.api("DELETE", &format!("/users/{user}/sso"), Value::Null).await.0, 403);
    n.ok("DELETE", &format!("/users/{user}/sso"), Value::Null).await;
    assert_eq!(ada.api("GET", "/keys", Value::Null).await.0, 401);
    who("2", "ada@example.com", true);
    enter(&n, &idp, &id).await;

    n.ok("PATCH", &format!("/users/{user}"), json!({ "disabled": true })).await;
    refused(&n, &idp, &id, "switched off").await;
    db.drop().await;
}

#[tokio::test]
async fn groups_make_install_admins() {
    let db = Db::new().await;
    let (n, idp, id, org, _) = ready(&db).await;
    let root = json!({ "group_name": "root", "org_id": null, "team_id": null, "role": "admin" });
    let staff = json!({ "group_name": "staff", "org_id": org, "team_id": null, "role": "member" });
    let path = format!("/sso/{id}");
    for (field, value) in [("group_name", json!("*")), ("group_name", json!("ro*")), ("role", json!("member"))] {
        let mut bad = root.clone();
        bad[field] = value;
        assert_eq!(n.api("PUT", &path, idp.connection(json!([bad]))).await.0, 400, "{bad}");
    }
    n.ok("PUT", &path, idp.connection(json!([root, staff]))).await;
    let says =
        |sub: &str, email: &str, groups: Value| idp.says(json!({ "sub": sub, "email": email, "groups": groups }));
    let user = async |email: &str| {
        let all = n.ok("GET", "/users", Value::Null).await;
        all.as_array().unwrap().iter().find(|u| u["email"] == email).cloned().unwrap()
    };
    let state = |u: &Value| (u["is_admin"].as_bool().unwrap(), u["admin_sso"].as_str().map(str::to_owned));

    // Without a place in any org, and gone again with the group.
    says("1", "ada@example.com", json!(["root"]));
    let ada = enter(&n, &idp, &id).await;
    assert_eq!(state(&user("ada@example.com").await), (true, Some("Company".into())));
    ada.ok("GET", "/users", Value::Null).await;
    says("1", "ada@example.com", json!(["staff"]));
    enter(&n, &idp, &id).await;
    assert_eq!(state(&user("ada@example.com").await), (false, None));
    assert_eq!(ada.api("GET", "/users", Value::Null).await.0, 403, "sessions from before lose it too");

    // Made one by hand, no group takes it away.
    let ada_id = user("ada@example.com").await["id"].as_str().unwrap().to_owned();
    n.ok("PATCH", &format!("/users/{ada_id}"), json!({ "is_admin": true })).await;
    enter(&n, &idp, &id).await;
    assert_eq!(state(&user("ada@example.com").await), (true, None));

    // Existing administrators are matched by address, but only for someone the rule makes one anyway.
    says("9", "admin@example.com", json!(["staff"]));
    refused(&n, &idp, &id, "global admin").await;
    idp.says(json!({ "sub": "9", "email": "admin@example.com", "email_verified": false, "groups": ["root"] }));
    refused(&n, &idp, &id, "has checked your email address").await;
    says("9", "admin@example.com", json!(["root"]));
    enter(&n, &idp, &id).await;
    assert_eq!(state(&user("admin@example.com").await), (true, None), "still by hand");

    // The last one stays, or nobody could get in.
    says("3", "cy@example.com", json!(["root"]));
    let cy = enter(&n, &idp, &id).await;
    let admin = user("admin@example.com").await["id"].as_str().unwrap().to_owned();
    cy.ok("PATCH", &format!("/users/{admin}"), json!({ "is_admin": false })).await;
    cy.ok("PATCH", &format!("/users/{ada_id}"), json!({ "is_admin": false })).await;
    says("3", "cy@example.com", json!(["staff"]));
    enter(&n, &idp, &id).await;
    cy.ok("GET", "/users", Value::Null).await;
    let audit = cy.ok("GET", "/audit?q=user.update", Value::Null).await.to_string();
    assert!(audit.contains("sign_in") && audit.contains("Company"), "{audit}");
    db.drop().await;
}

#[tokio::test]
async fn bad_answers_are_refused() {
    let db = Db::new().await;
    let (n, idp, id, _, _) = ready(&db).await;
    let good = json!({ "sub": "1", "email": "ada@example.com", "groups": ["staff"] });
    idp.says(good.clone());

    // Not the browser that started it, a made-up state, or no sign-in at all.
    let (state, cookie) = begin(&n, &idp, &id, "sign_in", "").await;
    for (query, cookie) in [
        (format!("code=good&state={state}"), ""),
        ("code=good&state=wrong".into(), cookie.as_str()),
        ("code=good".into(), cookie.as_str()),
        (format!("code=good&state={state}"), "opnrelai_sso=AAAA"),
    ] {
        let end = come_back(&n, &query, cookie).await;
        assert!(end.session.is_none() && end.notice.contains("expired"), "{end:?}");
    }
    let end = come_back(&n, &format!("code=good&state={state}&iss=https://evil.example"), &cookie).await;
    assert!(end.notice.contains("different provider"), "{end:?}");
    let end = come_back(&n, &format!("error=access_denied&error_description=No+way&state={state}"), &cookie).await;
    assert!(end.notice.ends_with("did not sign you in: No way"), "{end:?}");
    let end = come_back(&n, &format!("code=bad&state={state}"), &cookie).await;
    assert!(end.notice.contains("invalid_grant"), "{end:?}");

    for (change, why) in [
        (json!({ "aud": "other" }), "another application"),
        (json!({ "iss": "https://evil.example" }), "someone else"),
        (json!({ "nonce": "old" }), "another sign-in"),
        (json!({ "exp": 1000 }), "expired"),
    ] {
        let mut claims = good.clone();
        claims.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        idp.says(claims);
        refused(&n, &idp, &id, why).await;
    }
    idp.says(good.clone());
    idp.0.lock().unwrap().forged = true;
    refused(&n, &idp, &id, "signature").await;
    idp.0.lock().unwrap().forged = false;
    // Anyone who knows the client secret could make these.
    idp.0.lock().unwrap().shared_secret = true;
    refused(&n, &idp, &id, "not supported").await;
    idp.0.lock().unwrap().shared_secret = false;

    // Groups that only the userinfo endpoint tells. If that fails, nobody must lose theirs.
    idp.says(json!({ "sub": "1", "email": "ada@example.com" }));
    idp.0.lock().unwrap().userinfo = Some(json!({ "sub": "1", "groups": ["staff"], "email": "evil@example.com" }));
    enter(&n, &idp, &id).await;
    idp.0.lock().unwrap().userinfo = None;
    refused(&n, &idp, &id, "Try again").await;
    idp.0.lock().unwrap().userinfo = Some(json!({ "sub": "2", "groups": ["admins"] }));
    refused(&n, &idp, &id, "Try again").await;
    idp.0.lock().unwrap().userinfo = Some(json!({ "sub": "1", "hasgroups": true }));
    refused(&n, &idp, &id, "too many groups").await;
    assert_eq!(person(&n, "ada@example.com").await["role"], "member");
    db.drop().await;
}

#[tokio::test]
async fn connections_are_set_up_and_tried_out() {
    let db = Db::new().await;
    let (n, idp, id, org, team) = ready(&db).await;
    let rules = json!([{ "group_name": "eng*", "org_id": org, "team_id": team, "role": "admin" }]);
    let mut body = idp.connection(rules.clone());
    let list = n.ok("GET", "/sso", Value::Null).await;
    assert!(!list.to_string().contains("s:cret"), "the secret stays on the server");
    assert_eq!(
        (&list["connections"][0]["has_secret"], &list["orgs"][0]["teams"][0]["id"]),
        (&json!(true), &json!(team))
    );

    for (field, bad) in [
        ("issuer", json!("http://127.0.0.1:9")),
        ("issuer", json!("nope")),
        ("issuer", json!("https://accounts.google.com")),
        ("scopes", json!("email")),
        ("name", json!(" ")),
        ("rules", json!([{ "group_name": "", "org_id": org, "team_id": null, "role": "member" }])),
        ("rules", json!([{ "group_name": "x", "org_id": team, "team_id": null, "role": "member" }])),
    ] {
        let mut b = body.clone();
        b["name"] = "Second".into();
        b[field] = bad;
        assert_eq!(n.api("POST", "/sso", b.clone()).await.0, 400, "{b}");
    }

    // Off, with the address many providers show, and the stored secret kept.
    let base = body["issuer"].as_str().unwrap().to_owned();
    body["issuer"] = format!("{base}/.well-known/openid-configuration").into();
    body["enabled"] = false.into();
    body["client_secret"] = Value::Null;
    n.ok("PUT", &format!("/sso/{id}"), body.clone()).await;
    let start = |purpose: &str| {
        let req = n.http.post(format!("{}/api/sso/{id}/start", n.url)).header("origin", &n.url);
        req.header("content-type", "application/json").body(json!({ "purpose": purpose }).to_string()).send()
    };
    assert_eq!(start("sign_in").await.unwrap().status(), 400);
    assert_eq!(start("test").await.unwrap().status(), 401);

    // A test sign-in works while it is off, and changes nothing but the sample.
    idp.says(json!({ "sub": "1", "email": "ada@example.com", "groups": ["eng-eu"] }));
    let end = run(&n, &idp, &id, "test", &n.cookie).await;
    assert_eq!((end.page, end.session), (format!("/sso?tested={id}"), None));
    assert_eq!(n.ok("GET", "/users", Value::Null).await.as_array().unwrap().len(), 1);
    let sample = n.ok("GET", &format!("/sso/{id}/sample"), Value::Null).await;
    assert_eq!(sample["email"], "ada@example.com");
    let mut ask = json!({ "sample": sample.to_string(), "issuer": base, "groups_claim": "groups", "domains": [], "trust_email": false, "rules": rules });
    let result = n.ok("POST", "/sso/try", ask.clone()).await;
    assert_eq!(result["places"]["teams"], json!([{ "org_id": org, "team_id": team, "role": "admin" }]));
    assert_eq!((&result["groups"], &result["problems"]), (&json!(["eng-eu"]), &json!([])));
    ask["sample"] = r#"{"email":"a@b.c"}"#.into();
    let result = n.ok("POST", "/sso/try", ask.clone()).await;
    assert_eq!((result["found"].clone(), result["problems"].as_array().unwrap().len()), (json!(false), 2));
    ask["sample"] = "nonsense".into();
    assert_eq!(n.api("POST", "/sso/try", ask).await.0, 400);

    // Only global admins see any of this.
    let (ada, _) = n.person("ada@example.com", "", json!({ "role": "admin" })).await;
    for (method, path) in
        [("GET", "/sso".to_owned()), ("PUT", format!("/sso/{id}")), ("GET", format!("/sso/{id}/sample"))]
    {
        assert_eq!(ada.api(method, &path, body.clone()).await.0, 403, "{method} {path}");
    }
    db.drop().await;
}

#[tokio::test]
async fn teams_are_made_from_groups() {
    let db = Db::new().await;
    let (n, idp, id, org, _) = ready(&db).await;
    let rules =
        json!([{ "group_name": "ai-*", "org_id": org, "team_id": null, "role": "member", "team_from_group": true }]);
    let mut body = idp.connection(rules.clone());
    n.ok("PUT", &format!("/sso/{id}"), body.clone()).await;
    let teams = async || {
        let all = n.ok("GET", "/teams", Value::Null).await;
        let all = all.as_array().unwrap().iter().map(|t| {
            (
                t["name"].as_str().unwrap().to_owned(),
                t["members"].as_array().unwrap().len(),
                t["id"].as_str().unwrap().to_owned(),
            )
        });
        all.collect::<Vec<_>>()
    };
    let names = |t: &[(String, usize, String)]| t.iter().map(|t| format!("{}:{}", t.0, t.1)).collect::<Vec<_>>();
    let says = |sub: &str, groups: Value| {
        idp.says(json!({ "sub": sub, "email": format!("{sub}@example.com"), "groups": groups }));
    };

    // Trying rules says what would be made, and makes nothing. Nor does someone who is turned away.
    let ask = json!({ "id": id, "sample": r#"{"groups":["ai-lab","wiki"]}"#, "issuer": "x", "groups_claim": "groups", "domains": [], "trust_email": true, "rules": rules });
    let result = n.ok("POST", "/sso/try", ask).await;
    assert_eq!(result["places"]["new_teams"], json!([{ "org_id": org, "name": "ai-lab", "role": "member" }]));
    idp.says(json!({ "sub": "x", "email": "admin@example.com", "groups": ["ai-lab"] }));
    refused(&n, &idp, &id, "global admin").await;
    assert_eq!(names(&teams().await), ["Engineering:0"]);

    // The next person of a new group joins the same team.
    says("ada", json!(["ai-lab", "wiki"]));
    let (state, cookie) = begin(&n, &idp, &id, "sign_in", "").await;
    let first = come_back(&n, &format!("code=good&state={state}"), &cookie).await;
    assert_eq!(first.page, "/", "{first:?}");
    says("bob", json!(["ai-lab", "ai-ops"]));
    enter(&n, &idp, &id).await;
    let now = teams().await;
    assert_eq!(names(&now), ["ai-lab:2", "ai-ops:1", "Engineering:0"]);

    // Renamed here, it still stands for the same group.
    n.ok("PATCH", &format!("/teams/{}", now[0].2), json!({ "name": "Research" })).await;
    enter(&n, &idp, &id).await;
    assert_eq!(names(&teams().await), ["ai-ops:1", "Engineering:0", "Research:2"]);

    // Leaving the group means leaving the team, which stays.
    says("bob", json!(["ai-lab"]));
    enter(&n, &idp, &id).await;
    assert_eq!(names(&teams().await), ["ai-ops:0", "Engineering:0", "Research:2"]);

    let team = now[0].2.clone();
    body["rules"][0]["team_id"] = team.into();
    assert_eq!(n.api("PUT", &format!("/sso/{id}"), body).await.0, 400);
    db.drop().await;
}
