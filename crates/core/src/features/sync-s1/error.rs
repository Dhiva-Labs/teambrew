//! A failed sync call: a status, a machine code and a sentence (SYNC.md,
//! 6.2). It extends the core's `{"error": msg}` body and leaves `ApiError`
//! alone.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

use super::protocol::{ErrorBody, NoCopy, ProtocolRange};

#[derive(Clone, Debug)]
pub struct SyncError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub extra: Map<String, Value>,
}

impl SyncError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> SyncError {
        SyncError { status, code, message: message.into(), extra: Map::new() }
    }

    pub fn with(mut self, key: &str, value: Value) -> SyncError {
        self.extra.insert(key.to_string(), value);
        self
    }

    pub fn invalid(message: impl Into<String>) -> SyncError {
        SyncError::new(StatusCode::BAD_REQUEST, "invalid", message)
    }

    pub fn unauthorized() -> SyncError {
        SyncError::new(StatusCode::UNAUTHORIZED, "unauthorized", "Sign in to this team again.")
    }

    pub fn revoked() -> SyncError {
        SyncError::new(StatusCode::UNAUTHORIZED, "revoked", "This computer's offline copy was revoked.")
    }

    pub fn expired() -> SyncError {
        SyncError::new(StatusCode::UNAUTHORIZED, "expired", "Sign in to refresh this offline copy.")
    }

    pub fn epoch_changed(epoch: &super::protocol::Epoch) -> SyncError {
        SyncError::new(
            StatusCode::UNAUTHORIZED,
            "epoch_changed",
            "This team was restored from a backup. Sign in again to rebuild the offline copy.",
        )
        .with("epoch", json!(epoch))
    }

    pub fn bad_credentials() -> SyncError {
        SyncError::new(StatusCode::UNAUTHORIZED, "bad_credentials", "That email and password don't match.")
    }

    pub fn copy_not_allowed(reason: NoCopy, team: &str) -> SyncError {
        SyncError::new(StatusCode::FORBIDDEN, "copy_not_allowed", reason.sentence(team))
            .with("reason", json!(reason.as_str()))
    }

    pub fn update_needed(served: ProtocolRange, app_version: &str) -> SyncError {
        SyncError::new(
            StatusCode::UPGRADE_REQUIRED,
            "update_needed",
            "This app and the team's Crewline speak different sync versions.",
        )
        .with("protocols", json!(served))
        .with("app_version", json!(app_version))
    }

    pub fn not_found(what: &str) -> SyncError {
        SyncError::new(StatusCode::NOT_FOUND, "not_found", format!("That {what} was not found."))
    }

    pub fn forbidden(message: impl Into<String>) -> SyncError {
        SyncError::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    pub fn unavailable(message: impl Into<String>) -> SyncError {
        SyncError::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", message).with("retry_after_s", json!(5))
    }

    pub fn body(&self) -> ErrorBody {
        ErrorBody { error: self.message.clone(), code: self.code.to_string(), extra: self.extra.clone() }
    }
}

impl From<crate::Error> for SyncError {
    fn from(e: crate::Error) -> SyncError {
        match e {
            crate::Error::Invalid(m) => SyncError::invalid(m),
            crate::Error::NotFound(what) => SyncError::not_found(what),
            crate::Error::Conflict(m) | crate::Error::Refused(m) => SyncError::new(StatusCode::CONFLICT, "invalid", m),
            other => {
                eprintln!("crewline: sync error: {other}");
                SyncError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "Something went wrong.")
            }
        }
    }
}

impl From<rusqlite::Error> for SyncError {
    fn from(e: rusqlite::Error) -> SyncError {
        SyncError::from(crate::Error::from(e))
    }
}

impl IntoResponse for SyncError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body())).into_response()
    }
}

pub type SyncResult<T> = Result<T, SyncError>;

#[cfg(test)]
mod tests {
    use super::*;

    /// SYNC.md, 6.2 and 6.10: a member asking for every device, or revoking
    /// another person's, gets 403 `forbidden`.
    #[test]
    fn forbidden_answers_its_own_code() {
        let e = SyncError::forbidden("Only owners and admins see every device.");
        assert_eq!(e.status, StatusCode::FORBIDDEN);
        assert_eq!(e.body().code, "forbidden");
        let body = serde_json::to_value(e.body()).unwrap();
        assert_eq!(body["code"], json!("forbidden"));
        assert_eq!(body["error"], json!("Only owners and admins see every device."));
    }
}
