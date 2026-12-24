//! The API that clients call: OpenAI's and Anthropic's, whichever provider answers.
use crate::{
    balance::Attempt,
    crypto::VIRTUAL_KEY_PREFIX,
    limits::Refusal,
    logs::{AttemptLog, Entry, Receipt},
    pricing,
    providers::Kind,
    record::Capture,
    snapshot::{Api, NoRoute, Provider, Snapshot, VirtualKey},
    sse::Splitter,
    state::AppState,
    translate::{self, ChatToMessages, HideUsage, MessagesToChat},
};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Path, Request, State},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get, post},
};
use bytes::Bytes;
use futures_util::{Stream, StreamExt, stream::BoxStream};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use std::{
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use uuid::Uuid;

/// Lets a caller authenticate to us while `Authorization` is forwarded to the provider.
pub const KEY_HEADER: &str = "x-opnrelai-key";
const API_KEY: HeaderName = HeaderName::from_static("x-api-key");
const ANTHROPIC_VERSION: HeaderName = HeaderName::from_static("anthropic-version");
const ANTHROPIC_BETA: HeaderName = HeaderName::from_static("anthropic-beta");
/// Error bodies and untranslated replies are read whole, up to this size.
const MAX_REPLY: usize = 64 * 1024 * 1024;

pub fn router() -> Router<AppState> {
    fn endpoint(api: Api) -> MethodRouter<AppState> {
        post(move |State(state): State<AppState>, req: Request| async move {
            relay(state, api, req).await.unwrap_or_else(|e| e.response(api.is_anthropic()))
        })
    }
    let mut router = Router::new();
    for api in
        [Api::Chat, Api::Completions, Api::Responses, Api::Compact, Api::Embeddings, Api::Messages, Api::CountTokens]
    {
        router = router.route(api.path(), endpoint(api));
    }
    router
        .route("/models", get(models))
        .route("/models/{*id}", get(model))
        .fallback(|| async {
            RelayError::new(StatusCode::NOT_FOUND, "unknown_url", "This endpoint does not exist on this gateway")
        })
        .method_not_allowed_fallback(|| async {
            RelayError::new(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed", "Method not allowed")
        })
}

#[derive(Debug)]
pub struct RelayError {
    status: StatusCode,
    code: &'static str,
    message: String,
    retry_after: Option<HeaderValue>,
    /// The provider's own error, when the client can read it as it is.
    raw: Option<Bytes>,
    /// Tells the official SDKs not to try again by themselves.
    hopeless: bool,
}

impl RelayError {
    pub fn message(&self) -> &str {
        &self.message
    }

    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self { status, code, message: message.into(), retry_after: None, raw: None, hopeless: false }
    }

    /// In the shape the client's SDK knows how to read.
    fn response(self, anthropic: bool) -> Response {
        let mut response = if let Some(raw) = self.raw {
            (self.status, [(header::CONTENT_TYPE, "application/json")], raw).into_response()
        } else if anthropic {
            let kind = match self.status.as_u16() {
                401 => "authentication_error",
                403 => "permission_error",
                404 => "not_found_error",
                413 => "request_too_large",
                429 => "rate_limit_error",
                529 => "overloaded_error",
                500.. => "api_error",
                _ => "invalid_request_error",
            };
            let body = json!({ "type": "error", "error": { "type": kind, "message": self.message } });
            (self.status, Json(body)).into_response()
        } else {
            let kind = if self.status.is_server_error() { "api_error" } else { "invalid_request_error" };
            let body = json!({ "error": { "message": self.message, "type": kind, "param": null, "code": self.code } });
            (self.status, Json(body)).into_response()
        };
        if let Some(v) = self.retry_after {
            response.headers_mut().insert(header::RETRY_AFTER, v);
        }
        if self.hopeless {
            response.headers_mut().insert("x-should-retry", HeaderValue::from_static("false"));
        }
        response
    }
}

impl From<Refusal> for RelayError {
    fn from(r: Refusal) -> Self {
        let Refusal::Over { limit, wait } = r else {
            let message = "A strict limit applies to this key, and usage cannot be checked right now";
            return Self::new(StatusCode::SERVICE_UNAVAILABLE, "limits_unavailable", message);
        };
        let code = if limit.is_budget() { "insufficient_quota" } else { "rate_limit_exceeded" };
        let mut e = Self::new(StatusCode::TOO_MANY_REQUESTS, code, limit.describe(wait));
        e.retry_after = Some(HeaderValue::from(wait.as_secs().max(1)));
        e.hopeless = wait > Duration::from_secs(60);
        e
    }
}

impl IntoResponse for RelayError {
    fn into_response(self) -> Response {
        self.response(false)
    }
}

/// The virtual key a caller sent, whichever header their client puts it in.
pub fn sent_key(headers: &HeaderMap) -> Option<&str> {
    let token = match headers.get(KEY_HEADER) {
        Some(v) => v.to_str().ok(),
        // OpenAI clients use one of these and Anthropic clients the other. The one that is not
        // ours may be a credential to forward.
        None => [header::AUTHORIZATION, API_KEY].iter().find_map(|h| {
            let v = headers.get(h)?.to_str().ok()?;
            let token = v.split_once(' ').filter(|(s, _)| s.eq_ignore_ascii_case("bearer")).map_or(v, |(_, t)| t);
            token.trim().starts_with(VIRTUAL_KEY_PREFIX).then_some(token)
        }),
    };
    token.map(str::trim)
}

fn authenticate<'s>(snap: &'s Snapshot, headers: &HeaderMap) -> Result<&'s Arc<VirtualKey>, RelayError> {
    sent_key(headers).and_then(|t| snap.key(t)).ok_or_else(|| {
        RelayError::new(
            StatusCode::UNAUTHORIZED,
            "invalid_api_key",
            "Missing, unknown, disabled or expired OpnRelAI key",
        )
    })
}

