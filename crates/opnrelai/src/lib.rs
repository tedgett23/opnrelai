pub mod access;
pub mod admin;
pub mod auth;
pub mod balance;
pub mod chat;
pub mod config;
pub mod crypto;
pub mod error;
pub mod keys;
pub mod limits;
pub mod logs;
pub mod mcp;
pub mod models;
pub mod people;
pub mod policies;
pub mod pricing;
pub mod providers;
pub mod record;
pub mod relay;
pub mod snapshot;
pub mod sse;
pub mod sso;
pub mod state;
pub mod stats;
pub mod translate;
pub mod ui;
pub mod used_by;

use axum::{Router, routing::get};
use http::{HeaderValue, header};
use state::AppState;
use tower_http::set_header::SetResponseHeaderLayer;

pub fn app(state: AppState) -> Router {
    let set = |name, value| SetResponseHeaderLayer::overriding(name, HeaderValue::from_static(value));
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .nest("/api", admin::router(state.clone()))
        .nest("/v1", relay::router())
        .merge(mcp::serve::router())
        .route("/oauth/client.json", get(mcp::oauth::client_document))
        // MCP clients look for sign-in details here. The web app's page would confuse them.
        .route("/.well-known/{*path}", get(|| async { http::StatusCode::NOT_FOUND }))
        .fallback(ui::serve)
        .layer(set(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
        .layer(set(header::X_FRAME_OPTIONS, "DENY"))
        .layer(set(header::REFERRER_POLICY, "same-origin"))
        .with_state(state)
}
