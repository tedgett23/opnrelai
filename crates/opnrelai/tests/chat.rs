//! End-to-end tests of the chat page's API, with a mock provider and MCP server.
mod common;

use axum::{
    Json, Router,
    body::Body,
    extract::State,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use common::*;
use futures_util::StreamExt;
use http::StatusCode;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::mpsc, time::sleep};

type Script = mpsc::UnboundedReceiver<String>;

/// Answers each request with the next script, piece by piece as the test sends them.
#[derive(Clone, Default)]
struct Model {
    seen: Arc<Mutex<Vec<Value>>>,
    scripts: Arc<Mutex<Vec<Script>>>,
    /// What Ollama runs right now.
    running: Arc<Mutex<Value>>,
}

impl Model {
    async fn start(&self) -> String {
        async fn chat(State(m): State<Model>, Json(body): Json<Value>) -> Response {
            m.seen.lock().unwrap().push(body);
            let script = m.scripts.lock().unwrap().remove(0);
            let chunks = futures_util::stream::unfold(script, |mut s| async {
                s.recv().await.map(|t| (Ok::<_, std::io::Error>(t), s))
            });
            ([("content-type", "text/event-stream")], Body::from_stream(chunks)).into_response()
        }
        let list = json!({ "data": [
            { "id": "tiny", "context_length": 1000, "pricing": { "prompt": "0.000001", "completion": "0.000002" } },
            { "id": "text-embedding-3" },
            { "id": "switch", "reasoning": { "mandatory": false, "default_enabled": true } },
        ] });
        let app = Router::new()
            .route("/v1/chat/completions", post(chat))
            .route("/v1/models", get(|| async move { Json(list) }))
            .route("/api/ps", get(|State(m): State<Model>| async move { Json(m.running.lock().unwrap().clone()) }))
            .route(
                "/api/show",
                post(|| async {
                    Json(json!({
                        "model_info": { "qwen.context_length": 1_000_000 },
                        "thinking": { "values": [false, "off", "low", "high"], "default": "high" },
                    }))
                }),
            )
            .with_state(self.clone());
        format!("{}/v1", serve(app).await)
    }

    fn script(&self) -> mpsc::UnboundedSender<String> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.scripts.lock().unwrap().push(rx);
        tx
    }

    /// A whole reply at once.
    fn says(&self, delta: Value) {
        let tx = self.script();
        tx.send(piece(delta)).unwrap();
        tx.send(END.into()).unwrap();
    }

    fn last(&self) -> Value {
        self.seen.lock().unwrap().last().unwrap().clone()
    }
}

/// 100 tokens in and 10 out, which cost 120,000 billionths of a dollar.
const END: &str =
    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":10}}\n\ndata: [DONE]\n\n";

fn piece(delta: Value) -> String {
    format!("data: {}\n\n", json!({ "choices": [{ "index": 0, "delta": delta }] }))
}

fn calls(list: &[(&str, &str)]) -> Value {
    let call = |(i, (id, name)): (usize, &(&str, &str))| json!({ "index": i, "id": id, "function": { "name": name, "arguments": "{\"x\":1}" } });
    json!({ "tool_calls": list.iter().enumerate().map(call).collect::<Vec<_>>() })
}

/// An MCP server with a tool that only reads and one that does not.
async fn desk(ran: Arc<Mutex<Vec<String>>>) -> String {
    let answer = move |Json(m): Json<Value>| async move {
        let result = match m["method"].as_str().unwrap() {
            "initialize" => {
                json!({ "protocolVersion": "2025-11-25", "capabilities": { "tools": {} }, "serverInfo": { "name": "desk", "version": "1" }, "instructions": "Be tidy" })
            }
            "tools/list" => json!({ "tools": [
                { "name": "look.up", "title": "Look up", "inputSchema": { "type": "object" }, "annotations": { "readOnlyHint": true } },
                { "name": "erase", "inputSchema": { "type": "object" } },
            ] }),
            "tools/call" => {
                let name = m["params"]["name"].as_str().unwrap().to_owned();
                ran.lock().unwrap().push(name.clone());
                json!({ "content": [{ "type": "text", "text": format!("{name} done") }] })
            }
            _ if m["id"].is_null() => return StatusCode::ACCEPTED.into_response(),
            _ => {
                let error = json!({ "code": -32601, "message": "no" });
                return Json(json!({ "jsonrpc": "2.0", "id": m["id"], "error": error })).into_response();
            }
        };
        Json(json!({ "jsonrpc": "2.0", "id": m["id"], "result": result })).into_response()
    };
    format!("{}/mcp", serve(Router::new().route("/mcp", post(answer))).await)
}