async fn relay(state: AppState, api: Api, req: Request) -> Result<Response, RelayError> {
    let snap = state.snapshot.load_full();
    let (parts, body) = req.into_parts();
    let key = authenticate(&snap, &parts.headers)?;
    let body = to_bytes(body, state.config.max_body_bytes).await.map_err(|e| {
        if std::error::Error::source(&e).is_some_and(|s| s.is::<http_body_util::LengthLimitError>()) {
            RelayError::new(StatusCode::PAYLOAD_TOO_LARGE, "request_too_large", "The request body is too large")
        } else {
            RelayError::new(StatusCode::BAD_REQUEST, "invalid_body", "The request body could not be read")
        }
    })?;
    send(state, &snap, key, api, &parts.headers, parts.uri.query(), body, None).await
}

/// Relays a request for a key. `receipt` hears what it cost once the reply has ended.
#[allow(clippy::too_many_arguments)]
pub async fn send(
    state: AppState,
    snap: &Snapshot,
    key: &VirtualKey,
    api: Api,
    headers: &HeaderMap,
    query: Option<&str>,
    body: Bytes,
    receipt: Option<oneshot::Sender<Receipt>>,
) -> Result<Response, RelayError> {
    let started = Instant::now();
    let ask = Ask::read(&body)?;
    let settings = snap.org(key.org_id);
    let entry = Entry {
        id: Uuid::now_v7(),
        parent_id: None,
        org_id: key.org_id,
        team_id: key.team_id,
        user_id: key.user_id,
        key_id: key.id,
        key_name: key.name.clone(),
        api,
        requested_model: ask.model.chars().take(500).collect(),
        provider: None,
        model: None,
        status: 0,
        error: None,
        streamed: ask.stream,
        latency: Duration::ZERO,
        ttft: None,
        attempts: vec![],
        price: None,
        price_first: false,
        response: None,
        log_content: settings.log_content,
        request: settings.log_content.then(|| body.clone()),
        headers: settings.log_headers.then(|| describe_headers(headers)),
        request_bytes: body.len(),
        limits: key.limits.clone(),
        receipt,
    };
    // From here on, dropping the log in any way still records the request.
    let mut log = Log::new(state.clone(), started, entry);
    let call = Call { state: &state, api, ask: &ask, body: &body, headers, query };
    let result = call.run(snap, key, &mut log).await;
    match result {
        // The body carries the log and finishes it when the last byte has gone out.
        Ok(reply) => Ok(reply.respond(log, api, &ask, started)),
        Err(e) => {
            log.finish(e.status, Some(e.message.clone()));
            Err(e)
        }
    }
}

