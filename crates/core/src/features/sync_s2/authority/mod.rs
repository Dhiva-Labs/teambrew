//! What an authority serves for S2 (docs/dev/SYNC.md, 6.11 to 6.13):
//! push, preview and holds, under `/api/sync/v1/`.

pub mod holds;
pub mod push;

/// The authority's kill points share the device's switch (13.1).
pub use super::client::fault;

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::json;

use super::error::SyncError;
use super::hooks::Hooks;
use super::protocol::{self, PreviewRequest, PushRequest, ResolveRequest};
use crate::api::{App, AppKind};
use crate::service::Service;

/// Test seam for the `authority_busy` fault (13.2 #5): true for a
/// client_op_id makes its command fail with a temporary error.
pub type BusyFault = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// The authority side of S2 on one workspace.
pub struct Authority {
    pub svc: Arc<Service>,
    pub hooks: Hooks,
    pub busy: Option<BusyFault>,
}

impl Authority {
    pub fn new(svc: Arc<Service>, hooks: Hooks) -> Authority {
        Authority { svc, hooks, busy: None }
    }
}

/// S1's `device::revoke` calls this in its transaction (6.10): the op
/// receipts of the device's clients go; its `sync_client` rows stay, so a
/// lineage is never reused.
pub fn on_device_revoked(tx: &rusqlite::Transaction<'_>, device_id: &str) -> crate::Result<usize> {
    Ok(tx.execute(
        "DELETE FROM op_receipt WHERE client_id IN (SELECT client_id FROM sync_client WHERE device_id = ?1)",
        [device_id],
    )?)
}

/// The routes, with full paths. Not merged into `features::routes()` until
/// the integration wave (see the slice's module notes).
pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/sync/v1/push", post(push_route))
        .route("/api/sync/v1/preview", post(preview_route))
        .route("/api/sync/v1/holds", get(holds_route))
        .route("/api/sync/v1/holds/{id}/resolve", post(resolve_route))
}

/// Only an authority answers these (6.5), and only for protocol 2 (6.4).
fn authority(app: &App, headers: &HeaderMap) -> Result<Authority, SyncError> {
    if app.kind != AppKind::Server {
        return Err(SyncError::new(404, "not_found", "Not found"));
    }
    let p: u32 =
        headers.get("crewline-sync-protocol").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
    if p != protocol::PROTOCOL {
        return Err(SyncError::update_needed(protocol::PROTOCOL, protocol::PROTOCOL));
    }
    let svc = app.service().ok_or_else(|| SyncError::new(503, "unavailable", "The host is updating"))?;
    Ok(Authority { svc, hooks: app.slices.sync_s2.hooks(), busy: None })
}

fn auth(app: &App) -> Result<Arc<dyn super::hooks::CallerAuth>, SyncError> {
    app.slices.sync_s2.auth().ok_or_else(|| SyncError::new(401, "unauthorized", "Sign in to this team again."))
}

async fn run<T: serde::Serialize + Send + 'static>(
    f: impl FnOnce() -> Result<T, SyncError> + Send + 'static,
) -> Response {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => Json(json!(v)).into_response(),
        Ok(Err(e)) => e.into_response(),
        Err(e) => SyncError::new(500, "failed", e.to_string()).into_response(),
    }
}

async fn push_route(State(app): State<Arc<App>>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let a = match authority(&app, &headers) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    let device = match auth(&app).and_then(|x| x.device(&app, &headers)) {
        Ok(d) => d,
        Err(e) => return e.into_response(),
    };
    let req: PushRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return SyncError::invalid(e.to_string()).into_response(),
    };
    run(move || a.push(&device, &req)).await
}

async fn preview_route(State(app): State<Arc<App>>, headers: HeaderMap, Json(req): Json<PreviewRequest>) -> Response {
    let a = match authority(&app, &headers) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    let device = match auth(&app).and_then(|x| x.device(&app, &headers)) {
        Ok(d) => d,
        Err(e) => return e.into_response(),
    };
    run(move || a.preview(&device.user_id, &req.cmd, req.cmd_v, &req.args)).await
}

#[derive(Deserialize)]
struct HoldsQuery {
    #[serde(default)]
    state: Option<String>,
}

async fn holds_route(State(app): State<Arc<App>>, headers: HeaderMap, Query(q): Query<HoldsQuery>) -> Response {
    let a = match authority(&app, &headers) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    let user = match auth(&app).and_then(|x| x.person(&app, &headers)) {
        Ok(u) => u,
        Err(e) => return e.into_response(),
    };
    let open = q.state.as_deref() != Some("all");
    run(move || Ok(json!({"holds": a.holds(&user, open)?}))).await
}

async fn resolve_route(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<ResolveRequest>,
) -> Response {
    let a = match authority(&app, &headers) {
        Ok(a) => a,
        Err(e) => return e.into_response(),
    };
    let user = match auth(&app).and_then(|x| x.person(&app, &headers)) {
        Ok(u) => u,
        Err(e) => return e.into_response(),
    };
    run(move || a.resolve(&user, &id, &req)).await
}