async fn ask(n: &Node, body: Value) -> reqwest::Response {
    let mut all = json!({ "model": "mock/tiny" });
    all.as_object_mut().unwrap().extend(body.as_object().unwrap().clone());
    let req = n.http.post(format!("{}/api/chats/reply", n.url)).header("cookie", &n.cookie);
    req.header("content-type", "application/json").body(all.to_string()).send().await.unwrap()
}

/// Everything a reply says until it is over.
async fn events(res: reqwest::Response) -> Vec<Value> {
    assert_eq!(res.status(), 200);
    let text = res.text().await.unwrap();
    let all: Vec<Value> =
        text.lines().filter_map(|l| l.strip_prefix("data: ")).map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(all.last().unwrap()["type"], "done", "{all:?}");
    all
}

fn messages(events: &[Value]) -> Vec<Value> {
    events.iter().filter(|e| e["type"] == "message").map(|e| e["message"].clone()).collect()
}

async fn idle(n: &Node, id: &str) -> Value {
    for _ in 0..100 {
        let chat = n.ok("GET", &format!("/chats/{id}"), Value::Null).await;
        if chat["busy"] == false {
            return chat;
        }
        sleep(Duration::from_millis(30)).await;
    }
    panic!("the reply never ended");
}

async fn start() -> (Db, Node, Model) {
    let (db, model) = (Db::new().await, Model::default());
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    n.add_provider(&model.start().await, json!({})).await;
    (db, n, model)
}

#[tokio::test]
async fn chats_are_saved_with_what_they_cost() {
    let (db, n, model) = start().await;
    let options = n.ok("GET", "/chats/options", Value::Null).await;
    let tiny = json!({ "id": "mock/tiny", "name": "tiny", "provider": "mock", "context": 1000, "thinking": null });
    let switch = json!({ "id": "mock/switch", "name": "switch", "provider": "mock", "context": null, "thinking": { "levels": ["none", "on"], "default": "on" } });
    assert_eq!(options["models"], json!([switch, tiny]), "models that cannot chat are left out");

    model.says(json!({ "content": "Hello" }));
    let said = events(ask(&n, json!({ "text": " Hi  there ", "today": "Friday" })).await).await;
    assert_eq!((&said[0]["type"], &said[0]["title"]), (&json!("chat"), &json!("Hi there")));
    assert!(said.contains(&json!({ "type": "text", "text": "Hello" })));
    let id = said[0]["id"].as_str().unwrap();
    let reply = &messages(&said)[1];
    assert_eq!((&reply["content"], &reply["cost_nanos"]), (&json!("Hello"), &json!(120_000)));
    assert_eq!((&reply["input_tokens"], &reply["output_tokens"]), (&json!(100), &json!(10)));
    let sent = model.last();
    assert!(sent["messages"][0]["content"].as_str().unwrap().contains("Friday"));
    assert!(sent.get("tools").is_none());

    // Another reply to the same message replaces the first, but both were paid for.
    model.says(json!({ "content": "Hey" }));
    events(ask(&n, json!({ "chat": id, "keep": 1 })).await).await;
    assert_eq!(model.last()["messages"].as_array().unwrap().len(), 2);
    let chat = idle(&n, id).await;
    assert_eq!((chat["messages"].as_array().unwrap().len(), &chat["cost_nanos"]), (2, &json!(240_000)));
    assert_eq!(chat["messages"][1]["content"], "Hey");
    let log = n.log(2).await;
    assert_eq!((&log["key_name"], &log["cost_nanos"]), (&json!("Chat (admin@example.com)"), &json!(120_000)));

    // Nobody else gets to see it, whatever they administer.
    let (other, _) = n.person("other@example.com", "", json!({ "role": "admin" })).await;
    assert_eq!(other.api("GET", &format!("/chats/{id}"), Value::Null).await.0, 404);
    assert_eq!(ask(&other, json!({ "chat": id, "text": "x" })).await.status(), 404);
    assert_eq!(other.api("DELETE", &format!("/chats/{id}"), Value::Null).await.0, 404);
    assert_eq!(other.ok("GET", "/chats", Value::Null).await["chats"], json!([]));

    n.ok("PATCH", &format!("/chats/{id}"), json!({ "title": "Better" })).await;
    assert_eq!(n.ok("GET", "/chats?q=bett", Value::Null).await["chats"][0]["title"], "Better");
    n.ok("DELETE", &format!("/chats/{id}"), Value::Null).await;
    assert_eq!(n.ok("GET", "/chats", Value::Null).await["chats"], json!([]));
    db.drop().await;
}

