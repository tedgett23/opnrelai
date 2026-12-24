//! End-to-end tests of the relay and the admin API, with mock providers.
mod common;

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use common::*;
use futures_util::StreamExt;
use http::{HeaderMap, StatusCode};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};

/// Provider that records what it receives and streams what the test sends it.
#[derive(Clone, Default)]
struct Mock {
    seen: Arc<Mutex<Vec<(String, HeaderMap, Value)>>>,
    stream: Arc<Mutex<Option<mpsc::Receiver<&'static str>>>>,
}

impl Mock {
    async fn start(&self) -> String {
        async fn chat(State(m): State<Mock>, uri: http::Uri, headers: HeaderMap, body: Bytes) -> Response {
            m.seen.lock().unwrap().push((uri.to_string(), headers, serde_json::from_slice(&body).unwrap()));
            let headers =
                [("content-type", "text/event-stream"), ("set-cookie", "upstream=1"), ("x-ratelimit-remaining", "9")];
            let Some(rx) = m.stream.lock().unwrap().take() else {
                return (headers, "data: [DONE]\n\n").into_response();
            };
            let chunks = futures_util::stream::unfold(rx, |mut rx| async {
                rx.recv().await.map(|s| (Ok::<_, std::io::Error>(s), rx))
            });
            (headers, Body::from_stream(chunks)).into_response()
        }
        // Like OpenRouter, which lists fewer models when it takes the caller for an Anthropic client.
        let models = |headers: HeaderMap| async move {
            let all = json!([{ "id": "tiny" }, { "id": "vendor/big" }]);
            Json(json!({ "data": if headers.contains_key("anthropic-version") { json!([]) } else { all } }))
        };
        let app = Router::new()
            .route("/v1/chat/completions", post(chat))
            .route("/v1/models", get(models))
            .with_state(self.clone());
        format!("{}/v1", serve(app).await)
    }

    fn last(&self) -> (String, HeaderMap, Value) {
        self.seen.lock().unwrap().last().unwrap().clone()
    }
}

#[tokio::test]
async fn setup_login_and_access_control() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    assert_eq!(n.api("GET", "/status", Value::Null).await.1["setup_done"], false);
    assert_eq!(n.api("GET", "/providers", Value::Null).await.0, 401);
    n.setup().await;
    assert_eq!(n.api("GET", "/providers", Value::Null).await.0, 200);
    let again = json!({ "email": "evil@example.com", "password": "long enough" });
    assert_eq!(n.api("POST", "/setup", again).await.0, 409);

    let login = |p: &str| json!({ "email": "ADMIN@example.com", "password": p });
    assert_eq!(n.api("POST", "/login", login("wrong password")).await.0, 400);
    assert_eq!(n.api("POST", "/login", login("long enough")).await.0, 200);

    let cross = n
        .http
        .post(format!("{}/api/keys", n.url))
        .header("cookie", &n.cookie)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .body(r#"{"name":"x"}"#);
    assert_eq!(cross.send().await.unwrap().status(), 403);

    assert_eq!(n.api("POST", "/logout", Value::Null).await.0, 204);
    assert_eq!(n.api("GET", "/providers", Value::Null).await.0, 401, "a logged-out cookie must stop working");
    db.drop().await;
}

#[tokio::test]
async fn relays_requests_and_streams() {
    let (db, mock) = (Db::new().await, Mock::default());
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let created = n.add_provider(&mock.start().await, json!({})).await;
    assert_eq!(created["provider"]["model_count"], 2);
    assert!(!created.to_string().contains("stored-key"));
    let (_, key) = n.add_key().await;

    // Chunks arrive while the provider is still answering.
    let (tx, rx) = mpsc::channel(1);
    *mock.stream.lock().unwrap() = Some(rx);
    tx.send("data: one\n\n").await.unwrap();
    let res = n.chat(&key, "mock/tiny").header("cookie", "private=1").send().await.unwrap();
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["x-ratelimit-remaining"], "9");
    assert!(!res.headers().contains_key("set-cookie"));
    let mut body = res.bytes_stream();
    assert_eq!(timeout(Duration::from_secs(2), body.next()).await.unwrap().unwrap().unwrap(), "data: one\n\n");
    // When the client leaves, the provider's stream is closed too.
    drop(body);
    timeout(Duration::from_secs(3), tx.closed()).await.expect("upstream request was not cancelled");
    let log = n.log(1).await;
    assert_eq!(log["error"], "The client disconnected");

    let (uri, headers, sent) = mock.last();
    assert_eq!(uri, "/v1/chat/completions?trace=1");
    assert_eq!(headers["authorization"], "Bearer stored-key");
    assert!(!headers.contains_key("cookie") && !headers.contains_key("x-opnrelai-key"));
    let usage = json!({ "include_usage": true });
    assert_eq!(
        sent,
        json!({ "stream_options": usage, "model": "tiny", "stream": true, "unknown_field": { "a": 1.5 } })
    );

    // A bare name works when a provider lists it, including names with a slash.
    for (asked, want) in
        [("tiny", 200), ("vendor/big", 200), ("mock/unlisted", 200), ("nope", 404), ("other/tiny", 404)]
    {
        assert_eq!(n.chat(&key, asked).send().await.unwrap().status(), want, "{asked}");
    }
    assert_eq!(n.status_for("sk-opn-wrong").await, 401);
    let huge = n.chat(&key, "tiny").body(vec![b' '; 2 * 1024 * 1024]).send().await.unwrap();
    assert_eq!(huge.status(), 413);
    db.drop().await;
}

#[tokio::test]
async fn forwards_authorization_only_after_confirmation() {
    let (db, mock) = (Db::new().await, Mock::default());
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let url = mock.start().await;
    let refused = json!({ "name": "mock", "kind": "custom", "base_url": url, "forward_headers": ["Authorization"] });
    assert_eq!(n.api("POST", "/providers", refused).await.0, 400);
    n.add_provider(&url, json!({ "forward_headers": ["Authorization"], "acknowledge_sensitive": true })).await;
    let (_, key) = n.add_key().await;
    n.chat(&key, "tiny").header("authorization", "Bearer theirs").send().await.unwrap();
    assert_eq!(mock.last().1["authorization"], "Bearer theirs");
    n.chat(&key, "tiny").header("authorization", format!("Bearer {key}")).send().await.unwrap();
    assert_eq!(mock.last().1["authorization"], "Bearer stored-key");
    db.drop().await;
}

#[tokio::test]
async fn nodes_share_changes_and_the_master_key() {
    let (db, mock) = (Db::new().await, Mock::default());
    // Starting together must not race on migrations.
    let (a, b) = tokio::join!(db.node(KEY_A), db.node(KEY_A));
    let (mut a, b) = (a.unwrap(), b.unwrap());
    a.setup().await;
    a.add_provider(&mock.start().await, json!({})).await;
    let (id, key) = a.add_key().await;
    assert_eq!(a.status_for(&key).await, 200, "the node that made the change has it at once");
    b.wait_for_status(&key, 200).await;
    assert_eq!(a.api("PATCH", &format!("/keys/{id}"), json!({ "enabled": false })).await.0, 200);
    assert_eq!(a.status_for(&key).await, 401);
    b.wait_for_status(&key, 401).await;

    let err = db.node(KEY_B).await.err().expect("a different master key must be refused");
    assert!(err.to_string().contains("master key"), "{err}");
    db.drop().await;
}

/// A provider that answers each request with whatever `reply` returns.
async fn provider(reply: impl Fn(&str, &HeaderMap, Value) -> Response + Clone + Send + Sync + 'static) -> String {
    let handler = move |uri: http::Uri, headers: HeaderMap, body: Bytes| {
        let reply = reply.clone();
        async move {
            if uri.path().ends_with("/models") {
                return Json(json!({ "data": [{ "id": "tiny" }] })).into_response();
            }
            reply(uri.path(), &headers, serde_json::from_slice(&body).unwrap())
        }
    };
    format!("{}/v1", serve(Router::new().fallback(handler)).await)
}

fn sse(events: &[Value]) -> Response {
    let text: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    ([("content-type", "text/event-stream")], text).into_response()
}

impl Node {
    async fn named_provider(&self, name: &str, kind: &str, url: &str, keys: &[&str]) -> String {
        let keys: Vec<_> = keys.iter().map(|k| json!({ "key": k })).collect();
        let res = self.add_provider(url, json!({ "name": name, "kind": kind, "keys": keys })).await;
        res["provider"]["id"].as_str().unwrap().into()
    }

    async fn post(&self, path: &str, headers: &[(&str, &str)], body: Value) -> (StatusCode, String) {
        let mut req = self.http.post(format!("{}/v1{path}", self.url)).body(body.to_string());
        for (n, v) in headers {
            req = req.header(*n, *v);
        }
        let res = req.send().await.unwrap();
        (res.status(), res.text().await.unwrap())
    }
}

