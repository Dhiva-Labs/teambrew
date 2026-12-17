//! Who a request on a team server acts as. A stub until the server slice
//! builds sign-in: every request is refused.

use std::sync::Arc;

use axum::Json;
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::api::App;
use crate::service::Actor;

/// The actor a server request acts as, from its session or API token;
/// 401 when it has neither. Called by `api::actor::CurrentActor`.
pub async fn actor_from_parts(_app: &Arc<App>, _parts: &mut Parts) -> Result<Actor, Response> {
    Err((StatusCode::UNAUTHORIZED, Json(json!({ "error": "Sign in first." }))).into_response())
}
