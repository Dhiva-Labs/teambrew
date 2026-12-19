//! The copy view (plan, 2.8; SYNC.md, 7.6): a second loopback listener that
//! serves one team's offline copy read-only, so the desktop window can read
//! the plan while the team can't be reached.
//!
//! - It is an `App` whose service runs on the replica, served with the core's
//!   own read routes, so every read answers in the same shapes as online.
//!   `/api/instance` answers `mode: "replica"`.
//! - The desktop guard applies unchanged: Host and Origin exactly
//!   `127.0.0.1:<port>`, a per-view random launch secret, the security
//!   headers.
//! - [`copy_guard`] runs before routing: every method other than GET and HEAD
//!   answers 409 `read_only_copy` ("This is a read-only offline copy of
//!   `<team>`."), so no write handler is ever reached. Every answer carries
//!   `crewline-offline-copy-as-of`.
//! - `GET /api/sync/view/status` says it is a copy: team, level, reachable,
//!   `as_of` ("Offline copy as of `<time>`"), state.
//! - The courtesy lock: with `workspace.offline_max_days` set and the last
//!   contact older than that, every `/api/` read but the status answers 423
//!   `copy_locked`. It runs on a clock the person controls and is never
//!   called security.
//!
//! Hook for the integration wave: SYNC.md adds `AppKind::Copy`, so that
//! `CurrentActor` (and `/api/state`'s "me") is the copy's person
//! (`replica_meta.user_id`). On this branch the view is a desktop-kind App;
//! no handler that takes an actor is reached, because writes stop here.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rusqlite::Connection;
use serde_json::{Value, json};

use super::Paths;
use super::replica::{self, OpenProblem};
use super::settings::CopySettings;
use crate::api::{self, App, Mode, Recovery};
use crate::config::Storage;
use crate::db::Store;
use crate::error::{Error, Result};
use crate::ops::DataLock;
use crate::service::Service;

pub const AS_OF_HEADER: &str = "crewline-offline-copy-as-of";
pub const STATUS_PATH: &str = "/api/sync/view/status";

/// Which copy a copy-view listener serves (`app.slices.sync_s1.view`).
#[derive(Clone, Debug)]
pub struct ViewInfo {
    pub instance_id: String,
}

/// The view's mode for a replica: Normal on its service, or a recovery
/// that says why it can't be served ("Connect once to rebuild your offline
/// copy").
pub fn mode_for(replica_path: &Path) -> Mode {
    match replica::open_read(replica_path) {
        Ok(_) => match Store::open(replica_path) {
            Ok(store) => Mode::Normal(Arc::new(Service::new(Arc::new(store)))),
            Err(_) => Mode::Recovery(problem("damaged")),
        },
        Err(OpenProblem::Rebuild(_)) => Mode::Recovery(problem("rebuild_offline")),
        Err(OpenProblem::Missing) => Mode::Recovery(problem("removed")),
        Err(OpenProblem::Bad(_)) => Mode::Recovery(problem("damaged")),
    }
}

fn problem(reason: &'static str) -> Recovery {
    Recovery { reason, file_schema: 0, program_schema: 0, offers: Vec::new() }
}

/// Makes the copy view's App for `instance_id`, served on `port` with
/// `secret`. `lock` is the desktop app's own data-folder lock.
pub fn view_app(lock: Arc<DataLock>, instance_id: &str, port: u16, secret: String) -> Result<Arc<App>> {
    view_app_with_copy(lock, instance_id, port, secret, None)
}

/// Like [`view_app`], attaching an S2 [`TeamCopy`] when this copy allows
/// offline edits.
pub fn view_app_with_copy(
    lock: Arc<DataLock>,
    instance_id: &str,
    port: u16,
    secret: String,
    copy: Option<Arc<crate::features::sync_s2::client::TeamCopy>>,
) -> Result<Arc<App>> {
    let paths = Paths::new(lock.dir(), instance_id)?;
    let mode = mode_for(&paths.replica());
    let storage = Storage::inspect(lock.dir());
    let app = App::new(mode, port, secret, lock, storage);
    *app.slices.sync_s1.view.write().unwrap_or_else(|e| e.into_inner()) =
        Some(ViewInfo { instance_id: instance_id.to_string() });
    *app.slices.sync_s2.copy.write().unwrap_or_else(|e| e.into_inner()) = copy;
    Ok(Arc::new(app))
}