#[tokio::test]
async fn falls_back_between_keys_and_providers() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let broken = provider(|_, _, _| StatusCode::INTERNAL_SERVER_ERROR.into_response()).await;
    let picky = provider(|_, headers, body| {
        if headers["authorization"] != "Bearer good" {
            return (StatusCode::UNAUTHORIZED, Json(json!({ "error": { "message": "bad key sk-secret" } })))
                .into_response();
        }
        if body["bad"] == true {
            let e = json!({ "error": { "message": "too long", "code": "context_length_exceeded" } });
            return (StatusCode::BAD_REQUEST, Json(e)).into_response();
        }
        Json(json!({ "choices": [], "model": body["model"] })).into_response()
    })
    .await;
    let first = n.named_provider("first", "custom", &broken, &["k"]).await;
    let second = n.named_provider("second", "custom", &picky, &["revoked", "good"]).await;
    let targets = json!([
        { "provider_id": first, "model": "a", "tier": 0 },
        { "provider_id": second, "model": "b", "tier": 1 },
    ]);
    assert_eq!(n.api("POST", "/routes", json!({ "name": "smart", "targets": targets })).await.0, 201);
    let (_, key) = n.add_key().await;
    let auth = format!("Bearer {key}");
    let auth = [("authorization", auth.as_str())];

    // The order of the two keys is random, but a rejected one must never reach the client.
    for _ in 0..6 {
        let (status, body) = n.post("/chat/completions", &auth, json!({ "model": "smart" })).await;
        assert_eq!((status.as_u16(), body.contains("\"b\"")), (200, true), "{body}");
    }
    let log = n.log(6).await;
    assert_eq!(
        (&log["requested_model"], &log["provider"], &log["model"]),
        (&json!("smart"), &json!("second"), &json!("b"))
    );

    // The provider's own error comes through whole, and is not retried.
    let (status, body) = n.post("/chat/completions", &auth, json!({ "model": "second/b", "bad": true })).await;
    assert_eq!(status, 400);
    assert!(body.contains("context_length_exceeded"));

    let (status, body) = n.post("/chat/completions", &auth, json!({ "model": "first/a" })).await;
    assert_eq!(status, 500, "{body}");
    let log = n.log(8).await;
    assert_eq!(log["attempts"].as_array().unwrap().len(), 2, "a lone key gets one retry");

    let bad_only = n.named_provider("bad", "custom", &picky, &["revoked"]).await;
    let (status, body) = n.post("/chat/completions", &auth, json!({ "model": "bad/b" })).await;
    assert_eq!(status, 502);
    assert!(!body.contains("sk-secret"), "{body}");
    assert_eq!(n.api("DELETE", &format!("/providers/{bad_only}"), Value::Null).await.0, 204);
    db.drop().await;
}