pub struct Log {
    state: AppState,
    started: Instant,
    entry: Option<Entry>,
}

impl Log {
    pub fn new(state: AppState, started: Instant, entry: Entry) -> Self {
        Self { state, started, entry: Some(entry) }
    }

    pub fn entry(&mut self) -> &mut Entry {
        self.entry.as_mut().expect("only used before the log is finished")
    }

    pub fn finish(&mut self, status: StatusCode, error: Option<String>) {
        if let Some(mut e) = self.entry.take() {
            e.latency = self.started.elapsed();
            e.status = status.as_u16();
            e.error = error.map(|e| e.chars().take(2000).collect());
            self.state.logs.push(e, &self.state.limits);
        }
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        // 499 is the usual code for a client that left before the answer.
        self.finish(StatusCode::from_u16(499).expect("in range"), Some("The client disconnected".into()));
    }
}

/// What we need to know about a request, read without parsing the rest of it.
struct Ask {
    model: String,
    stream: bool,
    /// The client left the choice of a final usage chunk to us.
    usage_unset: bool,
    wants_usage: bool,
}

#[derive(Deserialize)]
struct Peek<'a> {
    #[serde(borrow)]
    model: &'a RawValue,
    stream: Option<bool>,
    stream_options: Option<Value>,
}

/// Serde rejects a duplicate `model`, which could otherwise mean one thing to us and another to
/// the provider.
fn peek(body: &[u8]) -> Result<Peek<'_>, RelayError> {
    serde_json::from_slice(body)
        .map_err(|e| RelayError::new(StatusCode::BAD_REQUEST, "invalid_json", format!("Invalid request body: {e}")))
}

impl Ask {
    fn read(body: &[u8]) -> Result<Self, RelayError> {
        let p = peek(body)?;
        let model = serde_json::from_str(p.model.get())
            .map_err(|_| RelayError::new(StatusCode::BAD_REQUEST, "invalid_model", "`model` must be a string"))?;
        Ok(Self {
            model,
            stream: p.stream == Some(true),
            usage_unset: p.stream_options.is_none(),
            wants_usage: p.stream_options.is_some_and(|o| o["include_usage"] == true),
        })
    }
}

/// Swaps the model name and leaves every other byte alone, so fields we do not know still work.
fn replace_model(body: &[u8], model: &str) -> Result<Vec<u8>, RelayError> {
    let raw = peek(body)?.model.get();
    let start = raw.as_ptr() as usize - body.as_ptr() as usize;
    let name = Value::from(model).to_string();
    Ok([&body[..start], name.as_bytes(), &body[start + raw.len()..]].concat())
}

/// Adds a field to a JSON object that is known not to have it.
fn add_field(body: &mut Vec<u8>, field: &str) {
    let open = body.iter().position(|b| *b == b'{').expect("the body was parsed as an object");
    // An object that got this far has a `model`, so a comma always follows.
    body.splice(open + 1..open + 1, format!("{field},").into_bytes());
}

struct Call<'a> {
    state: &'a AppState,
    api: Api,
    ask: &'a Ask,
    body: &'a Bytes,
    headers: &'a HeaderMap,
    query: Option<&'a str>,
}

/// A provider's answer, ready to be passed on.
struct Reply {
    upstream: reqwest::Response,
    /// The provider's endpoint that answered.
    api: Api,
    /// We asked for a usage chunk the client does not expect.
    hide_usage: bool,
}

enum Failure {
    /// Trying elsewhere may help.
    Retry(RelayError),
    /// This provider cannot take the request, but another in the route may.
    Skip(RelayError),
    /// The request itself is at fault, so every provider would refuse it.
    Final(RelayError),
}