/// The copy view's router: the core's routes (reads), the S1 & S2 view routes,
/// the S2 write intercept, the copy guard, then the desktop guard outermost.
pub fn router(app: Arc<App>) -> Router {
    // The guards wrap the whole router as one service, so they also run
    // before a method the route doesn't have (no 405 slips past them).
    let inner = api::routes()
        .route(STATUS_PATH, get(status))
        .merge(crate::features::sync_s2::client::view::routes())
        .with_state(app.clone())
        .method_not_allowed_fallback(|| async { (StatusCode::METHOD_NOT_ALLOWED, "Method not allowed") });
    Router::new()
        .fallback_service(inner)
        .layer(middleware::from_fn_with_state(app.clone(), crate::features::sync_s2::client::view::intercept))
        .layer(middleware::from_fn_with_state(app.clone(), copy_guard))
        .layer(middleware::from_fn_with_state(app, api::guard::check))
        .layer(axum::extract::DefaultBodyLimit::max(1 << 20))
}

/// A running copy view.
pub struct ViewHandle {
    pub port: u16,
    /// The per-view launch secret; it reaches Electron only in the
    /// `sync.view` message.
    pub secret: String,
    pub app: Arc<App>,
    pub task: tokio::task::JoinHandle<()>,
}

/// Starts a copy view for `instance_id` on 127.0.0.1, on a free port.
pub async fn start_view(lock: Arc<DataLock>, instance_id: &str) -> Result<ViewHandle> {
    start_view_with_copy(lock, instance_id, None).await
}

/// Starts a copy view for `instance_id`, optionally wired to an S2 [`TeamCopy`].
pub async fn start_view_with_copy(
    lock: Arc<DataLock>,
    instance_id: &str,
    copy: Option<Arc<crate::features::sync_s2::client::TeamCopy>>,
) -> Result<ViewHandle> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let secret = crate::features::sync_s1::authority::device::new_token().replace("crwd_", "");
    let app = view_app_with_copy(lock, instance_id, port, secret.clone(), copy)?;
    let r = router(app.clone());
    let task = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, r).await {
            eprintln!("crewline: the offline copy view stopped: {e}");
        }
    });
    Ok(ViewHandle { port, secret, app, task })
}

fn info(app: &App) -> Option<ViewInfo> {
    app.slices.sync_s1.view.read().unwrap_or_else(|e| e.into_inner()).clone()
}

fn settings_of(app: &App) -> Option<(Paths, CopySettings)> {
    let v = info(app)?;
    let paths = Paths::new(&app.dir, &v.instance_id).ok()?;
    let s = CopySettings::load(&paths).ok().flatten().unwrap_or_default();
    Some((paths, s))
}

/// Is the courtesy lock on for the copy `c`? `workspace.offline_max_days`
/// (as the copy holds it) days without contact. The copy view and
/// `crewline mcp --team` both ask this, so the lock covers every reader of
/// the copy, not only the window.
pub fn courtesy_locked(c: &Connection, s: &CopySettings) -> bool {
    let days: Option<i64> =
        c.query_row("SELECT offline_max_days FROM workspace LIMIT 1", [], |r| r.get(0)).ok().flatten();
    let (Some(days), Some(last)) = (days, s.last_contact_at.as_deref()) else { return false };
    let Ok(last) = chrono::DateTime::parse_from_rfc3339(last) else { return false };
    chrono::Utc::now().signed_duration_since(last) > chrono::Duration::days(days)
}

/// What a locked copy answers.
pub fn locked_sentence(team: &str) -> String {
    format!("This offline copy is locked until you connect to {team}.")
}