#[tokio::test]
async fn translates_between_openai_and_anthropic() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let anthropic = provider(|path, headers, body| {
        assert_eq!(path, "/v1/messages");
        assert_eq!(headers["x-api-key"], "ant");
        assert_eq!(headers["anthropic-version"], "2023-06-01");
        assert!(!headers.contains_key("authorization"));
        let usage = json!({ "input_tokens": 1000, "cache_read_input_tokens": 9000, "output_tokens": 100 });
        if body["stream"] != true {
            return Json(json!({ "id": "m", "content": [{ "type": "text", "text": "Hello" }], "stop_reason": "end_turn", "usage": usage })).into_response();
        }
        sse(&[
            json!({ "type": "message_start", "message": { "id": "m", "role": "assistant", "content": [], "usage": usage } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Hello" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 100 } }),
            json!({ "type": "message_stop" }),
        ])
    })
    .await;
    let openai = provider(|path, _, body| {
        assert_eq!(path, "/v1/chat/completions");
        assert_eq!(body["messages"], json!([{ "role": "user", "content": "Hi" }]));
        sse(&[
            json!({ "id": "c", "choices": [{ "index": 0, "delta": { "content": "Hey" }, "finish_reason": null }] }),
            json!({ "id": "c", "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }] }),
            json!({ "id": "c", "choices": [], "usage": { "prompt_tokens": 7, "completion_tokens": 2 } }),
        ])
    })
    .await;
    n.named_provider("ant", "anthropic", &anthropic, &["ant"]).await;
    n.named_provider("local", "custom", &openai, &[]).await;
    let (_, key) = n.add_key().await;
    let bearer = format!("Bearer {key}");
    let ask = |model: &str, stream: bool| json!({ "model": model, "stream": stream, "max_tokens": 50, "messages": [{ "role": "user", "content": "Hi" }] });

    // OpenAI client, Anthropic model.
    let auth = [("authorization", bearer.as_str())];
    let (status, body) = n.post("/chat/completions", &auth, ask("ant/claude-haiku-4-5", false)).await;
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!((status.as_u16(), &body["choices"][0]["message"]["content"]), (200, &json!("Hello")));
    let log = n.log(1).await;
    // 1000 at $1, 9000 at $0.10 and 100 at $5 per million.
    assert_eq!((&log["input_tokens"], &log["cost_nanos"]), (&json!(10_000), &json!(2_400_000)));
    let (_, body) = n.post("/chat/completions", &auth, ask("ant/claude-haiku-4-5", true)).await;
    assert!(body.contains(r#""content":"Hello""#) && body.ends_with("data: [DONE]\n\n"), "{body}");
    assert!(!body.contains("prompt_tokens"), "the client did not ask for usage");
    let log = n.log(2).await;
    assert_eq!((&log["cost_nanos"], &log["error"], &log["streamed"]), (&json!(2_400_000), &Value::Null, &json!(true)));

    // Anthropic client, OpenAI-compatible model.
    let auth = [("x-api-key", key.as_str()), ("anthropic-version", "2023-06-01")];
    let (_, body) = n.post("/messages", &auth, ask("local/tiny", true)).await;
    assert!(body.contains("event: content_block_delta") && body.contains("event: message_stop"), "{body}");
    let log = n.log(3).await;
    assert_eq!((&log["output_tokens"], &log["cost_nanos"]), (&json!(2), &Value::Null), "no price is known for it");

    let (status, body) = n.post("/messages", &[("x-api-key", "sk-opn-wrong")], ask("local/tiny", true)).await;
    assert_eq!(status, 401);
    assert!(body.starts_with(r#"{"type":"error","error":{"type":"authentication_error""#), "{body}");
    let (status, _) = n.post("/responses", &[("x-api-key", key.as_str())], json!({ "model": "ant/x" })).await;
    assert_eq!(status, 400);
    db.drop().await;
}

#[tokio::test]
async fn knows_how_providers_differ() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    // Says which endpoint was called, and with what.
    let echo = |path: &str, headers: &HeaderMap, body: Value| {
        let key = ["authorization", "x-api-key"].iter().find_map(|h| headers.get(*h)).unwrap().to_str().unwrap();
        let said = json!({ "path": path, "key": key, "body": body }).to_string();
        if path.ends_with("/messages") {
            let content = json!([{ "type": "text", "text": said }]);
            return Json(json!({ "id": "m", "content": content, "stop_reason": "end_turn" })).into_response();
        }
        Json(json!({ "id": "c", "choices": [{ "index": 0, "message": { "role": "assistant", "content": said } }] }))
            .into_response()
    };
    let url = provider(echo).await;
    let root = url.trim_end_matches("/v1");
    n.named_provider("aws", "bedrock", &url, &["k"]).await;
    n.named_provider("mistral", "mistral", &url, &["k"]).await;
    n.named_provider("gemini", "gemini", &url, &["k"]).await;
    let (_, key) = n.add_key().await;
    let auth = format!("Bearer {key}");
    let ask = async |model: &str, extra: Value| -> Value {
        let mut body = json!({ "model": model, "messages": [{ "role": "user", "content": "Hi" }] });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (status, body) = n.post("/chat/completions", &[("authorization", &auth)], body).await;
        assert_eq!(status, 200, "{body}");
        let body: Value = serde_json::from_str(&body).unwrap();
        serde_json::from_str(body["choices"][0]["message"]["content"].as_str().unwrap()).unwrap()
    };
    for (model, path) in [
        ("aws/anthropic.claude-opus-5", "/anthropic/v1/messages"),
        ("aws/openai.gpt-6-astra", "/openai/v1/chat/completions"),
        ("aws/openai.gpt-oss-120b", "/v1/chat/completions"),
    ] {
        let got = ask(model, json!({})).await;
        assert_eq!((&got["path"], &got["key"]), (&json!(path), &json!("Bearer k")));
    }
    // Codex shortens its conversations here.
    let compact = json!({ "model": "mistral/x", "input": [] });
    let (status, body) = n.post("/responses/compact", &[("authorization", &auth)], compact).await;
    assert_eq!((status.as_u16(), body.contains("/v1/responses/compact")), (200, true), "{body}");
    let got = ask("mistral/x", json!({ "stream_options": {}, "max_completion_tokens": 5 })).await;
    assert_eq!((&got["body"]["max_tokens"], &got["body"]["stream_options"]), (&json!(5), &Value::Null));
    let call = json!({ "id": "a", "type": "function", "function": { "name": "f", "arguments": "{}" } });
    let messages = json!([{ "role": "assistant", "tool_calls": [call] }]);
    let got = ask("gemini/x", json!({ "messages": messages })).await;
    assert!(got["body"]["messages"][0]["tool_calls"][0]["extra_content"]["google"]["thought_signature"].is_string());

    // Azure cannot say what was deployed there, so it has to be named.
    let mut azure = json!({ "name": "azure", "kind": "azure", "base_url": root, "keys": [{ "key": "k" }] });
    assert_eq!(n.api("POST", "/providers", azure.clone()).await.0, 400);
    azure["models"] = json!(["mine", " claude-opus-5 ", "mine", ""]);
    let (_, res) = n.api("POST", "/providers", azure).await;
    assert_eq!((&res["provider"]["model_count"], &res["warning"]), (&json!(2), &Value::Null));
    assert_eq!(res["provider"]["base_url"], format!("{root}/openai/v1"));
    assert_eq!(ask("azure/mine", json!({})).await["path"], "/openai/v1/chat/completions");
    let got = ask("azure/claude-opus-5", json!({})).await;
    assert_eq!((&got["path"], &got["key"]), (&json!("/anthropic/v1/messages"), &json!("k")));
    let id = res["provider"]["id"].as_str().unwrap();
    let (_, res) = n.api("PATCH", &format!("/providers/{id}"), json!({ "models": ["other"] })).await;
    assert_eq!((&res["model_count"], &res["example_model"]), (&json!(1), &json!("other")));

    // Google answers a bad key with a 400, in a list.
    let google = provider(|_, _, _| {
        let e = json!([{ "error": { "code": 400, "message": "Please pass a valid API key" } }]);
        (StatusCode::BAD_REQUEST, Json(e)).into_response()
    })
    .await;
    n.named_provider("google", "gemini", &google, &["revoked"]).await;
    let (status, body) = n.post("/chat/completions", &[("authorization", &auth)], json!({ "model": "google/x" })).await;
    assert_eq!((status.as_u16(), body.contains("rejected the API key")), (502, true), "{body}");

    // Ollama is asked how much each model can read.
    let ollama = |uri: http::Uri, body: Bytes| async move {
        Json(match uri.path() {
            "/v1/models" => json!({ "data": [{ "id": "small" }, { "id": "running" }] }),
            "/api/ps" => json!({ "models": [{ "name": "running", "context_length": 4096 }] }),
            "/api/show" => {
                assert!(serde_json::from_slice::<Value>(&body).unwrap()["model"].is_string());
                json!({ "model_info": { "llama.context_length": 131072 } })
            }
            other => panic!("{other}"),
        })
    };
    let ollama = serve(Router::new().fallback(ollama)).await;
    n.named_provider("ollama", "ollama", &ollama, &[]).await;
    let (_, options) = n.api("GET", "/chats/options", Value::Null).await;
    let size =
        |id: &str| options["models"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap()["context"].clone();
    assert_eq!((size("ollama/small"), size("ollama/running")), (json!(131_072), json!(4096)));
    db.drop().await;
}

#[tokio::test]
async fn logs_content_only_when_switched_on() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let url = provider(|_, _, body| {
        assert_eq!(body["stream_options"]["include_usage"], true);
        sse(&[
            json!({ "id": "c", "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Sec" }, "finish_reason": null }], "usage": null }),
            json!({ "id": "c", "choices": [{ "index": 0, "delta": { "content": "ret" }, "finish_reason": "stop" }], "usage": null }),
            json!({ "id": "c", "choices": [], "usage": { "prompt_tokens": 1_000_000, "completion_tokens": 0 } }),
        ])
    })
    .await;
    let id = n.named_provider("local", "custom", &url, &[]).await;
    let price = json!({ "model": "tiny", "price": { "input": 3.0, "output": 1.0 } });
    assert_eq!(n.api("PUT", &format!("/providers/{id}/models"), price).await.0, 204);
    let (_, key) = n.add_key().await;
    let headers = [("x-opnrelai-key", key.as_str()), ("x-team", "blue"), ("cookie", "private")];
    let ask = json!({ "model": "tiny", "stream": true, "messages": [{ "role": "user", "content": "Classified" }] });

    let (_, body) = n.post("/chat/completions", &headers, ask.clone()).await;
    assert!(!body.contains("1000000"), "the usage chunk we asked for stays hidden: {body}");
    let log = n.log(1).await;
    assert_eq!(log["cost_nanos"], 3_000_000_000_i64);
    assert_eq!((&log["request"], &log["response"], &log["headers"]), (&Value::Null, &Value::Null, &Value::Null));

    assert_eq!(n.api("PATCH", "/settings", json!({ "log_content": true, "log_headers": true })).await.0, 200);
    n.post("/chat/completions", &headers, ask).await;
    let log = n.log(2).await;
    assert!(log["request"].as_str().unwrap().contains("Classified"));
    let listed = n.ok("GET", "/logs", Value::Null).await;
    assert_eq!((&listed["logs"][0]["preview"], &listed["logs"][1]["preview"]), (&json!("Classified"), &Value::Null));
    let response: Value = serde_json::from_str(log["response"].as_str().unwrap()).unwrap();
    assert_eq!(response["choices"][0]["message"], json!({ "role": "assistant", "content": "Secret" }));
    let logged = log["headers"].as_str().unwrap();
    assert!(logged.contains("blue") && !logged.contains("private") && !logged.contains(&key), "{logged}");

    for range in ["1h", "24h", "7d", "30d"] {
        let (status, stats) = n.api("GET", &format!("/stats?range={range}&tz=America/New_York"), Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(
            (&stats["totals"]["requests"], &stats["totals"]["cost_nanos"]),
            (&json!(2), &json!(6_000_000_000_i64))
        );
        let series = stats["series"].as_array().unwrap();
        assert_eq!(
            series.len(),
            match range {
                "1h" => 12,
                "24h" => 24,
                "7d" => 7,
                _ => 30,
            }
        );
        assert_eq!(
            series.last().unwrap()["requests"].as_i64().unwrap()
                + series[series.len() - 2]["requests"].as_i64().unwrap(),
            2
        );
        assert_eq!(stats["models"][0]["name"], "local/tiny");
    }
    let filtered = n.api("GET", "/logs?q=TIN&status=error", Value::Null).await.1;
    assert_eq!(filtered["logs"], json!([]));
    let page = n.api("GET", &format!("/logs?before={}", log["id"].as_str().unwrap()), Value::Null).await.1;
    assert_eq!(page["logs"].as_array().unwrap().len(), 1);
    db.drop().await;
}

/// Answers every chat with 1000 input tokens and no output.
async fn thousand_tokens() -> String {
    provider(|_, _, _| {
        Json(json!({ "choices": [], "usage": { "prompt_tokens": 1000, "completion_tokens": 0 } })).into_response()
    })
    .await
}

impl Node {
    async fn ask(&self, key: &str, model: &str) -> u16 {
        let ask = json!({ "model": model, "messages": [{ "role": "user", "content": "Hi" }] });
        self.post("/chat/completions", &[("x-opnrelai-key", key)], ask).await.0.as_u16()
    }
}

#[tokio::test]
async fn policies_and_keys_narrow_the_models() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let url = thousand_tokens().await;
    let (a, b) = (n.named_provider("a", "custom", &url, &[]).await, n.named_provider("b", "custom", &url, &[]).await);
    let targets = json!([{ "provider_id": a, "model": "x", "tier": 0 }, { "provider_id": b, "model": "x", "tier": 1 }]);
    n.ok("POST", "/routes", json!({ "name": "both", "targets": targets })).await;
    let id = |v: Value| v["id"].as_str().unwrap().to_string();
    let team = id(n.ok("POST", "/teams", json!({ "name": "Support" })).await);
    let made = n.ok("POST", "/keys", json!({ "name": "k", "team_id": team, "models": ["b/*", "a/tiny"] })).await;
    let key = made["secret"].as_str().unwrap();
    for (model, want) in [("a/tiny", 200), ("a/other", 403), ("b/other", 200), ("both", 200), ("c/x", 404)] {
        assert_eq!(n.ask(key, model).await, want, "{model}");
    }
    assert_eq!(n.log(5).await["error"], "No provider offers the model `c/x`");

    let policy =
        |models: Value, teams: Value| json!({ "name": "Some", "models": models, "tools": null, "teams": teams });
    let some = id(n.ok("POST", "/policies", policy(json!(["b/*"]), json!([team]))).await);
    let path = format!("/policies/{some}");
    // A bare name finds the provider that is allowed, though the other one is older.
    for (model, want) in [("a/tiny", 403), ("tiny", 200), ("b/other", 200), ("both", 200)] {
        assert_eq!(n.ask(key, model).await, want, "{model}");
    }
    let list = n.http.get(format!("{}/v1/models", n.url)).header("x-opnrelai-key", key).send().await.unwrap();
    let list: Value = serde_json::from_slice(&list.bytes().await.unwrap()).unwrap();
    let ids: Vec<_> = list["data"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["both", "b/tiny"]);

    n.ok("PUT", &path, policy(json!([]), json!([team]))).await;
    assert_eq!(n.ask(key, "b/other").await, 403, "an empty list allows nothing");
    n.ok("PUT", &path, policy(Value::Null, json!([team]))).await;
    assert_eq!(n.ask(key, "a/tiny").await, 200);

    // Everyone else has the default policy, and so do teams that lose theirs.
    let all = n.ok("GET", "/policies", Value::Null).await;
    let default = id(all[0].clone());
    assert_eq!(
        (&all[0]["is_default"], &all[0]["teams"], &all[1]["teams"][0]["id"]),
        (&json!(true), &json!([]), &json!(team))
    );
    let of_org = n.add_key().await.1;
    n.ok("PUT", &format!("/policies/{default}"), json!({ "name": "Rest", "models": ["a/tiny"], "tools": null })).await;
    assert_eq!((n.ask(&of_org, "a/tiny").await, n.ask(&of_org, "b/tiny").await), (200, 403));
    assert_eq!(n.ask(key, "b/tiny").await, 200);
    assert_eq!(n.api("DELETE", &path, Value::Null).await.0, 400, "a team still has it");
    assert_eq!(n.api("DELETE", &format!("/policies/{default}"), Value::Null).await.0, 400);
    n.ok("PATCH", &format!("/teams/{team}"), json!({ "policy_id": null })).await;
    assert_eq!((n.ask(key, "a/tiny").await, n.ask(key, "b/tiny").await), (200, 403));

    // Whoever is in several teams says which one pays, and gets what that one may use.
    let other = id(n.ok("POST", "/teams", json!({ "name": "Other" })).await);
    n.ok("PUT", &path, policy(json!(["b/*"]), json!([other]))).await;
    let (ann, ann_id) = n.person("ann@example.com", "", json!({})).await;
    for t in [&team, &other] {
        n.ok("PUT", &format!("/teams/{t}/members/{ann_id}"), json!({ "role": "member" })).await;
    }
    let unclear = json!({ "name": "mine", "personal": true });
    assert_eq!(ann.api("POST", "/keys", unclear.clone()).await.0, 400);
    let mine = ann.ok("POST", "/keys", json!({ "name": "mine", "personal": true, "team_id": other })).await;
    let (own, own_id) = (mine["secret"].as_str().unwrap(), id(mine["key"].clone()));
    let for_team = ann.ok("POST", "/keys", json!({ "name": "t", "personal": true, "team_id": team })).await;
    let for_team = for_team["secret"].as_str().unwrap();
    assert_eq!((n.ask(own, "a/tiny").await, n.ask(own, "b/tiny").await), (403, 200));
    let pay = |t: &str| json!({ "team_id": t });
    let edited = ann.ok("PATCH", &format!("/keys/{own_id}"), pay(&team)).await;
    assert_eq!((&edited["team_id"], n.ask(own, "a/tiny").await, n.ask(own, "b/tiny").await), (&json!(team), 200, 403));
    assert_eq!(n.api("PATCH", &format!("/keys/{own_id}"), pay(&other)).await.0, 403, "not theirs");
    ann.ok("PATCH", &format!("/keys/{own_id}"), pay(&other)).await;
    assert_eq!((n.ask(for_team, "a/tiny").await, n.ask(for_team, "b/tiny").await), (200, 403));

    // The picker offers what the key could use, to those who may ask.
    let offered =
        async |who: &Node, q: String| who.ok("GET", &format!("/models{q}"), Value::Null).await["models"].clone();
    assert_eq!(offered(&ann, String::new()).await, json!(["a/tiny", "b/tiny"]));
    assert_eq!(offered(&ann, format!("?key=true&user={ann_id}&team={other}")).await, json!(["b/tiny"]));
    assert_eq!(offered(&n, format!("?key=true&team={team}")).await, json!(["a/tiny"]));
    assert_eq!(offered(&n, "?key=true".into()).await, json!(["a/tiny"]));
    for q in ["key=true".into(), format!("key=true&team={team}"), format!("key=true&user={}", uuid::Uuid::now_v7())] {
        assert_eq!(ann.api("GET", &format!("/models?{q}"), Value::Null).await.0, 404, "{q}");
    }

    // People decide about their own keys, but not about policies or teams.
    ann.ok("PATCH", &format!("/keys/{own_id}"), json!({ "models": ["b/*", "a/other"] })).await;
    assert_eq!((n.ask(own, "a/tiny").await, n.ask(own, "a/other").await, n.ask(own, "b/tiny").await), (403, 403, 200));
    for (method, path, body) in [
        ("GET", "/policies".into(), Value::Null),
        ("PUT", path.clone(), policy(Value::Null, Value::Null)),
        ("POST", "/policies".into(), policy(Value::Null, Value::Null)),
        ("DELETE", path.clone(), Value::Null),
    ] {
        assert_eq!(ann.api(method, &path, body).await.0, 403, "{method} {path}");
    }
    n.ok("PUT", &format!("/teams/{team}/members/{ann_id}"), json!({ "role": "admin" })).await;
    assert_eq!(ann.api("PATCH", &format!("/teams/{team}"), json!({ "policy_id": some })).await.0, 403);

    // Policies stay within their org.
    let second = id(n.ok("POST", "/orgs", json!({ "name": "Second" })).await);
    let theirs = n.ok("GET", &format!("/policies?org={second}"), Value::Null).await;
    assert_eq!((theirs.as_array().unwrap().len(), &theirs[0]["models"]), (1, &Value::Null));
    let theirs = id(theirs[0].clone());
    assert_eq!(n.api("PATCH", &format!("/teams/{team}"), json!({ "policy_id": theirs })).await.0, 400);
    assert_eq!(n.api("PUT", &format!("/policies/{theirs}"), policy(Value::Null, Value::Null)).await.0, 404);
    let foreign = id(n.ok("POST", &format!("/teams?org={second}"), json!({ "name": "Theirs" })).await);
    assert_eq!(n.api("PUT", &path, policy(Value::Null, json!([other, foreign]))).await.0, 400);
    assert_eq!(n.ask(for_team, "b/tiny").await, 403, "a refused change leaves nothing behind");
    n.ok("DELETE", &format!("/teams/{other}"), Value::Null).await;
    n.ok("DELETE", &path, Value::Null).await;
    n.ok("DELETE", &format!("/orgs/{second}"), Value::Null).await;
    db.drop().await;
}

#[tokio::test]
async fn each_person_in_a_team_has_their_share() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    n.named_provider("p", "custom", &thousand_tokens().await, &[]).await;
    let team = n.ok("POST", "/teams", json!({ "name": "Kids" })).await["id"].as_str().unwrap().to_string();
    let limit = |amount: i64, strict: bool, each: bool| json!({ "metric": "requests", "period": "month", "amount": amount, "strict": strict, "per_person": each });
    let mut people = vec![];
    for name in ["ann", "bob"] {
        let (who, id) = n.person(&format!("{name}@example.com"), "", json!({})).await;
        n.ok("PUT", &format!("/teams/{team}/members/{id}"), json!({ "role": "member" })).await;
        let key = async |body: Value| who.ok("POST", "/keys", body).await["secret"].as_str().unwrap().to_string();
        people.push([
            key(json!({ "name": "t", "personal": true, "team_id": team })).await,
            key(json!({ "name": "own", "personal": true })).await,
        ]);
    }
    let of_team = n.ok("POST", "/keys", json!({ "name": "shared", "team_id": team })).await["secret"].clone();
    for strict in [false, true] {
        n.ok("PATCH", &format!("/teams/{team}"), json!({ "limits": [] })).await;
        let limits = json!([limit(2, strict, true), limit(20, false, false)]);
        n.ok("PATCH", &format!("/teams/{team}"), json!({ "limits": limits })).await;
        // It covers everything someone does for themselves, whichever key they use.
        for [first, second] in &people {
            let got = [n.ask(first, "p/m").await, n.ask(second, "p/m").await, n.ask(first, "p/m").await];
            assert_eq!(got, [200, 200, 429], "strict: {strict}");
        }
        for _ in 0..3 {
            assert_eq!(n.ask(of_team.as_str().unwrap(), "p/m").await, 200, "nobody's share");
        }
    }
    let used = async || {
        let teams = n.ok("GET", "/teams", Value::Null).await;
        let member = n.ok("GET", "/members", Value::Null).await[1].clone();
        let each = teams[0]["limits"].as_array().unwrap().iter().find(|l| l["per_person"] == true).cloned().unwrap();
        (each["used"].clone(), member["shares"][0]["used"].clone(), member["shares"][0]["team"].clone())
    };
    assert_eq!(used().await, (json!(2), json!(2), json!("Kids")));

    // A key from before its owner was in a team does not get around the team's budget.
    let (cat, cat_id) = n.person("cat@example.com", "", json!({})).await;
    let early = cat.ok("POST", "/keys", json!({ "name": "early", "personal": true })).await;
    assert_eq!(early["key"]["team"], Value::Null);
    let early = early["secret"].as_str().unwrap();
    // Taken away first, so counting starts over.
    for limits in [json!([]), json!([limit(1, true, false)])] {
        n.ok("PATCH", &format!("/teams/{team}"), json!({ "limits": limits })).await;
    }
    assert_eq!((n.ask(early, "p/m").await, n.ask(early, "p/m").await), (200, 200));
    n.ok("PUT", &format!("/teams/{team}/members/{cat_id}"), json!({ "role": "member" })).await;
    assert_eq!(cat.ok("GET", "/keys", Value::Null).await[0]["team"], "Kids");
    assert_eq!((n.ask(early, "p/m").await, n.ask(early, "p/m").await), (200, 429));
    let listed = cat.ok("GET", "/keys", Value::Null).await;
    assert_eq!((&listed[0]["limits"], &listed[0]["limited_by"]), (&json!([]), &json!(["team"])));
    // From then on it is like any other key of the team, and goes when they leave.
    n.ok("DELETE", &format!("/teams/{team}/members/{cat_id}"), Value::Null).await;
    assert_eq!((cat.ok("GET", "/keys", Value::Null).await, n.ask(early, "p/m").await), (json!([]), 401));
    let nobody = json!({ "limits": [limit(2, false, true)] });
    let org = n.ok("GET", "/orgs", Value::Null).await[0]["id"].as_str().unwrap().to_string();
    assert_eq!(n.api("PATCH", &format!("/orgs/{org}"), nobody).await.0, 400);
    db.drop().await;
}

#[tokio::test]
async fn budgets_and_rate_limits_hold_across_nodes() {
    let db = Db::new().await;
    let (a, b) = tokio::join!(db.node(KEY_A), db.node(KEY_A));
    let (mut a, mut b) = (a.unwrap(), b.unwrap());
    a.setup().await;
    b.cookie = a.cookie.clone();
    let p = a.named_provider("p", "custom", &thousand_tokens().await, &[]).await;
    // $1 per request.
    let price = json!({ "model": "m", "price": { "input": 1000.0, "output": 0.0 } });
    a.ok("PUT", &format!("/providers/{p}/models"), price).await;
    let org = a.ok("GET", "/orgs", Value::Null).await[0]["id"].as_str().unwrap().to_string();
    let limit = |metric: &str, amount: i64, strict: bool| json!({ "metric": metric, "period": "month", "amount": amount, "strict": strict });

    // The org's budget holds for a key without limits of its own, on both nodes.
    a.ok("PATCH", &format!("/orgs/{org}"), json!({ "limits": [limit("cost", 3_000_000_000, false)] })).await;
    let (_, key) = a.add_key().await;
    for _ in 0..3 {
        assert_eq!(a.ask(&key, "p/m").await, 200);
    }
    let (status, body) = a.post("/chat/completions", &[("x-opnrelai-key", &key)], json!({ "model": "p/m" })).await;
    assert_eq!(status, 429);
    assert!(
        body.contains("insufficient_quota") && body.contains("organization Default") && body.contains("$3"),
        "{body}"
    );
    timeout(Duration::from_secs(3), async {
        while b.ask(&key, "p/m").await != 429 {
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the other node never learned that the budget is spent");
    // Raising it keeps what was used.
    a.ok("PATCH", &format!("/orgs/{org}"), json!({ "limits": [limit("cost", 100_000_000_000, false)] })).await;
    assert!(a.ok("GET", "/orgs", Value::Null).await[0]["limits"][0]["used"].as_i64().unwrap() >= 3_000_000_000);
    assert_eq!(a.ask(&key, "p/m").await, 200);

    // A strict limit is exact however the requests are spread.
    let made = a.ok("POST", "/keys", json!({ "name": "s", "limits": [limit("requests", 10, true)] })).await;
    let strict = made["secret"].as_str().unwrap().to_string();
    b.wait_for_status("sk-opn-wrong", 401).await;
    timeout(Duration::from_secs(3), async {
        while b
            .http
            .get(format!("{}/v1/models", b.url))
            .header("x-opnrelai-key", &strict)
            .send()
            .await
            .unwrap()
            .status()
            != 200
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let results = futures_util::future::join_all(
        (0..40).map(|i| if i % 2 == 0 { a.ask(&strict, "p/m") } else { b.ask(&strict, "p/m") }),
    )
    .await;
    assert_eq!(results.iter().filter(|s| **s == 200).count(), 10, "{results:?}");

    let made = a.ok("POST", "/keys", json!({ "name": "t", "limits": [limit("tokens", 2000, false)] })).await;
    let tokens = made["secret"].as_str().unwrap();
    let results = [a.ask(tokens, "p/m").await, a.ask(tokens, "p/m").await, a.ask(tokens, "p/m").await];
    assert_eq!(results, [200, 200, 429]);
    let bad = json!({ "name": "z", "limits": [limit("tokens", 0, false)] });
    assert_eq!(a.api("POST", "/keys", bad).await.0, 400);
    db.drop().await;
}

#[tokio::test]
async fn people_only_reach_what_their_role_allows() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    n.named_provider("p", "custom", &thousand_tokens().await, &[]).await;
    n.ok("PATCH", "/settings", json!({ "log_content": true })).await;
    let team = n.ok("POST", "/teams", json!({ "name": "Support" })).await["id"].as_str().unwrap().to_string();
    let (ann, ann_id) = n.person("ann@example.com", "", json!({})).await;
    let (bob, bob_id) = n.person("bob@example.com", "", json!({})).await;
    let status = |n: &Node, method: &'static str, path: String, body: Value| {
        let n = Node { url: n.url.clone(), http: n.http.clone(), cookie: n.cookie.clone() };
        async move { n.api(method, &path, body).await.0.as_u16() }
    };

    // An ordinary member has their own keys and logs, and nothing else.
    for path in ["/providers", "/routes", "/orgs", "/users", "/members", "/audit"] {
        assert_eq!(status(&ann, "GET", path.into(), Value::Null).await, 403, "{path}");
    }
    assert_eq!(status(&ann, "POST", "/keys".into(), json!({ "name": "shared" })).await, 403);
    let capped = json!({ "name": "mine", "personal": true, "limits": [{ "metric": "requests", "period": "month", "amount": 5 }] });
    let own = ann.ok("POST", "/keys", capped).await;
    let (own_id, own) = (own["key"]["id"].as_str().unwrap(), own["secret"].as_str().unwrap());
    assert_eq!(status(&n, "PATCH", format!("/keys/{own_id}"), json!({ "limits": [] })).await, 200);
    assert_eq!(n.ask(own, "p/m").await, 200);
    let (_, org_key) = n.add_key().await;
    assert_eq!(n.ask(&org_key, "p/m").await, 200);
    let other = n.log(2).await["id"].as_str().unwrap().to_string();
    assert_eq!(status(&ann, "GET", format!("/logs/{other}"), Value::Null).await, 404);
    let seen = ann.log(1).await;
    assert_eq!((&seen["key_name"], seen["request"].is_string()), (&json!("mine"), true));
    assert_eq!(ann.ok("GET", "/stats", Value::Null).await["totals"]["requests"], 1);
    assert_eq!(ann.ok("GET", "/keys", Value::Null).await.as_array().unwrap().len(), 1);

    // A team admin runs their team, but cannot raise its limits.
    n.ok("PUT", &format!("/teams/{team}/members/{ann_id}"), json!({ "role": "admin" })).await;
    ann.ok("PUT", &format!("/teams/{team}/members/{bob_id}"), json!({ "role": "member" })).await;
    ann.ok("POST", "/keys", json!({ "name": "team", "team_id": team })).await;
    assert_eq!(status(&ann, "PATCH", format!("/teams/{team}"), json!({ "limits": [] })).await, 403);
    assert_eq!(status(&bob, "PUT", format!("/teams/{team}/members/{bob_id}"), json!({ "role": "admin" })).await, 403);
    let bobs = bob.ok("POST", "/keys", json!({ "name": "bob", "personal": true, "team_id": team })).await;
    let bobs = bobs["secret"].as_str().unwrap();
    assert_eq!(n.ask(bobs, "p/m").await, 200);

    // A custom role adds some permissions, and cannot be used to gain others.
    let role = |name: &str, p: &[&str]| json!({ "name": name, "permissions": p });
    let hr = n.ok("POST", "/roles", role("HR", &["people", "logs"])).await["id"].clone();
    let auditor = n.ok("POST", "/roles", role("Auditor", &["audit"])).await["id"].clone();
    let (eve, eve_id) = n.person("eve@example.com", "", json!({ "role_id": hr })).await;
    let admin_id = n.ok("GET", "/users", Value::Null).await[0]["id"].as_str().unwrap().to_string();
    for (method, path, body) in [
        ("PATCH", format!("/members/{eve_id}"), json!({ "role": "admin" })),
        ("PATCH", format!("/members/{eve_id}"), json!({ "role": "member", "role_id": auditor })),
        ("PATCH", format!("/members/{admin_id}"), json!({ "role": "member" })),
        ("DELETE", format!("/members/{admin_id}"), Value::Null),
        ("POST", format!("/members/{admin_id}/invite"), Value::Null),
        ("POST", format!("/members/{ann_id}/invite"), Value::Null),
        ("PUT", format!("/teams/{team}/members/{eve_id}"), json!({ "role": "admin" })),
        ("DELETE", format!("/teams/{team}/members/{ann_id}"), Value::Null),
        ("PATCH", format!("/users/{eve_id}"), json!({ "is_admin": true })),
        ("POST", "/members".into(), json!({ "email": "x@example.com", "role": "admin" })),
    ] {
        assert_eq!(status(&eve, method, path.clone(), body).await, 403, "{method} {path}");
    }
    let hidden = eve.ok("GET", &format!("/logs/{other}"), Value::Null).await;
    assert_eq!((&hidden["request"], &hidden["hidden"]), (&Value::Null, &json!(true)));
    for (who, preview) in [(&eve, Value::Null), (&n, json!("Hi"))] {
        let page = who.ok("GET", "/logs", Value::Null).await;
        let logs = page["logs"].as_array().unwrap();
        assert!(logs.len() >= 2 && logs.iter().all(|l| l["preview"] == preview), "{page}");
    }

    // Leaving takes the person's keys along, and the install always keeps an administrator.
    eve.ok("DELETE", &format!("/members/{bob_id}"), Value::Null).await;
    assert_eq!(n.ask(bobs, "p/m").await, 401);
    assert_eq!(status(&bob, "GET", "/keys".into(), Value::Null).await, 403);
    assert_eq!(status(&n, "DELETE", format!("/users/{admin_id}"), Value::Null).await, 400);
    n.ok("PATCH", &format!("/users/{ann_id}"), json!({ "disabled": true })).await;
    assert_eq!(n.ask(own, "p/m").await, 401);
    assert_eq!(status(&ann, "GET", "/keys".into(), Value::Null).await, 401);

    let audit = n.ok("GET", "/audit?q=bob@", Value::Null).await;
    let actions: Vec<_> = audit["entries"].as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap()).collect();
    assert_eq!(actions, ["person.remove", "key.create", "user.password", "person.add"]);
    db.drop().await;
}

/// Something that only these orgs have.
fn only(orgs: &[&str]) -> Value {
    json!({ "everyone": false, "orgs": orgs })
}

#[tokio::test]
async fn things_are_given_to_orgs() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let url = thousand_tokens().await;
    let id = |v: Value| v["id"].as_str().unwrap().to_string();
    let first = id(n.ok("GET", "/orgs", Value::Null).await[0].take());
    let second = id(n.ok("POST", "/orgs", json!({ "name": "Second" })).await);
    let p = id(n.add_provider(&url, json!({ "name": "p", "used_by": only(&[&second]) })).await["provider"].take());
    let path = format!("/providers/{p}");
    let share = async |to: Value| n.ok("PATCH", &path, json!({ "used_by": to })).await;
    let ours = n.add_key().await.1;
    let theirs = n.ok("POST", &format!("/keys?org={second}"), json!({ "name": "k" })).await["secret"].clone();
    let theirs = theirs.as_str().unwrap();
    let ask = async |model: &str| (n.ask(&ours, model).await, n.ask(theirs, model).await);
    assert_eq!(ask("p/m").await, (404, 200));

    // It can be changed at any time.
    let now = share(only(&[&first, &first])).await;
    assert_eq!(now["used_by"], only(&[&first]));
    assert_eq!(ask("p/m").await, (200, 404));
    n.ok("PATCH", &path, json!({ "enabled": true })).await;
    assert_eq!(ask("p/m").await, (200, 404), "leaving it out changes nothing");
    let gone = uuid::Uuid::now_v7().to_string();
    assert_eq!(n.api("PATCH", &path, json!({ "used_by": only(&[&gone]) })).await.0, 400);

    // Names may repeat as long as it is clear which is meant.
    let twin = async |to: Value| {
        let body = json!({ "name": "p", "kind": "custom", "base_url": "http://127.0.0.1:1/v1", "used_by": to });
        n.api("POST", "/providers", body).await
    };
    assert_eq!(twin(only(&[&first])).await.0, 409);
    let other = id(twin(only(&[&second])).await.1["provider"].take());
    assert_eq!(ask("p/m").await, (200, 502));
    assert_eq!(n.api("PATCH", &path, json!({ "used_by": only(&[&first, &second]) })).await.0, 409);
    assert_eq!(ask("p/m").await, (200, 502), "a refused change leaves nothing behind");
    share(json!({ "everyone": true })).await;
    assert_eq!(ask("p/m").await, (200, 502), "an org's own comes before the one for everyone");
    n.ok("DELETE", &format!("/providers/{other}"), Value::Null).await;
    assert_eq!(ask("p/m").await, (200, 200));

    // Routes are given out the same way.
    let target = json!([{ "provider_id": p, "model": "m", "tier": 0 }]);
    let route = json!({ "name": "fast", "targets": target, "used_by": only(&[&second]) });
    let route = id(n.ok("POST", "/routes", route).await);
    assert_eq!(ask("fast").await, (404, 200));
    n.ok("PUT", &format!("/routes/{route}"), json!({ "name": "fast", "targets": target })).await;
    assert_eq!(ask("fast").await, (404, 200));
    db.drop().await;
}

#[tokio::test]
async fn org_admins_manage_what_their_org_added() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let url = thousand_tokens().await;
    let id = |v: &Value| v["id"].as_str().unwrap().to_string();
    let first = id(&n.ok("GET", "/orgs", Value::Null).await[0]);
    let second = id(&n.ok("POST", "/orgs", json!({ "name": "Second" })).await);
    let (ann, _) = n.person("ann@example.com", &format!("?org={second}"), json!({ "role": "admin" })).await;
    let (bob, _) = n.person("bob@example.com", &format!("?org={second}"), json!({})).await;
    let add = |name: &str, used_by: Value| {
        json!({ "name": name, "kind": "custom", "base_url": url, "keys": [{ "key": "install-secret-key-1234" }],
            "models": ["m"], "forward_headers": ["x-secret"], "used_by": used_by })
    };
    let all = json!({ "everyone": true });
    let shared = id(&n.ok("POST", "/providers", add("shared", all.clone())).await["provider"]);
    let given = id(&n.ok("POST", "/providers", add("given", only(&[&first, &second]))).await["provider"]);
    let hidden = id(&n.ok("POST", "/providers", add("hidden", only(&[&first]))).await["provider"]);

    // An org admin adds things for their org, whether they say so or not.
    let mut body = add("own", Value::Null);
    let made = ann.ok("POST", "/providers", body.clone()).await["provider"].clone();
    assert_eq!((&made["can_edit"], &made["used_by"]), (&json!(true), &only(&[&second])));
    let own = id(&made);
    for to in [all.clone(), only(&[&first]), only(&[&second, &first])] {
        body["name"] = "more".into();
        body["used_by"] = to.clone();
        assert_eq!(ann.api("POST", "/providers", body.clone()).await.0, 403, "{to}");
        assert_eq!(ann.api("PATCH", &format!("/providers/{own}"), json!({ "used_by": to })).await.0, 403);
    }
    ann.ok("PATCH", &format!("/providers/{own}"), json!({ "used_by": only(&[&second]) })).await;

    // They see what they were given, without anything secret or about other orgs.
    let list = ann.ok("GET", "/providers", Value::Null).await;
    let names: Vec<_> = list.as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["shared", "given", "own"]);
    for p in &list.as_array().unwrap()[..2] {
        assert_eq!((&p["can_edit"], &p["base_url"], &p["keys"]), (&json!(false), &json!(""), &json!([])));
        assert_eq!(p["forward_headers"], json!([]));
    }
    assert!(!list.to_string().contains(&first), "{list}");
    assert_eq!(ann.ok("GET", "/places", Value::Null).await.as_array().unwrap().len(), 1);
    assert_eq!(ann.ok("GET", &format!("/providers/{given}/models"), Value::Null).await[0]["model"], "m");

    // And may not touch any of it, nor know of the rest.
    for (id, want) in [(&shared, 403), (&given, 403), (&hidden, 404)] {
        let price = json!({ "model": "m", "price": { "input": 0, "output": 0 } });
        for (method, path, body) in [
            ("PATCH", "", json!({ "base_url": "http://127.0.0.1:1/v1" })),
            ("POST", "/sync", Value::Null),
            ("PUT", "/models", price),
            ("DELETE", "", Value::Null),
        ] {
            let path = format!("/providers/{id}{path}");
            assert_eq!(ann.api(method, &path, body).await.0, want, "{method} {path}");
        }
    }
    assert_eq!(ann.api("GET", &format!("/providers/{hidden}/models"), Value::Null).await.0, 404);
    assert_eq!(ann.api("GET", &format!("/providers?org={first}"), Value::Null).await.0, 403);

    // The same goes for routes, which cannot lead to a provider they do not know.
    let route =
        |name: &str, p: &str| json!({ "name": name, "targets": [{ "provider_id": p, "model": "m", "tier": 0 }] });
    assert_eq!(ann.api("POST", "/routes", route("r", &hidden)).await.0, 400);
    let mine = id(&ann.ok("POST", "/routes", route("r", &given)).await);
    assert_eq!(ann.api("PUT", &format!("/routes/{mine}"), route("r", &hidden)).await.0, 400);
    let mut theirs = route("theirs", &hidden);
    theirs["targets"].as_array_mut().unwrap().push(json!({ "provider_id": given, "model": "m", "tier": 1 }));
    let theirs = id(&n.ok("POST", "/routes", theirs).await);
    let routes = ann.ok("GET", "/routes", Value::Null).await;
    assert_eq!((routes.as_array().unwrap().len(), routes[1]["targets"].as_array().unwrap().len()), (2, 1));
    assert_eq!(ann.api("PUT", &format!("/routes/{theirs}"), route("x", &own)).await.0, 403);
    assert_eq!(ann.api("DELETE", &format!("/routes/{theirs}"), Value::Null).await.0, 403);
    // And for MCP servers.
    let mcp = |to: Value| {
        json!({ "name": "desk", "url": "http://127.0.0.1:1/secret", "auth": "headers",
        "headers": [{ "name": "x-token", "value": "v" }], "used_by": to })
    };
    let theirs = id(&n.ok("POST", "/mcp/servers", mcp(all)).await["server"]);
    let mine_too = id(&ann.ok("POST", "/mcp/servers", mcp(Value::Null)).await["server"]);
    let servers = ann.ok("GET", "/mcp/servers", Value::Null).await;
    let given_one = servers.as_array().unwrap().iter().find(|s| s["id"] == theirs.as_str()).unwrap();
    assert_eq!(
        (&given_one["url"], &given_one["header_names"], &given_one["error"]),
        (&json!(""), &json!([]), &Value::Null)
    );
    for (method, path, body) in [
        ("PATCH", "", json!({ "url": "http://127.0.0.1:2/mcp" })),
        ("POST", "/sync", Value::Null),
        ("PUT", "/tools", json!({ "disabled": [] })),
        ("DELETE", "", Value::Null),
    ] {
        assert_eq!(ann.api(method, &format!("/mcp/servers/{theirs}{path}"), body).await.0, 403, "{method} {path}");
    }
    ann.ok("PATCH", &format!("/mcp/servers/{mine_too}"), json!({ "enabled": false })).await;

    // Once a global admin gives it to others too, it is no longer the org's to change.
    let audit = ann.ok("GET", "/audit?q=own", Value::Null).await.to_string();
    assert!(audit.contains("provider.create") && audit.contains("provider.update"), "{audit}");
    n.ok("PATCH", &format!("/providers/{own}"), json!({ "used_by": only(&[&first, &second]) })).await;
    assert_eq!(ann.api("PATCH", &format!("/providers/{own}"), json!({ "enabled": false })).await.0, 403);
    // The install sees all of it, whichever org is chosen.
    let everything = n.ok("GET", &format!("/providers?org={first}"), Value::Null).await;
    assert!(everything.as_array().unwrap().iter().all(|p| p["can_edit"] == true && p["base_url"] != ""));
    assert_eq!(everything.as_array().unwrap().len(), 4);

    for path in ["/providers", "/routes", "/mcp/servers", "/places"] {
        assert_eq!(bob.api("GET", path, Value::Null).await.0, 403, "{path}");
    }
    db.drop().await;
}

#[tokio::test]
async fn orgs_are_kept_apart() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let url = thousand_tokens().await;
    let second = n.ok("POST", "/orgs", json!({ "name": "Second" })).await["id"].as_str().unwrap().to_string();
    let q = format!("?org={second}");
    let own =
        n.add_provider(&url, json!({ "name": "own", "used_by": only(&[&second]) })).await["provider"]["id"].clone();
    let target = json!([{ "provider_id": own, "model": "m", "tier": 0 }]);
    n.ok("POST", "/routes", json!({ "name": "leak", "targets": target })).await;

    let made = n.ok("POST", &format!("/keys{q}"), json!({ "name": "theirs" })).await;
    let theirs = made["secret"].as_str().unwrap();
    let (_, ours) = n.add_key().await;
    assert_eq!((n.ask(theirs, "own/m").await, n.ask(&ours, "own/m").await), (200, 404));
    n.log(1).await;
    assert_eq!(n.ok("GET", &format!("/stats{q}"), Value::Null).await["totals"]["requests"], 1);
    assert_eq!(n.ask(&ours, "leak").await, 403, "a route for everyone does not open up another org's provider");

    let (ann, _) = n.person("ann@example.com", &q, json!({ "role": "admin" })).await;
    let first = n.ok("GET", "/orgs", Value::Null).await[0]["id"].as_str().unwrap().to_string();
    assert_eq!(ann.ok("GET", "/keys", Value::Null).await[0]["name"], "theirs", "their own org is the default");
    assert_eq!(ann.api("GET", &format!("/keys?org={first}"), Value::Null).await.0, 403);
    let key = n.ok("GET", "/keys", Value::Null).await[0]["id"].as_str().unwrap().to_string();
    assert_eq!(ann.api("DELETE", &format!("/keys/{key}"), Value::Null).await.0, 404);
    let team = n.ok("POST", "/teams", json!({ "name": "First team" })).await["id"].clone();
    assert_eq!(ann.api("POST", "/keys", json!({ "name": "x", "team_id": team })).await.0, 400);
    // Settings are for one org, how long logs are kept included.
    let change = json!({ "log_retention_days": 7, "log_content": true, "log_headers": true, "show_keys": false });
    assert_eq!(ann.ok("PATCH", "/settings", change.clone()).await, change);
    let unchanged = json!({ "log_retention_days": 30, "log_content": false, "log_headers": false, "show_keys": true });
    assert_eq!(n.ok("GET", "/settings", Value::Null).await, unchanged);
    assert_eq!(ann.api("PATCH", &format!("/settings?org={first}"), change).await.0, 403);
    assert_eq!(ann.api("PATCH", &format!("/orgs/{second}"), json!({ "limits": [] })).await.0, 403);

    n.ok("DELETE", &format!("/orgs/{second}"), Value::Null).await;
    assert_eq!(n.ask(theirs, "own/m").await, 401);
    let left = n.ok("GET", "/providers", Value::Null).await;
    assert_eq!(left[0]["used_by"], json!({ "everyone": false, "orgs": [] }), "it is kept, but nobody has it");
    assert_eq!(n.ask(&ours, "own/m").await, 404);
    assert_eq!(n.api("DELETE", &format!("/orgs/{first}"), Value::Null).await.0, 400);
    db.drop().await;
}

