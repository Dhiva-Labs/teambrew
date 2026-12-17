//! The copy view's S2 part (docs/dev/SYNC.md, 7.6 and 12.2): the write
//! intercept, and the routes under `/api/sync/view/` that the "Changes to
//! review" panel, the pending badges and Ctrl+Z use.
//!
//! Hook for the integration wave: S1's `start_view` builds the view's `App`
//! with `AppKind::Copy`, sets `app.slices.sync_s2.copy` to this team's
//! [`TeamCopy`], merges [`routes`], and installs [`intercept`] as a layer in
//! place of S1's read-only write guard when the copy is "Read and edit".
//! Core and slice write handlers are then never reached on a copy view.

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::to_bytes;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use super::engine::{Submitted, TeamCopy};
use super::transport::CallError;
use crate::api::App;
use crate::api::handlers::{ApiError, blocking};
use crate::error::Error;
use crate::features::sync_s2::protocol::{Command, ResolveRequest};
use crate::service::query;

fn copy_of(app: &App) -> Option<Arc<TeamCopy>> {
    app.slices.sync_s2.copy()
}

fn refuse(status: StatusCode, code: &str, msg: String) -> Response {
    (status, Json(json!({"error": msg, "code": code}))).into_response()
}

/// The routes a copy view adds, all under `/api/sync/view/`.
pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/sync/view/pending", get(pending))
        .route("/api/sync/view/review", get(review))
        .route("/api/sync/view/undo", post(undo))
        .route("/api/sync/view/export-pending", get(export_pending))
        .route("/api/sync/view/failed/{op}/dismiss", post(dismiss))
        .route("/api/sync/view/holds/{id}/resolve", post(resolve))
}

fn team(app: &App) -> Result<Arc<TeamCopy>, ApiError> {
    copy_of(app).ok_or(ApiError(Error::NotFound("offline copy")))
}

/// `GET /api/sync/view/pending`: the entities of pending events, for badges.
async fn pending(State(app): State<Arc<App>>) -> Result<Json<Value>, ApiError> {
    let t = team(&app)?;
    let entities = blocking(move || t.read(true, super::working::pending_entities)).await?;
    Ok(Json(json!({"entities": entities})))
}

async fn review(State(app): State<Arc<App>>) -> Result<Json<Value>, ApiError> {
    let t = team(&app)?;
    let r = blocking(move || super::review::changes_to_review(&t)).await?;
    Ok(Json(serde_json::to_value(r).map_err(Error::from)?))
}

async fn export_pending(State(app): State<Arc<App>>) -> Result<Json<Value>, ApiError> {
    let t = team(&app)?;
    let e = blocking(move || super::pending::export_pending(&t)).await?;
    Ok(Json(json!({"json": e.json, "text": e.text})))
}

async fn dismiss(State(app): State<Arc<App>>, Path(op): Path<String>) -> Result<Json<Value>, ApiError> {
    let t = team(&app)?;
    let done = blocking(move || t.outbox.dismiss_failed(&op)).await?;
    Ok(Json(json!({"dismissed": done})))
}

async fn resolve(State(app): State<Arc<App>>, Path(id): Path<String>, Json(req): Json<ResolveRequest>) -> Response {
    let Some(t) = copy_of(&app) else { return refuse(StatusCode::NOT_FOUND, "not_found", "No offline copy".into()) };
    let team_name = t.team.clone();
    let out = tokio::task::spawn_blocking(move || t.resolve(&id, &req)).await;
    match out {
        Ok(Ok(r)) => Json(serde_json::to_value(r).unwrap_or(Value::Null)).into_response(),
        Ok(Err(CallError::Sync(e))) => e.into_response(),
        Ok(Err(CallError::Unreachable(_))) => {
            refuse(StatusCode::SERVICE_UNAVAILABLE, "unreachable", format!("Needs a connection to {team_name}"))
        }
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "failed", e.to_string()),
    }
}