#[tokio::test]
async fn temporary_chats_leave_nothing_behind() {
    let (db, n, model) = start().await;
    model.says(json!({ "content": "Yes" }));
    let before = json!([{ "role": "user", "content": "One" }, { "role": "assistant", "content": "Two" }]);
    let said = events(ask(&n, json!({ "temporary": true, "messages": before, "text": "Three" })).await).await;
    assert_eq!(messages(&said)[1]["cost_nanos"], 120_000);
    assert_eq!(model.last()["messages"].as_array().unwrap().len(), 4);
    assert_eq!(n.ok("GET", "/chats", Value::Null).await["chats"], json!([]));

    // Closing the page ends the reply.
    let tx = model.script();
    tx.send(piece(json!({ "content": "Long" }))).unwrap();
    let mut body = ask(&n, json!({ "temporary": true, "text": "Go" })).await.bytes_stream();
    body.next().await.unwrap().unwrap();
    drop(body);
    tokio::time::timeout(Duration::from_secs(3), tx.closed()).await.expect("the provider was not hung up on");
    db.drop().await;
}

#[tokio::test]
async fn replies_finish_without_the_page_and_can_be_stopped() {
    let (db, n, model) = start().await;
    let second = db.node(KEY_A).await.unwrap();
    let second = Node { cookie: n.cookie.clone(), ..second };
    let first_event = |res: reqwest::Response| async move {
        let mut body = res.bytes_stream();
        let text = body.next().await.unwrap().unwrap();
        let line = String::from_utf8_lossy(&text).lines().next().unwrap().to_owned();
        serde_json::from_str::<Value>(line.strip_prefix("data: ").unwrap()).unwrap()["id"].as_str().unwrap().to_owned()
    };
    let tx = model.script();
    tx.send(piece(json!({ "content": "Half" }))).unwrap();
    let id = first_event(ask(&n, json!({ "text": "Go" })).await).await;
    assert_eq!(ask(&second, json!({ "chat": id, "text": "More" })).await.status(), 409, "one reply at a time");
    sleep(Duration::from_millis(1200)).await;
    tx.send(piece(json!({ "content": " way" }))).unwrap();
    sleep(Duration::from_millis(200)).await;
    let chat = second.ok("GET", &format!("/chats/{id}"), Value::Null).await;
    assert_eq!((&chat["busy"], &chat["messages"][1]["content"]), (&json!(true), &json!("Half way")));
    tx.send(piece(json!({ "content": " there" }))).unwrap();
    tx.send(END.into()).unwrap();
    drop(tx);
    let chat = idle(&n, &id).await;
    assert_eq!((&chat["messages"][1]["content"], &chat["cost_nanos"]), (&json!("Half way there"), &json!(120_000)));

    // From another node than the one that writes it.
    let tx = model.script();
    tx.send(piece(json!({ "content": "Never" }))).unwrap();
    let running = tokio::spawn(ask(&n, json!({ "chat": id, "text": "Again" })).await.text());
    sleep(Duration::from_millis(200)).await;
    second.ok("POST", &format!("/chats/{id}/stop"), Value::Null).await;
    let text = running.await.unwrap().unwrap();
    assert!(text.contains("\"stopped\":true") && text.contains("Never"), "{text}");
    assert_eq!(idle(&n, &id).await["messages"][3]["stopped"], true);
    db.drop().await;
}