#[tokio::test]
async fn keys_can_be_viewed_until_that_is_switched_off() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let (id, secret) = n.add_key().await;
    let view = format!("/keys/{id}/reveal");
    assert_eq!(n.ok("POST", &view, Value::Null).await["secret"], secret.as_str());
    assert_eq!(n.ok("GET", "/audit", Value::Null).await["entries"][0]["action"], "key.view");

    // Members cannot reach shared keys, and nobody but the owner can view a personal one.
    let (ann, _) = n.person("ann@example.com", "", json!({})).await;
    assert_eq!(ann.api("POST", &view, Value::Null).await.0, 404);
    let own = ann.ok("POST", "/keys", json!({ "name": "own", "personal": true })).await;
    assert_eq!(own["key"]["viewable"], true);
    let own_view = format!("/keys/{}/reveal", own["key"]["id"].as_str().unwrap());
    assert_eq!(ann.ok("POST", &own_view, Value::Null).await["secret"], own["secret"]);
    assert_eq!(n.api("POST", &own_view, Value::Null).await.0, 403);
    let listed = n.ok("GET", "/keys", Value::Null).await;
    assert!(listed.as_array().unwrap().iter().all(|k| (k["viewable"] == true) == (k["id"] == id.as_str())));

    assert_eq!(ann.api("PATCH", "/settings", json!({ "show_keys": false })).await.0, 403);
    n.ok("PATCH", "/settings", json!({ "show_keys": false })).await;
    let (hidden, _) = n.add_key().await;
    // Turning it back on does not bring anything back.
    n.ok("PATCH", "/settings", json!({ "show_keys": true })).await;
    for path in [view, format!("/keys/{hidden}/reveal")] {
        assert_eq!(n.api("POST", &path, Value::Null).await.0, 400);
    }
    assert_ne!(n.status_for(&secret).await, 401, "the key itself still works");
    db.drop().await;
}