impl Call<'_> {
    async fn run(&self, snap: &Snapshot, key: &VirtualKey, log: &mut Log) -> Result<Reply, RelayError> {
        let unknown = || {
            let message = format!("No provider offers the model `{}`", self.ask.model);
            RelayError::new(StatusCode::NOT_FOUND, "model_not_found", message)
        };
        let route = snap.resolve(key.org_id, &key.access, &self.ask.model).map_err(|e| match e {
            NoRoute::Unknown => unknown(),
            NoRoute::NotAllowed => {
                let message = format!("This key may not use the model `{}`", self.ask.model);
                RelayError::new(StatusCode::FORBIDDEN, "model_not_allowed", message)
            }
        })?;
        let mut plan = self.state.health.plan(&route);
        if plan.is_empty() {
            return Err(unknown());
        }
        plan.retain(|a| a.provider.kind.serves(&a.model, self.api).is_some());
        if plan.is_empty() {
            let message = format!("The provider of `{}` does not support {}", self.ask.model, self.api.path());
            return Err(RelayError::new(StatusCode::BAD_REQUEST, "unsupported_endpoint", message));
        }

        self.state.limits.admit(&key.limits).await?;

        let mut last = None;
        for (i, attempt) in plan.iter().enumerate() {
            let mut again = attempt.only_key;
            loop {
                let began = Instant::now();
                let result = self.attempt(attempt).await;
                let entry = log.entry();
                entry.provider = Some(attempt.provider.name.clone());
                entry.model = Some(attempt.model.clone());
                let (status, error) = match &result {
                    Ok(r) => (Some(r.upstream.status().as_u16()), None),
                    Err((status, Failure::Retry(e) | Failure::Skip(e) | Failure::Final(e))) => {
                        (*status, Some(e.message.clone()))
                    }
                };
                entry.attempts.push(AttemptLog {
                    provider: attempt.provider.name.clone(),
                    model: attempt.model.clone(),
                    status,
                    error,
                    ms: began.elapsed().as_millis() as u64,
                });
                match result {
                    Ok(reply) => {
                        self.state.health.succeeded(attempt);
                        entry.price = attempt.provider.price(&attempt.model);
                        entry.price_first = attempt.provider.price_first.contains(&attempt.model);
                        return Ok(reply);
                    }
                    Err((_, Failure::Final(e))) => return Err(e),
                    Err((_, Failure::Skip(e))) => {
                        last = Some(e);
                        break;
                    }
                    Err((status, Failure::Retry(e))) => {
                        last = Some(e);
                        // A lone key gets one more go, unless waiting a moment cannot help.
                        let brief = status.is_none_or(|s| s >= 500);
                        if !(again && brief) {
                            break;
                        }
                        again = false;
                        tokio::time::sleep(Duration::from_millis(200 + fastrand::u64(0..200))).await;
                    }
                }
            }
            if i + 1 < plan.len() {
                tracing::debug!(provider = attempt.provider.name, "trying the next provider");
            }
        }
        Err(last.expect("the plan had at least one attempt"))
    }

    /// The status is the provider's own, for the log.
    #[allow(clippy::result_large_err)]
    async fn attempt(&self, a: &Attempt) -> Result<Reply, (Option<u16>, Failure)> {
        let provider = &a.provider;
        let api = provider.kind.serves(&a.model, self.api).expect("unsupported attempts were removed");
        let refuse = |message: String| {
            (None, Failure::Skip(RelayError::new(StatusCode::BAD_REQUEST, "unsupported_request", message)))
        };
        let (body, hide_usage) = self.body_for(a, api).map_err(refuse)?;
        let body = if api == Api::Chat { provider.kind.fit(body) } else { body };
        let (headers, own_key) = upstream_headers(a, api, self.headers);
        let query = self.query.filter(|_| api == self.api).map_or(String::new(), |q| format!("?{q}"));
        let url = format!("{}{}{query}", provider.kind.base_for(&provider.base_url, &a.model), api.path());
        let sent = self.state.http.post(url).headers(headers).body(body).send().await;
        let upstream = match sent {
            Ok(r) => r,
            Err(e) => {
                self.state.health.provider_failed(a);
                return Err((None, Failure::Retry(unreachable(provider, e))));
            }
        };

        let status = upstream.status();
        if status.is_success() {
            return Ok(Reply { upstream, api, hide_usage });
        }
        let retry_after = upstream.headers().get(header::RETRY_AFTER).cloned();
        let rest = retry_after.as_ref().and_then(|v| v.to_str().ok()?.parse().ok());
        let body = read_all(upstream).await.unwrap_or_default();
        let said =
            translate::error_message(&body).unwrap_or_else(|| format!("{} returned HTTP {status}", provider.name));
        tracing::debug!(provider = provider.name, %status, "provider refused: {said}");
        let mut error = RelayError::new(status, "provider_error", said.clone());
        error.retry_after = retry_after;
        if api == self.api && serde_json::from_slice::<serde::de::IgnoredAny>(&body).is_ok() {
            error.raw = Some(body);
        }
        let failure = match status.as_u16() {
            _ if own_key && provider.kind.refused_key(status, &said) => {
                self.state.health.rest_key(a, Duration::from_secs(60));
                // The provider's own words may quote part of the key, and a 401 would tell the
                // caller that their key is wrong when it is ours.
                tracing::warn!(provider = provider.name, %status, "the provider rejected its stored API key");
                error = RelayError::new(
                    StatusCode::BAD_GATEWAY,
                    "provider_auth",
                    format!("{} rejected the API key stored for it", provider.name),
                );
                Failure::Retry(error)
            }
            429 => {
                self.state.health.rest_key(a, Duration::from_secs(rest.unwrap_or(5)));
                error.code = "rate_limited";
                Failure::Retry(error)
            }
            500.. => {
                self.state.health.provider_failed(a);
                Failure::Retry(error)
            }
            // Someone else may have the model, or the credit to run it.
            402 | 404 | 408 => Failure::Retry(error),
            // A redirect would mean nothing to the client.
            300..=399 => {
                error.status = StatusCode::BAD_GATEWAY;
                error.raw = None;
                Failure::Retry(error)
            }
            _ => Failure::Final(error),
        };
        Err((Some(status.as_u16()), failure))
    }

    fn body_for(&self, a: &Attempt, api: Api) -> Result<(Bytes, bool), String> {
        let known = pricing::traits(a.provider.kind, &a.model);
        if api == self.api {
            let ask_usage = api == Api::Chat && self.ask.stream && self.ask.usage_unset;
            if self.ask.model == a.model && !ask_usage {
                return Ok((self.body.clone(), false));
            }
            let mut body = replace_model(self.body, &a.model).map_err(|e| e.message)?;
            if ask_usage {
                add_field(&mut body, r#""stream_options":{"include_usage":true}"#);
            }
            return Ok((body.into(), ask_usage));
        }
        let req: Value = serde_json::from_slice(self.body).map_err(|e| format!("Invalid request body: {e}"))?;
        // These take the new name for the limit on tokens, and some of their models refuse the old one.
        let openai = matches!(a.provider.kind, Kind::OpenAi | Kind::Azure) || a.model.starts_with("openai.gpt-");
        let out = match api {
            Api::Messages => translate::chat_to_messages(&req, &a.model, known)?,
            _ => translate::messages_to_chat(&req, &a.model, openai, known)?,
        };
        Ok((out.to_string().into(), false))
    }
}