#[tokio::test]
async fn tools_that_change_things_ask_first() {
    let (db, n, model) = start().await;
    let ran = Arc::new(Mutex::new(Vec::new()));
    let server = json!({ "name": "desk", "url": desk(ran.clone()).await, "auth": "none" });
    n.ok("POST", "/mcp/servers", server).await;
    let options = n.ok("GET", "/chats/options", Value::Null).await;
    assert_eq!(options["servers"], json!([{ "name": "desk", "tools": 2, "personal": false, "connected": true }]));

    model.says(calls(&[("1", "desk__look_up"), ("2", "desk__erase")]));
    let said = events(ask(&n, json!({ "text": "Tidy", "servers": ["desk"] })).await).await;
    let id = said[0]["id"].as_str().unwrap();
    let sent = model.last();
    assert_eq!(sent["tools"][0]["function"]["name"], "desk__erase");
    assert!(sent["messages"][0]["content"].as_str().unwrap().contains("Be tidy"));
    let all = messages(&said);
    assert_eq!(all[1]["tool_calls"][0]["title"], "Look up");
    assert_eq!((all.len(), &all[2]["content"]), (3, &json!("look.up done")));
    assert_eq!(*ran.lock().unwrap(), ["look.up"], "the other one waits");

    model.says(json!({ "content": "Done" }));
    let said = events(ask(&n, json!({ "chat": id, "servers": ["desk"], "answers": { "2": true } })).await).await;
    assert_eq!(messages(&said)[1]["content"], "Done");
    assert_eq!(*ran.lock().unwrap(), ["look.up", "erase"]);
    let roles: Vec<Value> = model.last()["messages"].as_array().unwrap().iter().map(|m| m["role"].clone()).collect();
    assert_eq!(roles, ["system", "user", "assistant", "tool", "tool"]);

    // Refused, then allowed for the rest of the chat.
    model.says(calls(&[("3", "desk__erase")]));
    events(ask(&n, json!({ "chat": id, "text": "More", "servers": ["desk"] })).await).await;
    model.says(calls(&[("4", "desk__erase")]));
    model.says(json!({ "content": "Fine" }));
    let answers = json!({ "chat": id, "servers": ["desk"], "answers": { "3": false }, "allowed": ["desk__erase"] });
    let all = messages(&events(ask(&n, answers).await).await);
    assert_eq!((&all[0]["failed"], &all[2]["content"]), (&json!(true), &json!("erase done")));
    assert_eq!(ran.lock().unwrap().len(), 3);

    // A server that is switched off cannot be used, even if the model tries.
    model.says(calls(&[("5", "desk__erase")]));
    model.says(json!({ "content": "Oh" }));
    let all = messages(&events(ask(&n, json!({ "chat": id, "text": "Now", "allowed": ["desk__erase"] })).await).await);
    assert_eq!((&all[2]["failed"], ran.lock().unwrap().len()), (&json!(true), 3));
    db.drop().await;
}