#[tokio::test]
async fn keys_with_the_same_name_are_counted_apart() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    n.named_provider("p", "custom", &thousand_tokens().await, &[]).await;
    let (a, a_secret) = n.add_key().await;
    let (b, b_secret) = n.add_key().await;
    for key in [&a_secret, &b_secret, &a_secret] {
        assert_eq!(n.ask(key, "p/m").await, 200);
    }
    n.log(3).await;
    n.ok("PATCH", &format!("/keys/{a}"), json!({ "name": "renamed" })).await;
    n.ok("DELETE", &format!("/keys/{b}"), Value::Null).await;
    assert_eq!(n.ask(&a_secret, "p/m").await, 200);
    n.log(4).await;
    let stats = n.ok("GET", "/stats", Value::Null).await;
    let keys: Vec<_> =
        stats["keys"].as_array().unwrap().iter().map(|k| (&k["id"], &k["name"], &k["requests"])).collect();
    assert_eq!(keys, [(&json!(a), &json!("renamed"), &json!(3)), (&json!(b), &json!("test"), &json!(1))]);
    assert!(stats["keys"][0]["key_hint"].is_string() && stats["keys"][1]["key_hint"].is_null());
    db.drop().await;
}

#[tokio::test]
async fn old_records_are_cleaned_up() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let mut c = sqlx::PgPool::connect(&db.url).await.unwrap().acquire().await.unwrap();
    // One old and one current record of everything that is only kept for a while.
    sqlx::raw_sql(
        "create table ids as select (select id from users) as u, (select id from orgs) as o, gen_random_uuid() as s;
         insert into mcp_servers (id, name, url, auth) select s, 'x', 'http://x', 'none' from ids;
         insert into sessions (token_hash, user_id, expires_at)
            select t.h::bytea, u, now() + t.i from ids, (values ('a', interval '-1 day'), ('b', '1 day')) t (h, i);
         insert into nodes (id, seen_at) select gen_random_uuid(), now() - i from unnest(array[interval '2 hours', '0']) i;
         insert into mcp_logins (state_hash, server_id, user_id, data_enc, expires_at)
            select t.h::bytea, s, u, '', now() + t.i from ids, (values ('a', interval '-1 day'), ('b', '1 day')) t (h, i);
         insert into mcp_sessions (scope, server_id, session_enc, version, used_at)
            select t.h, s, '', '', now() + t.i from ids, (values ('a', interval '-2 days'), ('b', '0')) t (h, i);",
    )
    .execute(&mut *c)
    .await
    .unwrap();
    let count = "select (select count(*) from sessions where token_hash in ('a', 'b')) || ' '
        || (select count(*) from nodes where seen_at < now() - interval '1 hour') || ' '
        || (select count(*) from mcp_logins) || ' ' || (select count(*) from mcp_sessions)";
    // Every node cleans up when it starts.
    db.node(KEY_A).await.unwrap();
    let done = timeout(Duration::from_secs(5), async {
        while sqlx::query_scalar::<_, String>(count).fetch_one(&mut *c).await.unwrap() != "1 0 1 1" {
            sleep(Duration::from_millis(20)).await;
        }
    });
    done.await.expect("old records are still there");
    db.drop().await;
}