/// Is the courtesy lock on for the copy this view serves?
fn locked(app: &App, s: &CopySettings) -> bool {
    let Some(svc) = app.service() else { return false };
    svc.store().read(|c| Ok(courtesy_locked(c, s))).unwrap_or(false)
}

fn as_of(app: &App) -> Option<String> {
    let svc = app.service()?;
    svc.store().read(replica::read_meta).ok().map(|m| m.synced_at)
}

fn team_name(s: &CopySettings) -> String {
    if s.team_name.is_empty() { "this team".into() } else { s.team_name.clone() }
}

fn refuse(status: StatusCode, code: &str, msg: String) -> Response {
    (status, Json(json!({ "error": msg, "code": code }))).into_response()
}

/// Refuses every write before routing, applies the courtesy lock, and
/// stamps every answer with the copy's as-of time.
pub async fn copy_guard(State(app): State<Arc<App>>, req: Request<Body>, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let (paths_settings, stamp) = {
        let app2 = app.clone();
        tokio::task::spawn_blocking(move || (settings_of(&app2), as_of(&app2))).await.unwrap_or((None, None))
    };
    let settings = paths_settings.map(|(_, s)| s).unwrap_or_default();
    let team = team_name(&settings);
    let allow_edit =
        app.slices.sync_s2.copy().is_some_and(|c| c.level() == "read_edit") || path.starts_with("/api/sync/view/");
    let mut res = if !matches!(*req.method(), Method::GET | Method::HEAD) && !allow_edit {
        refuse(StatusCode::CONFLICT, "read_only_copy", format!("This is a read-only offline copy of {team}."))
    } else if path.starts_with("/api/") && path != STATUS_PATH && {
        let app2 = app.clone();
        let s2 = settings.clone();
        tokio::task::spawn_blocking(move || locked(&app2, &s2)).await.unwrap_or(false)
    } {
        refuse(StatusCode::LOCKED, "copy_locked", locked_sentence(&team))
    } else {
        next.run(req).await
    };
    if let Some(t) = stamp
        && let Ok(v) = HeaderValue::from_str(&t)
    {
        res.headers_mut().insert(AS_OF_HEADER, v);
    }
    res
}

/// `GET /api/sync/view/status`.
pub async fn status(State(app): State<Arc<App>>) -> Response {
    let app2 = app.clone();
    let out = tokio::task::spawn_blocking(move || status_json(&app2)).await;
    match out {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => api_error(e),
        Err(e) => api_error(Error::Refused(format!("worker failed: {e}"))),
    }
}

fn api_error(e: Error) -> Response {
    refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.to_string())
}

/// What the status route answers.
pub fn status_json(app: &App) -> Result<Value> {
    let (paths, s) = settings_of(app).ok_or(Error::NotFound("offline copy"))?;
    let meta = replica::peek_meta(&paths.replica());
    let serving = app.service().is_some();
    let (pending, held, failed) = app
        .slices
        .sync_s2
        .copy()
        .and_then(|c| crate::features::sync_s2::client::review::changes_to_review(&c).ok())
        .map(|r| (r.pending, r.needs_decision.len(), r.couldnt_apply.len()))
        .unwrap_or((0, 0, 0));
    Ok(json!({
        "team": team_name(&s),
        "team_id": s.team_id,
        "instance_id": s.instance_id,
        "level": meta.as_ref().map(|m| m.level),
        "reachable": s.reachable.unwrap_or(false),
        "as_of": meta.as_ref().map(|m| m.synced_at.clone()),
        "state": s.state,
        "serving": serving,
        "message": s.message,
        "pending": pending, "held": held, "failed": failed,
        "locked": serving && locked(app, &s),
        "kept_on": s.kept_on,
    }))
}

/// The replica path a view serves, for the engine's swaps.
pub fn replica_path(app: &App) -> Option<PathBuf> {
    let v = info(app)?;
    Paths::new(&app.dir, &v.instance_id).ok().map(|p| p.replica())
}