#[tokio::test]
async fn permissions_and_limits_apply_to_chats() {
    let (db, n, model) = start().await;
    let (person, id) = n.person("p@example.com", "", json!({})).await;
    model.says(json!({ "content": "Hi" }));
    let limits = json!([{ "metric": "requests", "period": "day", "amount": 1, "strict": true }]);
    n.ok("PATCH", &format!("/members/{id}"), json!({ "limits": limits })).await;
    events(ask(&person, json!({ "text": "One" })).await).await;
    let said = events(ask(&person, json!({ "text": "Two" })).await).await;
    assert!(messages(&said)[1]["error"].as_str().unwrap().contains("limit"), "{said:?}");

    n.ok("PATCH", &format!("/members/{id}"), json!({ "limits": [] })).await;
    let policy = n.ok("GET", "/policies", Value::Null).await[0]["id"].as_str().unwrap().to_string();
    let other = json!({ "name": "Default", "models": ["other/*"], "tools": null });
    n.ok("PUT", &format!("/policies/{policy}"), other).await;
    assert_eq!(person.ok("GET", "/chats/options", Value::Null).await["models"], json!([]));
    let said = events(ask(&person, json!({ "text": "Three" })).await).await;
    assert!(messages(&said)[1]["error"].as_str().unwrap().contains("may not use"), "{said:?}");
    db.drop().await;
}

#[tokio::test]
async fn files_are_sent_and_kept() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let model = Model::default();
    n.add_provider(&model.start().await, json!({})).await;
    let picture = json!({ "name": "cat.png", "kind": "image", "data": "data:image/png;base64,AA==" });

    // A file is enough, and names the chat.
    model.says(json!({ "content": "A cat" }));
    let said = events(ask(&n, json!({ "files": [picture] })).await).await;
    assert_eq!(said[0]["title"], "cat.png");
    let id = said[0]["id"].as_str().unwrap();
    assert_eq!(model.last()["messages"][1]["content"][0]["image_url"]["url"], picture["data"]);

    // It is still there for the next question, next to a text file.
    model.says(json!({ "content": "Yes" }));
    let note = json!({ "name": "a.md", "kind": "text", "data": "# Cats" });
    events(ask(&n, json!({ "chat": id, "text": "Same?", "files": [note] })).await).await;
    let sent = model.last();
    assert_eq!(sent["messages"][1]["content"][0]["type"], "image_url");
    assert_eq!(sent["messages"][3]["content"], "<file name=\"a.md\">\n# Cats\n</file>\n\nSame?");
    let (_, chat) = n.api("GET", &format!("/chats/{id}"), Value::Null).await;
    assert_eq!((&chat["messages"][0]["files"][0], &chat["messages"][2]["files"][0]), (&picture, &note));
    let (_, rest) = n.api("GET", &format!("/chats/{id}?from=2"), Value::Null).await;
    assert_eq!(rest["messages"].as_array().unwrap()[..], chat["messages"].as_array().unwrap()[2..]);

    let bad = json!({ "name": "x", "kind": "image", "data": "https://example.com/x.png" });
    assert_eq!(ask(&n, json!({ "chat": id, "files": [bad] })).await.status(), 400);
    assert_eq!(ask(&n, json!({ "chat": id, "files": vec![note; 11] })).await.status(), 400);
    db.drop().await;
}

