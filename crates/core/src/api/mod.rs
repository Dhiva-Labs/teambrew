//! The HTTP API and the embedded UI, as the desktop window uses them.

pub mod actor;
pub mod desktop;
pub mod guard;
pub(crate) mod handlers;
mod ui;
pub mod window;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use axum::Router;
use axum::middleware;
use axum::routing::{get, post};
use serde::Serialize;
use tokio::sync::broadcast;

use crate::config::Storage;
use crate::ops::{DataLock, Snapshot};
use crate::service::Service;

pub use actor::{AppKind, CurrentActor};

/// Why the app is not serving the workspace, and what it offers instead.
#[derive(Clone, Serialize)]
pub struct Recovery {
    pub reason: &'static str,
    pub file_schema: i64,
    pub program_schema: i64,
    pub offers: Vec<Snapshot>,
}

pub enum Mode {
    Normal(Arc<Service>),
    /// The file is from a newer Teambrew: serve only the restore offer
    /// (plan, 9.5: "It never just fails to start").
    Recovery(Recovery),
}

pub struct App {
    pub mode: RwLock<Mode>,
    /// Desktop or server: decides who acts on a request (see `actor`).
    pub kind: AppKind,
    /// Each slice's own state (its `State` in features/<slice>), so no
    /// slice adds fields here.
    pub slices: crate::features::SliceState,
    pub port: u16,
    pub secret: String,
    pub dir: PathBuf,
    pub lock: Arc<DataLock>,
    pub storage: Storage,
    /// The newest seq committed by this process, for the live probe.
    pub live: broadcast::Sender<i64>,
    pub log_requests: bool,
    served: AtomicU64,
    refused: AtomicU64,
}

impl App {
    pub fn new(mode: Mode, port: u16, secret: String, lock: Arc<DataLock>, storage: Storage) -> App {
        let (live, _) = broadcast::channel(64);
        App {
            mode: RwLock::new(mode),
            kind: AppKind::Desktop,
            slices: Default::default(),
            port,
            secret,
            dir: lock.dir().to_path_buf(),
            lock,
            storage,
            live,
            log_requests: std::env::var_os("TEAMBREW_LOG_REQUESTS").is_some(),
            served: AtomicU64::new(0),
            refused: AtomicU64::new(0),
        }
    }

    /// The same app, serving as `kind` (App::new makes a desktop app).
    pub fn with_kind(mut self, kind: AppKind) -> App {
        self.kind = kind;
        self
    }

    pub fn service(&self) -> Option<Arc<Service>> {
        match &*self.mode.read().unwrap_or_else(|e| e.into_inner()) {
            Mode::Normal(s) => Some(s.clone()),
            Mode::Recovery(_) => None,
        }
    }

    fn note_refused(&self, why: &str, method: &axum::http::Method, path: &str) {
        self.refused.fetch_add(1, Ordering::Relaxed);
        eprintln!("teambrew: refused ({why}) {method} {path}");
    }

    fn note_served(&self, method: &axum::http::Method, path: &str, with_secret: bool) {
        self.served.fetch_add(1, Ordering::Relaxed);
        if self.log_requests {
            eprintln!("teambrew: served {method} {path} secret={with_secret}");
        }
    }
}

/// Every route, unguarded: the core API, each slice's routes and the
/// embedded UI. [`router`] adds the desktop guard; a team server adds its own.
pub fn routes() -> Router<Arc<App>> {
    use handlers as h;
    Router::new()
        .route("/api/instance", get(h::instance))
        .route("/api/state", get(h::state))
        .route("/api/setup", post(h::setup))
        .route("/api/workspace", axum::routing::patch(h::update_workspace))
        .route("/api/me/timezone", axum::routing::put(h::set_my_timezone))
        .route("/api/projects", get(h::list_projects).post(h::create_project))
        .route("/api/projects/{id}", get(h::get_project).patch(h::update_project).delete(h::delete_project))
        .route("/api/projects/{id}/restore", post(h::restore_project))
        .route("/api/projects/{id}/tasks", get(h::list_tasks).post(h::create_task))
        .route("/api/projects/{id}/labels", get(h::list_labels).post(h::create_label))
        .route("/api/projects/{id}/activity", get(h::project_activity))
        .route("/api/labels/{id}", axum::routing::patch(h::update_label).delete(h::delete_label))
        .route("/api/tasks/{id}", get(h::get_task).patch(h::update_task).delete(h::delete_task))
        .route("/api/tasks/{id}/restore", post(h::restore_task))
        .route("/api/tasks/{id}/move", post(h::move_task))
        .route("/api/tasks/{id}/history", get(h::task_history))
        .route("/api/recovery/restore", post(h::recovery_restore))
        .route("/healthz", get(h::healthz))
        // Each slice registers its own full paths (docs/dev/SLICES.md).
        .merge(crate::features::routes())
        .fallback(ui::serve)
}

/// The desktop listener: every route behind the desktop guard.
pub fn router(app: Arc<App>) -> Router {
    routes()
        .layer(middleware::from_fn_with_state(app.clone(), guard::check))
        .with_state(app)
        .method_not_allowed_fallback(|| async { (axum::http::StatusCode::METHOD_NOT_ALLOWED, "Method not allowed") })
        .layer(axum::extract::DefaultBodyLimit::max(1 << 20))
}
