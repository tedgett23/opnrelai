//! Real gateway nodes on a real Postgres. Needs one it may create databases in, see
//! TEST_DATABASE_URL below.
#![allow(dead_code)]
use axum::Router;
use http::StatusCode;
use opnrelai::{app, config::Config, state::AppState};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use std::time::Duration;
use tokio::{
    net::TcpListener,
    time::{sleep, timeout},
};

pub const KEY_A: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
pub const KEY_B: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";

pub fn admin_url() -> String {
    std::env::var("TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://opnrelai:dev@127.0.0.1:5442/opnrelai".into())
}

/// A fresh database, so tests can run side by side.
pub struct Db {
    pub name: String,
    pub url: String,
}

impl Db {
    pub async fn new() -> Self {
        let name = format!("test_{}", uuid::Uuid::now_v7().simple());
        let mut c = PgConnection::connect(&admin_url()).await.expect("tests need Postgres; set TEST_DATABASE_URL");
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("create database {name}"))).execute(&mut c).await.unwrap();
        let mut url = reqwest::Url::parse(&admin_url()).unwrap();
        url.set_path(&name);
        Self { name, url: url.into() }
    }

    pub async fn drop(self) {
        let mut c = PgConnection::connect(&admin_url()).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("drop database {} with (force)", self.name)))
            .execute(&mut c)
            .await
            .unwrap();
    }

    pub async fn node(&self, master_key: &str) -> anyhow::Result<Node> {
        self.node_with_prices(master_key, None).await
    }

    pub async fn node_with_prices(&self, master_key: &str, list: Option<String>) -> anyhow::Result<Node> {
        let config = Config {
            listen: "127.0.0.1:0".parse().unwrap(),
            database_url: self.url.clone(),
            master_key: Some(master_key.into()),
            data_dir: "/nonexistent".into(),
            secure_cookies: false,
            max_body_bytes: 1024 * 1024,
            upstream_idle_timeout: Duration::from_secs(5),
            drain_timeout: Duration::from_secs(1),
            price_list_url: list,
            runner: env!("CARGO_BIN_EXE_opnrelai").into(),
        };
        let url = serve(app(AppState::start(config).await?)).await;
        Ok(Node { url, http: reqwest::Client::builder().no_proxy().build().unwrap(), cookie: String::new() })
    }
}

pub async fn serve(router: Router) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    url
}

pub struct Node {
    pub url: String,
    pub http: reqwest::Client,
    pub cookie: String,
}

impl Node {
    pub async fn api(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let res = self
            .http
            .request(method.parse().unwrap(), format!("{}/api{path}", self.url))
            .header("cookie", &self.cookie)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let status = res.status();
        (status, serde_json::from_slice(&res.bytes().await.unwrap()).unwrap_or(Value::Null))
    }

    pub async fn setup(&mut self) {
        let res = self
            .http
            .post(format!("{}/api/setup", self.url))
            .header("content-type", "application/json")
            .body(json!({ "email": "admin@example.com", "password": "long enough" }).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let cookie = res.headers()["set-cookie"].to_str().unwrap();
        assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax"));
        self.cookie = cookie.split(';').next().unwrap().into();
    }

    pub async fn add_provider(&self, base_url: &str, extra: Value) -> Value {
        let mut body =
            json!({ "name": "mock", "kind": "custom", "base_url": base_url, "keys": [{ "key": "stored-key" }] });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (status, res) = self.api("POST", "/providers", body).await;
        assert_eq!(status, 201, "{res}");
        res
    }

    pub async fn add_key(&self) -> (String, String) {
        let (status, res) = self.api("POST", "/keys", json!({ "name": "test" })).await;
        assert_eq!(status, 201, "{res}");
        (res["key"]["id"].as_str().unwrap().into(), res["secret"].as_str().unwrap().into())
    }

    pub fn chat(&self, key: &str, model: &str) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}/v1/chat/completions?trace=1", self.url))
            .header("x-opnrelai-key", key)
            .header("content-type", "application/json")
            .body(json!({ "model": model, "stream": true, "unknown_field": { "a": 1.5 } }).to_string())
    }

    pub async fn status_for(&self, key: &str) -> u16 {
        self.chat(key, "mock/tiny").send().await.unwrap().status().as_u16()
    }

    pub async fn wait_for_status(&self, key: &str, want: u16) {
        timeout(Duration::from_secs(3), async {
            while self.status_for(key).await != want {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("never returned {want}"));
    }

    pub async fn ok(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, res) = self.api(method, path, body).await;
        assert!(status.is_success(), "{method} {path}: {status} {res}");
        res
    }

    /// The newest log in full, once `count` have been written.
    pub async fn log(&self, count: usize) -> Value {
        for _ in 0..100 {
            let page = self.api("GET", "/logs", Value::Null).await.1;
            let logs = page["logs"].as_array().unwrap();
            if logs.len() >= count {
                assert_eq!(logs.len(), count);
                return self.api("GET", &format!("/logs/{}", logs[0]["id"].as_str().unwrap()), Value::Null).await.1;
            }
            sleep(Duration::from_millis(50)).await;
        }
        panic!("the log never arrived");
    }

    /// Adds someone to an org and signs in as them.
    pub async fn person(&self, email: &str, query: &str, role: Value) -> (Node, String) {
        let mut body = json!({ "email": email, "role": "member" });
        body.as_object_mut().unwrap().extend(role.as_object().unwrap().clone());
        let added = self.ok("POST", &format!("/members{query}"), body).await;
        let link = format!("/invites/{}", added["invite"].as_str().unwrap());
        assert_eq!(self.ok("GET", &link, Value::Null).await["email"], email);
        let accept = |_| {
            let req = self.http.post(format!("{}/api{link}", self.url)).header("content-type", "application/json");
            req.body(json!({ "password": "long enough" }).to_string()).send()
        };
        let res = accept(()).await.unwrap();
        assert_eq!(res.status(), 200);
        let cookie = res.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
        assert_eq!(accept(()).await.unwrap().status(), 400, "a link works once");
        (Node { url: self.url.clone(), http: self.http.clone(), cookie }, added["user_id"].as_str().unwrap().into())
    }
}