fn unreachable(provider: &Provider, e: reqwest::Error) -> RelayError {
    let timeout = e.is_timeout();
    tracing::warn!(provider = provider.name, "upstream request failed: {:#}", anyhow::Error::from(e));
    if timeout {
        let message = format!("{} took too long to respond", provider.name);
        RelayError::new(StatusCode::GATEWAY_TIMEOUT, "upstream_timeout", message)
    } else {
        RelayError::new(StatusCode::BAD_GATEWAY, "upstream_unreachable", format!("Could not reach {}", provider.name))
    }
}

async fn read_all(mut res: reqwest::Response) -> Option<Bytes> {
    let mut out = Vec::new();
    while let Some(c) = res.chunk().await.ok()? {
        out.extend_from_slice(&c);
        if out.len() > MAX_REPLY {
            return None;
        }
    }
    Some(out.into())
}

/// The second value says whether the stored key was used.
fn upstream_headers(a: &Attempt, api: Api, incoming: &HeaderMap) -> (HeaderMap, bool) {
    let mut out = HeaderMap::new();
    out.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let native = [ANTHROPIC_VERSION, ANTHROPIC_BETA];
    for name in std::iter::once(&header::ACCEPT).chain(native.iter().filter(|_| api.is_anthropic())) {
        for v in incoming.get_all(name) {
            out.append(name, v.clone());
        }
    }
    if api.is_anthropic() && !out.contains_key(ANTHROPIC_VERSION) {
        out.insert(ANTHROPIC_VERSION, HeaderValue::from_static("2023-06-01"));
    }
    for name in &a.provider.forward_headers {
        // One of our own keys must never reach a provider, whichever header it arrived in.
        let values = incoming.get_all(name).iter().filter(|v| !holds_our_key(v));
        out.remove(name);
        for v in values {
            out.append(name, v.clone());
        }
    }
    // Forwarded credentials replace the stored key.
    let forwarded = out.contains_key(header::AUTHORIZATION) || out.contains_key(API_KEY);
    if let (false, Some(key)) = (forwarded, &a.key) {
        let (name, value) =
            a.provider.kind.credential(&a.model, key.secret.as_bytes()).expect("a stored key is a valid header");
        out.insert(name, value);
    }
    (out, !forwarded)
}

