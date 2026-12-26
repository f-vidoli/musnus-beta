//! Shared error type and JSON error envelope.
//!
//! Handlers return `AppError`; Axum converts it to `{ "ok": false, "error": ... }`
//! with the appropriate HTTP status. Low-level I/O/SQL/JSON errors are mapped
//! to 500; handlers may include underlying text in the message for debugging.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::fmt;

/// An HTTP failure with a client-safe message. Status codes are chosen by the
/// caller; conversions from infrastructure errors default to 500.
#[derive(Debug)]
pub struct AppError {
    status: StatusCode,
    message: String,
}

impl AppError {
    /// Build an error with an explicit status and message.
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    /// 400: malformed request, validation failure, or rejected operation.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    /// 403: missing scope, invalid key, or disabled module.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }

    /// 404: unknown entry/module/key target.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    /// 502: upstream/module failure (download, build, or process error).
    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, message)
    }

    /// 503: dependency/configuration not available (e.g. bot token unset).
    pub fn service_unavailable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, message.into())
    }

    /// 500: unexpected server-side failure.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, message)
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} error: {}", self.status, self.message)
    }
}

impl std::error::Error for AppError {}

/// Always return the consistent JSON envelope used by the API clients.
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({ "ok": false, "error": self.message })),
        )
            .into_response()
    }
}

/// Pool failures are server-side errors, not client mistakes.
impl From<r2d2::Error> for AppError {
    fn from(err: r2d2::Error) -> Self {
        Self::internal(format!("database pool error: {err}"))
    }
}

/// SQLite errors are treated as internal failures; callers that expect a
/// missing row map the error to 404 before conversion.
impl From<rusqlite::Error> for AppError {
    fn from(err: rusqlite::Error) -> Self {
        Self::internal(format!("database error: {err}"))
    }
}

/// Filesystem/process I/O errors are internal failures.
impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        Self::internal(format!("io error: {err}"))
    }
}

/// Serialization/deserialization failures are internal failures.
impl From<serde_json::Error> for AppError {
    fn from(err: serde_json::Error) -> Self {
        Self::internal(format!("json error: {err}"))
    }
}
