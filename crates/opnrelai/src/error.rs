//! Errors returned by the admin API. The relay has its own, shaped like OpenAI's.
use axum::{
    Json,
    response::{IntoResponse, Response},
};
use http::StatusCode;
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("{0}")]
    Invalid(String),
    #[error("Sign in to continue")]
    Unauthenticated,
    #[error("{0}")]
    Forbidden(&'static str),
    #[error("Not found")]
    NotFound,
    #[error("{0}")]
    Conflict(String),
    /// Seconds until another password may be tried.
    #[error("Too many wrong passwords. Try again in {}", minutes(*.0))]
    TooManyTries(i64),
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

fn minutes(seconds: i64) -> String {
    match (seconds + 59) / 60 {
        ..=1 => "a minute".into(),
        n => format!("{n} minutes"),
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        match e {
            sqlx::Error::RowNotFound => Self::NotFound,
            sqlx::Error::Database(ref d) if d.is_unique_violation() => {
                Self::Conflict("That name is already in use".into())
            }
            sqlx::Error::Database(ref d) if d.is_foreign_key_violation() => {
                Self::Invalid("Something this refers to no longer exists. Reload the page and try again".into())
            }
            e => Self::Internal(e.into()),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match self {
            Self::Invalid(_) => StatusCode::BAD_REQUEST,
            Self::Unauthenticated => StatusCode::UNAUTHORIZED,
            Self::Forbidden(_) => StatusCode::FORBIDDEN,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::TooManyTries(_) => StatusCode::TOO_MANY_REQUESTS,
            Self::Internal(ref e) => {
                tracing::error!("admin request failed: {e:#}");
                let body = Json(json!({ "error": "Something went wrong. The server log has details." }));
                return (StatusCode::INTERNAL_SERVER_ERROR, body).into_response();
            }
        };
        let mut res = (status, Json(json!({ "error": self.to_string() }))).into_response();
        if let Self::TooManyTries(seconds) = self {
            res.headers_mut().insert(http::header::RETRY_AFTER, seconds.into());
        }
        res
    }
}