pub fn holds_our_key(v: &HeaderValue) -> bool {
    v.as_bytes().windows(VIRTUAL_KEY_PREFIX.len()).any(|w| w == VIRTUAL_KEY_PREFIX.as_bytes())
}

/// Request headers as JSON for the log, with anything that looks like a credential masked.
pub fn describe_headers(headers: &HeaderMap) -> String {
    let secret = |n: &str| {
        ["auth", "cookie", "key", "token", "secret", "password", "session", "signature"].iter().any(|w| n.contains(w))
    };
    let list: Vec<_> = headers
        .iter()
        .map(|(n, v)| {
            let masked = secret(n.as_str()) || holds_our_key(v);
            json!([n.as_str(), if masked { "[hidden]".into() } else { String::from_utf8_lossy(v.as_bytes()) }])
        })
        .collect();
    Value::from(list).to_string()
}

/// Connection-level headers, plus cookies: the provider's session is not the caller's business.
fn dropped_from_response(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-connection"
            | "set-cookie"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    )
}

impl Reply {
    fn respond(self, mut log: Log, asked: Api, ask: &Ask, started: Instant) -> Response {
        let Self { upstream, api, hide_usage } = self;
        let status = upstream.status();
        let is_stream = upstream
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| v.as_bytes().to_ascii_lowercase().starts_with(b"text/event-stream"));
        log.entry().streamed = is_stream;
        let now = chrono::Utc::now().timestamp();
        let rewrite = match (is_stream, asked == api) {
            (_, true) if !(is_stream && hide_usage) => Rewrite::None,
            (_, true) => Rewrite::Events(Splitter::default(), Box::new(HideUsage)),
            (true, _) => Rewrite::Events(
                Splitter::default(),
                match api {
                    Api::Messages => Box::new(MessagesToChat::new(&ask.model, now, ask.wants_usage)),
                    _ => Box::new(ChatToMessages::new(&ask.model)),
                },
            ),
            (false, _) => {
                let model = ask.model.clone();
                Rewrite::Whole(Box::new(move |v| match api {
                    Api::Messages => translate::messages_response_to_chat(v, &model, now),
                    _ => translate::chat_response_to_messages(v, &model),
                }))
            }
        };
        let mut response = Response::builder().status(status);
        let headers = response.headers_mut().expect("the status is valid");
        let rewritten = !matches!(rewrite, Rewrite::None);
        for (n, v) in upstream.headers() {
            if !dropped_from_response(n) && !(rewritten && n == header::CONTENT_LENGTH) {
                headers.append(n, v.clone());
            }
        }
        let body = RelayBody {
            expected: upstream.content_length(),
            upstream: upstream.bytes_stream().boxed(),
            received: 0,
            capture: Capture::default(),
            rewrite,
            api,
            status,
            started,
            log: Some(log),
        };
        response.body(Body::from_stream(body)).expect("status and headers came from a valid response")
    }
}

enum Rewrite {
    None,
    Events(Splitter, Box<dyn translate::Stream>),
    /// The reply only makes sense as a whole.
    Whole(Box<dyn Fn(&Value) -> Value + Send>),
}

/// Passes a provider's reply to the client as it arrives, and logs it once it ends. If the client
/// leaves, this is dropped, which also closes the connection to the provider.
struct RelayBody {
    upstream: BoxStream<'static, reqwest::Result<Bytes>>,
    expected: Option<u64>,
    received: u64,
    capture: Capture,
    rewrite: Rewrite,
    api: Api,
    status: StatusCode,
    started: Instant,
    /// None once the reply has ended and been logged.
    log: Option<Log>,
}