#[tokio::test]
async fn long_chats_are_compacted() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let model = Model::default();
    n.add_provider(&model.start().await, json!({})).await;
    let kinds = |said: &[Value]| -> Vec<String> {
        said.iter().map(|e| e["message"]["role"].as_str().or(e["type"].as_str()).unwrap().to_owned()).collect()
    };
    let text = |m: &Value| m["content"].as_str().unwrap().to_owned();

    // The model can read 1000 tokens. This takes 850 of them.
    let tx = model.script();
    tx.send(piece(json!({ "content": "y".repeat(400) }))).unwrap();
    tx.send(END.replace(":100,", ":800,").replace(":10}", ":50}")).unwrap();
    drop(tx);
    let said = events(ask(&n, json!({ "text": "x".repeat(2000) })).await).await;
    let id = said[0]["id"].as_str().unwrap().to_owned();
    // A model that calls a tool instead of writing is asked again, with plain text.
    model.says(calls(&[("a", "nothing")]));
    model.says(json!({ "content": "They like x" }));
    model.says(json!({ "content": "Sure" }));
    let said = events(ask(&n, json!({ "chat": id, "text": format!("Go on {}", "z".repeat(1000)) })).await).await;
    assert_eq!(kinds(&said), ["user", "compacting", "summary", "text", "assistant", "done"]);
    let summary = &said[2]["message"];
    assert_eq!((&summary["upto"], &summary["cost_nanos"]), (&json!(2), &json!(240_000)), "both tries are paid for");
    {
        let seen = model.seen.lock().unwrap();
        assert_eq!(seen.len(), 4);
        assert!(text(&seen[1]["messages"][3]).starts_with("Write a summary"));
        assert!(text(&seen[2]["messages"][0]).starts_with("User:\nxxx"));
        let after = seen[3]["messages"].as_array().unwrap();
        assert_eq!(after.len(), 2);
        assert!(text(&after[1]).contains("They like x\n\nGo on zzz"));
    }
    let (_, chat) = n.api("GET", &format!("/chats/{id}"), Value::Null).await;
    assert_eq!((chat["messages"].as_array().unwrap().len(), &chat["cost_nanos"]), (5, &json!(1_260_000)));

    // By hand, everything so far goes. A failure changes nothing.
    model.says(json!({ "content": "" }));
    model.says(json!({ "content": "" }));
    let said = events(ask(&n, json!({ "chat": id, "compact": true })).await).await;
    assert_eq!(kinds(&said), ["compacting", "error", "done"]);
    model.says(json!({ "content": "All of it" }));
    let said = events(ask(&n, json!({ "chat": id, "compact": true })).await).await;
    assert_eq!((&said[1]["message"]["content"], &said[1]["message"]["upto"]), (&json!("All of it"), &json!(5)));
    assert!(text(&model.last()["messages"][1]).contains("They like x"), "the last summary is part of it");
    let said = events(ask(&n, json!({ "chat": id, "compact": true })).await).await;
    assert_eq!(kinds(&said), ["error", "done"]);
    db.drop().await;
}

#[tokio::test]
async fn models_think_as_much_as_they_are_told() {
    let db = Db::new().await;
    let mut n = db.node(KEY_A).await.unwrap();
    n.setup().await;
    let model = Model::default();
    let url = model.start().await;
    n.add_provider(&url, json!({})).await;
    n.add_provider(&url, json!({ "name": "ollama", "kind": "ollama", "keys": [] })).await;
    let ollama = async |n: &Node| {
        let (_, o) = n.api("GET", "/chats/options", Value::Null).await;
        o["models"].as_array().unwrap().iter().find(|m| m["id"] == "ollama/tiny").unwrap().clone()
    };
    let (_, options) = n.api("GET", "/chats/options", Value::Null).await;
    let of =
        |id: &str| options["models"].as_array().unwrap().iter().find(|m| m["id"] == id).unwrap()["thinking"].clone();
    assert_eq!(of("ollama/tiny"), json!({ "levels": ["none", "low", "high"], "default": "high" }));
    assert_eq!(of("mock/switch"), json!({ "levels": ["none", "on"], "default": "on" }));
    assert_eq!(of("mock/tiny"), Value::Null, "not offered if nobody says it can");

    // Ollama only says how much it lets the model read once that runs.
    assert_eq!(ollama(&n).await["context"], 1_000_000);
    *model.running.lock().unwrap() = json!({ "models": [{ "name": "tiny", "context_length": 4096 }] });
    model.says(json!({ "content": "Hi" }));
    let said = events(ask(&n, json!({ "model": "ollama/tiny", "effort": "low", "text": "Hello" })).await).await;
    assert_eq!(model.last()["reasoning"], json!({ "effort": "low" }));
    let news = said.iter().find(|e| e["type"] == "context").unwrap();
    assert_eq!((&news["model"], &news["context"]), (&json!("ollama/tiny"), &json!(4096)));
    let id = said[0]["id"].as_str().unwrap();
    assert_eq!(n.api("GET", &format!("/chats/{id}"), Value::Null).await.1["effort"], "low");
    // It is remembered when the model is not running, also when the list is read again.
    *model.running.lock().unwrap() = json!({ "models": [] });
    let (_, providers) = n.api("GET", "/providers", Value::Null).await;
    let list = providers.as_array().or(providers["providers"].as_array()).unwrap();
    let provider = list.iter().find(|p| p["name"] == "ollama").unwrap()["id"].as_str().unwrap();
    let (status, _) = n.api("POST", &format!("/providers/{provider}/sync"), Value::Null).await;
    assert!(status.is_success(), "{status}");
    assert_eq!(ollama(&n).await["context"], 4096);

    // Nothing is sent by default, and never what the model does not have.
    let cases = [
        ("ollama/tiny", Value::Null, Value::Null),
        ("ollama/tiny", json!("max"), Value::Null),
        ("mock/tiny", json!("low"), Value::Null),
        ("mock/switch", json!("on"), Value::Null),
        ("mock/switch", json!("none"), json!({ "effort": "none" })),
    ];
    for (name, effort, sent) in cases {
        model.says(json!({ "content": "Hi" }));
        let said = events(ask(&n, json!({ "model": name, "effort": effort, "text": "Hello" })).await).await;
        assert!(said.iter().all(|e| e["type"] != "context"), "no news");
        assert_eq!(model.last()["reasoning"], sent, "{name} {effort}");
    }
    db.drop().await;
}