async fn undo(State(app): State<Arc<App>>) -> Response {
    let Some(t) = copy_of(&app) else { return refuse(StatusCode::NOT_FOUND, "not_found", "No offline copy".into()) };
    let out = tokio::task::spawn_blocking(move || t.undo()).await;
    match out {
        Ok(Ok(s)) => submitted(s, StatusCode::OK, None),
        Ok(Err(e)) => ApiError(e).into_response(),
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "failed", e.to_string()),
    }
}

/// What an accepted write answers: the entity as the view now shows it.
fn submitted(s: Submitted, ok: StatusCode, body: Option<Value>) -> Response {
    match s {
        Submitted::Applied { .. } => (ok, Json(body.unwrap_or(json!({"ok": true})))).into_response(),
        Submitted::Queued { client_op_id } => {
            let mut r = (ok, Json(body.unwrap_or(json!({"ok": true, "pending": true})))).into_response();
            if let Ok(v) = HeaderValue::from_str(&client_op_id) {
                r.headers_mut().insert("crewline-pending", v);
            }
            r
        }
        Submitted::Held { hold, .. } => {
            (StatusCode::CONFLICT, Json(json!({"error": hold.reason, "code": "held", "hold": hold}))).into_response()
        }
        Submitted::Rejected { reason, .. } => {
            (StatusCode::CONFLICT, Json(json!({"error": reason, "code": "rejected"}))).into_response()
        }
    }
}

/// The task a command is about, for the answer (`commands::answer_for`).
fn task_of(cmd: &Command) -> Option<String> {
    let a = &cmd.args;
    match cmd.cmd.as_str() {
        "create_task" | "update_task" | "move_task" | "assign_task" | "set_status" | "delete_task" | "restore_task" => {
            a.get("id").and_then(Value::as_str).map(str::to_string)
        }
        "add_comment" => a.get("task_id").and_then(Value::as_str).map(str::to_string),
        _ => None,
    }
}

/// Maps every write on a copy view to a command (12.2). Reads, and this
/// slice's own `/api/sync/view/` routes, pass through.
pub async fn intercept(State(app): State<Arc<App>>, req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let Some(t) = copy_of(&app) else { return next.run(req).await };
    if method == Method::GET
        || method == Method::HEAD
        || !path.starts_with("/api/")
        || path.starts_with("/api/sync/view/")
    {
        return next.run(req).await;
    }
    if t.level() != "read_edit" {
        let msg = format!("{}'s admin allows read-only copies", t.team);
        return refuse(StatusCode::CONFLICT, "read_only_copy", msg);
    }
    let bytes = match to_bytes(req.into_body(), 1 << 20).await {
        Ok(b) => b,
        Err(_) => return refuse(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "The change is too large".into()),
    };
    let body: Value = if bytes.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => return refuse(StatusCode::BAD_REQUEST, "invalid", e.to_string()),
        }
    };
    let m = method.as_str().to_string();
    let out = tokio::task::spawn_blocking(move || -> crate::Result<Option<(Submitted, Option<Value>, bool)>> {
        let actor = t.device.user_id.clone();
        let Some(cmd) = t.read(true, |c| super::commands::from_rest(&m, &path, &body, c, &actor))? else {
            return Ok(None);
        };
        let created = cmd.cmd == "create_task";
        let task = task_of(&cmd);
        let s = t.submit(cmd)?;
        let answer = match (&s, task) {
            (Submitted::Applied { .. } | Submitted::Queued { .. }, Some(id)) => {
                t.read(true, |c| Ok(serde_json::to_value(query::task(c, &id)?)?)).ok()
            }
            _ => None,
        };
        Ok(Some((s, answer, created)))
    })
    .await;
    match out {
        Ok(Ok(Some((s, answer, created)))) => {
            submitted(s, if created { StatusCode::CREATED } else { StatusCode::OK }, answer)
        }
        Ok(Ok(None)) => {
            let team = copy_of(&app).map(|t| t.team.clone()).unwrap_or_default();
            refuse(
                StatusCode::CONFLICT,
                "not_in_offline_copy",
                format!("Not available in an offline copy: open {team} online to do this"),
            )
        }
        Ok(Err(e)) => ApiError(e).into_response(),
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "failed", e.to_string()),
    }
}