impl RelayBody {
    fn finish(&mut self, error: Option<&str>) {
        if let Some(mut log) = self.log.take() {
            log.entry().response = Some((self.api, std::mem::take(&mut self.capture)));
            log.finish(self.status, error.map(Into::into));
        }
    }

    fn accept(&mut self, chunk: Bytes) -> Bytes {
        if let Some(log) = &mut self.log
            && log.entry().streamed
            && log.entry().ttft.is_none()
        {
            log.entry().ttft = Some(self.started.elapsed());
        }
        self.received += chunk.len() as u64;
        self.capture.push(chunk.clone());
        match &mut self.rewrite {
            Rewrite::None => chunk,
            Rewrite::Events(splitter, stream) => {
                let mut out = Vec::new();
                splitter.push(&chunk, |e| stream.event(e, &mut out));
                out.into()
            }
            Rewrite::Whole(_) => Bytes::new(),
        }
    }

    /// What is left to send once the provider is done.
    fn last(&mut self) -> Result<Bytes, std::io::Error> {
        match &mut self.rewrite {
            Rewrite::None => Ok(Bytes::new()),
            Rewrite::Events(splitter, stream) => {
                let mut out = Vec::new();
                splitter.finish(|e| stream.event(e, &mut out));
                stream.finish(&mut out);
                Ok(out.into())
            }
            Rewrite::Whole(translate) => {
                let reply = serde_json::from_slice(&self.capture.bytes()).map_err(std::io::Error::other)?;
                Ok(translate(&reply).to_string().into())
            }
        }
    }
}

impl Stream for RelayBody {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        while self.log.is_some() {
            let out = match ready!(self.upstream.poll_next_unpin(cx)) {
                Some(Ok(chunk)) => self.accept(chunk),
                Some(Err(e)) => {
                    tracing::warn!("a provider's reply broke off: {:#}", anyhow::Error::from(e));
                    self.finish(Some("The provider's reply broke off"));
                    return Poll::Ready(Some(Err(std::io::Error::other("the provider's reply broke off"))));
                }
                None => {
                    let last = self.last();
                    self.finish(last.is_err().then_some("The provider's reply could not be read"));
                    match last {
                        Ok(b) => b,
                        Err(e) => return Poll::Ready(Some(Err(e))),
                    }
                }
            };
            if !out.is_empty() {
                return Poll::Ready(Some(Ok(out)));
            }
        }
        Poll::Ready(None)
    }
}

impl Drop for RelayBody {
    fn drop(&mut self) {
        // Nobody asks for more once the promised length or the closing event has gone out.
        let complete = self.expected.is_some_and(|n| self.received >= n) || self.capture.looks_complete();
        self.finish((!complete).then_some("The client disconnected"));
    }
}

fn describe(id: String, owner: &str) -> Value {
    json!({ "id": id, "object": "model", "created": 0, "owned_by": owner })
}

async fn models(State(state): State<AppState>, headers: HeaderMap) -> Response {
    // Anthropic's clients always send this and expect their own list format.
    let anthropic = headers.contains_key(ANTHROPIC_VERSION);
    let snap: Arc<Snapshot> = state.snapshot.load_full();
    let key = match authenticate(&snap, &headers) {
        Ok(k) => k,
        Err(e) => return e.response(anthropic),
    };
    let (routes, models) = snap.models_for(key.org_id, &key.access);
    let mut data: Vec<Value> = routes.into_iter().map(|r| describe(r.into(), "opnrelai")).collect();
    data.extend(models.into_iter().map(|(p, m)| describe(format!("{p}/{m}"), p)));
    if anthropic {
        for m in &mut data {
            *m = json!({ "type": "model", "id": m["id"], "display_name": m["id"], "created_at": "1970-01-01T00:00:00Z" });
        }
        let ends = [data.first(), data.last()].map(|m| m.map_or(Value::Null, |m| m["id"].clone()));
        return Json(json!({ "data": data, "has_more": false, "first_id": ends[0], "last_id": ends[1] }))
            .into_response();
    }
    Json(json!({ "object": "list", "data": data })).into_response()
}