#[tokio::test]
async fn passwords_cannot_be_guessed() {
    let db = Db::new().await;
    let mut a = db.node(KEY_A).await.unwrap();
    a.setup().await;
    let b = db.node(KEY_A).await.unwrap();
    let login = async |n: &Node, email: &str, password: &str, cookie: &str| {
        let req = n.http.post(format!("{}/api/login", n.url)).header("content-type", "application/json");
        let req = req.header("cookie", cookie).body(json!({ "email": email, "password": password }).to_string());
        req.send().await.unwrap()
    };
    let admin = "admin@example.com";
    let res = login(&a, admin, "long enough", "").await;
    let mut known = res.headers().get_all("set-cookie").iter().map(|c| c.to_str().unwrap().split(';').next().unwrap());
    let known = known.next_back().unwrap().to_owned();
    assert!(known.starts_with("opnrelai_browser="));

    // A right password starts the count again.
    for _ in 0..2 {
        for _ in 0..9 {
            assert_eq!(login(&a, admin, "wrong", "").await.status(), 400);
        }
        assert_eq!(login(&a, admin, "long enough", "").await.status(), 200);
    }

    // Many at once, on two nodes, get ten tries between them. Unknown accounts look the same.
    for email in [admin, "nobody@example.com"] {
        let all = (0..24).map(|i| login(if i % 2 == 0 { &a } else { &b }, email, "wrong", ""));
        let all: Vec<u16> = futures_util::future::join_all(all).await.iter().map(|r| r.status().as_u16()).collect();
        assert_eq!((all.iter().filter(|s| **s == 400).count(), all.iter().filter(|s| **s == 429).count()), (10, 14));
    }
    let res = login(&b, "ADMIN@example.com ", "long enough", "opnrelai_browser=made-up").await;
    assert_eq!(res.status(), 429);
    let wait: u32 = res.headers()["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((800..=900).contains(&wait), "{wait}");
    assert!(res.text().await.unwrap().contains("Try again in 15 minutes"));

    // The person's own browser still works, but has a limit too, and does not help with other accounts.
    let (_, _) = a.person("eve@example.com", "", json!({})).await;
    for _ in 0..10 {
        assert_eq!(login(&a, "eve@example.com", "wrong", "").await.status(), 400);
    }
    assert_eq!(login(&a, "eve@example.com", "long enough", &known).await.status(), 429);
    assert_eq!(login(&b, admin, "long enough", &known).await.status(), 200);
    for _ in 0..10 {
        assert_eq!(login(&a, admin, "wrong", &known).await.status(), 400);
    }
    assert_eq!(login(&a, admin, "long enough", &known).await.status(), 429);

    // The wait ends.
    let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
    sqlx::query("update sign_in_tries set ends_at = now()").execute(&pool).await.unwrap();
    pool.close().await;
    assert_eq!(login(&a, admin, "long enough", "").await.status(), 200);

    // Changing a password asks for the current one, which cannot be guessed there either.
    let change = json!({ "current": "wrong", "new": "long enough 2" });
    for i in 0..11 {
        assert_eq!(a.api("POST", "/password", change.clone()).await.0, if i < 10 { 400 } else { 429 });
    }
    db.drop().await;
}

/// Lists models with prices, and reports a cost of $5 for `reports`.
#[derive(Clone, Default)]
struct Shop(Arc<Mutex<Value>>);

impl Shop {
    async fn start(&self) -> String {
        let (list, own) = (self.clone(), self.clone());
        let chat = async |Json(req): Json<Value>| {
            let mut usage = json!({ "prompt_tokens": 1_000_000, "completion_tokens": 0 });
            if req["model"] == "reports" {
                usage["cost"] = 5.0.into();
            }
            Json(json!({ "choices": [], "usage": usage }))
        };
        let router = Router::new()
            .route("/v1/models", get(async move || Json(json!({ "data": own.0.lock().unwrap()["models"] }))))
            .route("/list", get(async move || Json(list.0.lock().unwrap()["list"].clone())))
            .route("/v1/chat/completions", post(chat));
        serve(router).await
    }
}

#[tokio::test]
async fn prices_are_refreshed_and_ranked() {
    let db = Db::new().await;
    let shop = Shop::default();
    let own = |usd: &str| json!({ "prompt": usd, "completion": "0" });
    let listed = |usd: f64| json!({ "litellm_provider": "openai", "mode": "chat", "input_cost_per_token": usd });
    *shop.0.lock().unwrap() = json!({
        "models": [{ "id": "reports", "pricing": own("0.000002") }, { "id": "both", "pricing": own("0.000002") }, { "id": "plain" }, { "id": "unknown" }],
        "list": { "both": listed(3e-6), "plain": listed(3e-6), "reports": listed(3e-6) },
    });
    let url = shop.start().await;
    let list = Some(format!("{url}/list"));
    let mut n = db.node_with_prices(KEY_A, list.clone()).await.unwrap();
    n.setup().await;
    let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
    for _ in 0..100 {
        let ready: bool = sqlx::query_scalar("select exists(select 1 from price_list)").fetch_one(&pool).await.unwrap();
        if ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let id = n.named_provider("p", "openai", &format!("{url}/v1"), &[]).await;
    let path = format!("/providers/{id}/models");
    let prices = async || {
        let all = n.ok("GET", &path, Value::Null).await;
        let row = |m: &Value| format!("{}:{}:{}", m["model"], m["source"], m["price"]["input"]).replace('"', "");
        all.as_array().unwrap().iter().map(row).collect::<Vec<_>>()
    };
    assert_eq!(prices().await, ["both:provider:2.0", "plain:list:3.0", "reports:provider:2.0", "unknown:null:null"]);

    let (_, key) = n.add_key().await;
    let mut asked = 0;
    let mut cost = async |model: &str| {
        assert_eq!(n.ask(&key, &format!("p/{model}")).await, 200);
        asked += 1;
        n.log(asked).await["cost_nanos"].as_i64().map(|c| c / 1_000_000_000)
    };
    let set = async |model: &str, first: bool| {
        let body = json!({ "model": model, "price": { "input": 7.0 }, "first": first });
        assert_eq!(n.api("PUT", &path, body).await.0, 204);
    };
    assert_eq!((cost("reports").await, cost("both").await), (Some(5), Some(2)));
    assert_eq!((cost("plain").await, cost("unknown").await), (Some(3), None));
    // Your own price comes after the reported cost, unless you say otherwise.
    set("reports", false).await;
    set("both", false).await;
    assert_eq!((cost("reports").await, cost("both").await), (Some(5), Some(7)));
    set("reports", true).await;
    assert_eq!(cost("reports").await, Some(7));

    // A day later, a node fetches it all again. Prices of your own stay.
    {
        let mut s = shop.0.lock().unwrap();
        s["list"]["plain"] = listed(4e-6);
        s["models"] = json!([{ "id": "reports" }, { "id": "plain" }, { "id": "new", "pricing": own("0.000009") }]);
    }
    let day = async || {
        sqlx::query("update refreshes set due_at = now()").execute(&pool).await.unwrap();
        drop(db.node_with_prices(KEY_A, list.clone()).await.unwrap());
        for _ in 0..100 {
            let q = "select count(*) from refreshes where due_at <= now() + interval '1 minute'";
            if sqlx::query_scalar::<_, i64>(q).fetch_one(&pool).await.unwrap() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // The last one is claimed before its work is done.
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    day().await;
    let after = ["both:custom:7.0", "new:provider:9.0", "plain:list:4.0", "reports:custom:7.0"];
    assert_eq!(prices().await, after);

    // Broken answers change nothing, and are tried again sooner.
    *shop.0.lock().unwrap() = json!({ "models": [], "list": {} });
    day().await;
    assert_eq!(prices().await, after);
    let q = "select count(*) from refreshes where due_at < now() + interval '4 hours'";
    assert_eq!(sqlx::query_scalar::<_, i64>(q).fetch_one(&pool).await.unwrap(), 2);
    pool.close().await;
    db.drop().await;
}

#[tokio::test]
async fn running_a_team_counts_for_that_team_only() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let id = |v: Value| v["id"].as_str().unwrap().to_string();
    n.named_provider("p", "custom", &thousand_tokens().await, &[]).await;
    n.ok("PATCH", "/settings", json!({ "log_content": true })).await;
    let second = id(n.ok("POST", "/orgs", json!({ "name": "Second" })).await);
    let (ann, ann_id) = n.person("ann@example.com", "", json!({})).await;
    let (bob, bob_id) = n.person("bob@example.com", "", json!({})).await;
    let there = |path: &str| format!("{path}?org={second}");
    n.ok("POST", &there("/members"), json!({ "email": "ann@example.com", "role": "member" })).await;
    let team = id(n.ok("POST", "/teams", json!({ "name": "Here" })).await);
    n.ok("PUT", &format!("/teams/{team}/members/{ann_id}"), json!({ "role": "admin" })).await;
    n.ok("PUT", &format!("/teams/{team}/members/{bob_id}"), json!({ "role": "member" })).await;

    // In the other org they are like anyone else.
    assert_eq!(ann.api("GET", "/members", Value::Null).await.0, 200);
    assert_eq!(ann.api("GET", &there("/members"), Value::Null).await.0, 403);
    assert_eq!(ann.ok("GET", &there("/teams"), Value::Null).await, json!([]));
    let status = ann.ok("GET", "/status", Value::Null).await;
    assert_eq!((&status["orgs"][0]["teams"], &status["orgs"][1]["teams"]), (&json!({ &team: true }), &json!({})));

    // They see what the team used, but not what its people said.
    let key = bob.ok("POST", "/keys", json!({ "name": "bob", "personal": true })).await["secret"].clone();
    assert_eq!(n.ask(key.as_str().unwrap(), "p/m").await, 200);
    let log = timeout(Duration::from_secs(5), async {
        loop {
            let logs = ann.ok("GET", "/logs", Value::Null).await["logs"].clone();
            if logs[0].is_object() {
                return logs[0].clone();
            }
            sleep(Duration::from_millis(50)).await;
        }
    });
    let log = log.await.unwrap();
    let path = format!("/logs/{}", log["id"].as_str().unwrap());
    let shown = ann.ok("GET", &path, Value::Null).await;
    assert_eq!((&log["preview"], &shown["request"], &shown["hidden"]), (&Value::Null, &Value::Null, &json!(true)));
    for who in [&n, &bob] {
        assert!(who.ok("GET", &path, Value::Null).await["request"].is_string());
    }

    // The audit log tells custom roles apart.
    let role = id(n.ok("POST", "/roles", json!({ "name": "Billing", "permissions": ["limits"] })).await);
    n.ok("PATCH", &format!("/members/{bob_id}"), json!({ "role": "member", "role_id": role })).await;
    n.ok("PATCH", &format!("/members/{bob_id}"), json!({ "role": "member" })).await;
    let entries = n.ok("GET", "/audit?q=bob", Value::Null).await["entries"].clone();
    let details: Vec<_> = entries.as_array().unwrap().iter().filter(|e| e["action"] == "person.update").collect();
    assert_eq!(details[1]["details"], json!({ "role": "member", "custom_role": "Billing", "role_before": "member" }));
    assert_eq!(details[0]["details"], json!({ "role": "member", "role_before": "Billing" }));
    db.drop().await;
}

#[tokio::test]
async fn each_org_keeps_logs_for_as_long_as_it_wants() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let second = n.ok("POST", "/orgs", json!({ "name": "Second" })).await["id"].as_str().unwrap().to_string();
    let first = n.ok("GET", "/orgs", Value::Null).await[0]["id"].as_str().unwrap().to_string();
    n.ok("PATCH", "/settings", json!({ "log_retention_days": 40 })).await;
    n.ok("PATCH", &format!("/settings?org={second}"), json!({ "log_retention_days": 3 })).await;
    let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
    // Three orgs, one of them deleted since, each with a log and its content from 2, 5 and 35 days ago.
    let gone = uuid::Uuid::now_v7().to_string();
    for days in [2, 5, 35] {
        for table in ["request_logs", "request_log_bodies"] {
            let make = format!(
                "do $$ declare d date := (now() at time zone 'utc')::date - {days}; begin
                 execute format('create table %I partition of {table} for values from (%L) to (%L)',
                 '{table}_' || to_char(d, 'YYYYMMDD'), d || ' 00:00+00', (d + 1) || ' 00:00+00'); end $$"
            );
            sqlx::raw_sql(sqlx::AssertSqlSafe(make)).execute(&pool).await.unwrap();
        }
        for org in [&first, &second, &gone] {
            let add =
                "with l as (insert into request_logs (id, ts, org_id, key_id, key_name, api, requested_model, status,
                streamed, latency_ms, attempts, has_content) values (gen_random_uuid(),
                ((now() at time zone 'utc')::date - $1)::timestamp at time zone 'utc' + interval '1 hour', $2::uuid,
                gen_random_uuid(), 'k', '/chat/completions', 'm', 200, false, 1, '[]', true) returning id, ts)
                insert into request_log_bodies (id, ts, request) select id, ts, 'x' from l";
            sqlx::query(add).bind(days).bind(org).execute(&pool).await.unwrap();
        }
    }
    let left = async || {
        opnrelai::logs::maintain(&pool).await.unwrap();
        opnrelai::logs::trim(&pool).await.unwrap();
        let mut counts = vec![];
        for org in [&first, &second, &gone] {
            let q = "select count(*), count(b.id) from request_logs l left join request_log_bodies b using (id, ts) where org_id = $1::uuid";
            counts.push(sqlx::query_as::<_, (i64, i64)>(q).bind(org).fetch_one(&pool).await.unwrap());
        }
        let bodies: i64 = sqlx::query_scalar("select count(*) from request_log_bodies").fetch_one(&pool).await.unwrap();
        assert_eq!(bodies, counts.iter().map(|c| c.1).sum::<i64>(), "no content is left without its log");
        counts
    };
    assert_eq!(left().await, [(3, 3), (1, 1), (2, 2)]);
    n.ok("PATCH", "/settings", json!({ "log_retention_days": 4 })).await;
    assert_eq!(left().await, [(1, 1), (1, 1), (1, 1)], "days that nobody keeps are dropped whole");
    pool.close().await;
    db.drop().await;
}