#[tokio::test]
async fn a_team_pays_for_a_chat() {
    let (db, n, model) = start().await;
    let (ann, ann_id) = n.person("ann@example.com", "", json!({})).await;
    let mut teams = vec![];
    for name in ["One", "Two"] {
        let team = n.ok("POST", "/teams", json!({ "name": name })).await["id"].as_str().unwrap().to_owned();
        n.ok("PUT", &format!("/teams/{team}/members/{ann_id}"), json!({ "role": "member" })).await;
        teams.push(team);
    }
    let (one, two) = (&teams[0], &teams[1]);
    let limits = json!([{ "metric": "requests", "period": "month", "amount": 1, "strict": true, "per_person": false }]);
    n.ok("PATCH", &format!("/teams/{one}"), json!({ "limits": limits })).await;
    n.ok("POST", "/policies", json!({ "name": "Nothing", "models": [], "tools": null, "teams": [two] })).await;

    let options = async |q: String| ann.ok("GET", &format!("/chats/options{q}"), Value::Null).await;
    let all = options(String::new()).await;
    assert_eq!((&all["team"], all["teams"].as_array().unwrap().len()), (&json!(one), 2));
    assert!(!all["models"].as_array().unwrap().is_empty());
    let other = options(format!("?team={two}")).await;
    assert_eq!((&other["team"], &other["models"]), (&json!(two), &json!([])));

    assert_eq!(ask(&ann, json!({ "text": "Hi" })).await.status(), 400, "which team?");
    model.says(json!({ "content": "Hello" }));
    let said = events(ask(&ann, json!({ "text": "Hi", "team": one })).await).await;
    assert_eq!(messages(&said)[1]["content"], "Hello");
    let id = said[0]["id"].as_str().unwrap();
    assert_eq!(ann.ok("GET", &format!("/chats/{id}"), Value::Null).await["team_id"], json!(one));
    let said = events(ask(&ann, json!({ "chat": id, "text": "More", "team": one })).await).await;
    assert!(json!(said).to_string().contains("team One"), "the budget is used up: {said:?}");
    let said = events(ask(&ann, json!({ "chat": id, "text": "More", "team": two })).await).await;
    assert!(!json!(said).to_string().contains("Hello"), "not in that team's policy: {said:?}");
    assert_eq!(ann.ok("GET", &format!("/chats/{id}"), Value::Null).await["team_id"], json!(two));
    db.drop().await;
}