async fn model(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, RelayError> {
    let snap = state.snapshot.load_full();
    let key = authenticate(&snap, &headers)?;
    let missing =
        || RelayError::new(StatusCode::NOT_FOUND, "model_not_found", format!("The model `{id}` does not exist"));
    let (routes, _) = snap.models_for(key.org_id, &key.access);
    if routes.contains(&id.as_str()) {
        return Ok(Json(describe(id, "opnrelai")).into_response());
    }
    let route = snap.resolve(key.org_id, &key.access, &id).map_err(|_| missing())?;
    let target = route.tiers.iter().flatten().next().ok_or_else(missing)?;
    if !target.provider.models.contains(&target.model) {
        return Err(missing());
    }
    Ok(Json(describe(format!("{}/{}", target.provider.name, target.model), &target.provider.name)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::ProviderKey;

    fn attempt(kind: Kind, forward: &[&str]) -> Attempt {
        let secret = HeaderValue::from_static("stored");
        let provider = Provider {
            forward_headers: forward.iter().map(|h| h.parse().unwrap()).collect(),
            ..Provider::empty("p", kind)
        };
        let key = Some(Arc::new(ProviderKey { id: Uuid::nil(), secret, weight: 1 }));
        Attempt { provider: Arc::new(provider), key, model: "m".into(), only_key: true }
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        pairs.iter().map(|(n, v)| (n.parse::<HeaderName>().unwrap(), v.parse().unwrap())).collect()
    }

    const JSON: (&str, &str) = ("content-type", "application/json");

    #[test]
    fn editing_a_request_keeps_every_other_byte() {
        let body = br#"{ "x": 1.10, "nested":{"model":"no"}, "model" : "a\/b" ,"new_field":[1,2] }"#;
        assert_eq!(Ask::read(body).unwrap().model, "a/b");
        let mut out = replace_model(body, "b\"q").unwrap();
        assert_eq!(out, br#"{ "x": 1.10, "nested":{"model":"no"}, "model" : "b\"q" ,"new_field":[1,2] }"#);
        add_field(&mut out, r#""y":1"#);
        let parsed: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(parsed["y"], 1);
    }

    #[test]
    fn bad_bodies_are_rejected() {
        for body in [&br#"{"model":"a","model":"b"}"#[..], b"{}", b"[]", b"nope", br#"{"model":3}"#] {
            assert_eq!(Ask::read(body).err().unwrap().status, StatusCode::BAD_REQUEST);
        }
    }

    #[test]
    fn nothing_is_forwarded_unless_allowed() {
        let incoming = headers(&[
            ("authorization", "Bearer sk-opn-abc"),
            ("cookie", "a=b"),
            ("x-trace", "1"),
            ("anthropic-beta", "b"),
        ]);
        let (out, own) = upstream_headers(&attempt(Kind::OpenAi, &[]), Api::Chat, &incoming);
        assert_eq!(out, headers(&[JSON, ("authorization", "Bearer stored")]));
        assert!(own);
        let (out, _) = upstream_headers(&attempt(Kind::Anthropic, &[]), Api::Messages, &incoming);
        let want = [JSON, ("x-api-key", "stored"), ("anthropic-version", "2023-06-01"), ("anthropic-beta", "b")];
        assert_eq!(out, headers(&want));
    }

    #[test]
    fn forwarded_credentials_replace_the_stored_key_but_never_leak_ours() {
        let a = attempt(Kind::OpenAi, &["authorization", "x-trace"]);
        let (out, own) =
            upstream_headers(&a, Api::Chat, &headers(&[("authorization", "Bearer theirs"), ("x-trace", "1")]));
        assert_eq!(out, headers(&[JSON, ("authorization", "Bearer theirs"), ("x-trace", "1")]));
        assert!(!own);
        let (out, _) = upstream_headers(&a, Api::Chat, &headers(&[("authorization", "Bearer sk-opn-abc")]));
        assert_eq!(out[header::AUTHORIZATION], "Bearer stored");
    }

    #[test]
    fn logged_headers_hide_credentials() {
        let text = describe_headers(&headers(&[
            ("authorization", "Bearer x"),
            ("x-api-key", "x"),
            ("x-custom", "sk-opn-abc"),
            ("user-agent", "curl"),
        ]));
        let hidden =
            r#"[["authorization","[hidden]"],["x-api-key","[hidden]"],["x-custom","[hidden]"],["user-agent","curl"]]"#;
        assert_eq!(text, hidden);
    }
}
