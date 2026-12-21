//! A failed sync call: a status, a machine code and a sentence
//! (docs/dev/SYNC.md, 6.2). The same shape as S1's `SyncError`; at
//! integration S2's codes join S1's type and this file goes.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

use crate::error::Error;

#[derive(Clone, Debug, PartialEq)]
pub struct SyncError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub extra: Map<String, Value>,
}

impl SyncError {
    pub fn new(status: u16, code: &str, message: impl Into<String>) -> SyncError {
        SyncError { status, code: code.into(), message: message.into(), extra: Map::new() }
    }

    pub fn with(mut self, key: &str, value: Value) -> SyncError {
        self.extra.insert(key.to_string(), value);
        self
    }

    pub fn invalid(message: impl Into<String>) -> SyncError {
        SyncError::new(400, "invalid", message)
    }

    pub fn not_found() -> SyncError {
        SyncError::new(404, "not_found", "That change to review was not found.")
    }

    pub fn out_of_order(last_device_seq: i64) -> SyncError {
        SyncError::new(409, "out_of_order", "Resend from the last change this team processed.")
            .with("last_device_seq", json!(last_device_seq))
    }

    pub fn client_state_mismatch(device_seq: i64, last_device_seq: i64) -> SyncError {
        SyncError::new(
            409,
            "client_state_mismatch",
            "This team has seen another change with that number: start a new client and resend.",
        )
        .with("device_seq", json!(device_seq))
        .with("last_device_seq", json!(last_device_seq))
    }

    pub fn needs_confirmation(preview: Value, hash: &str) -> SyncError {
        SyncError::new(409, "needs_confirmation", "This now moves other tasks than before: check them and confirm.")
            .with("preview", preview)
            .with("preview_hash", json!(hash))
    }

    pub fn update_needed(min: u32, max: u32) -> SyncError {
        SyncError::new(426, "update_needed", "This app and the team speak different sync versions.")
            .with("protocols", json!({"min": min, "max": max}))
    }

    pub fn body(&self) -> Value {
        let mut m = self.extra.clone();
        m.insert("error".into(), Value::String(self.message.clone()));
        m.insert("code".into(), Value::String(self.code.clone()));
        Value::Object(m)
    }

    /// Reads a 6.2 body back, on the device.
    pub fn from_body(status: u16, body: &Value) -> SyncError {
        let mut extra = body.as_object().cloned().unwrap_or_default();
        let message = extra.remove("error").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        let code = extra.remove("code").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        SyncError { status, code, message, extra }
    }
}

impl From<Error> for SyncError {
    fn from(e: Error) -> Self {
        match e {
            Error::Invalid(m) => SyncError::invalid(m),
            Error::NotFound(_) => SyncError::not_found(),
            Error::Conflict(m) | Error::Refused(m) => SyncError::new(409, "conflict", m),
            other => {
                eprintln!("teambrew: sync error: {other}");
                SyncError::new(503, "unavailable", "The host is busy; try again shortly.")
                    .with("retry_after_s", json!(5))
            }
        }
    }
}

impl IntoResponse for SyncError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(self.body())).into_response()
    }
}
