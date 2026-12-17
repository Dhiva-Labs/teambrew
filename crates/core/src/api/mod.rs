//! The HTTP API and the embedded UI, as the desktop window uses them.

pub mod desktop;
pub mod guard;
mod handlers;
mod ui;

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
    /// The file is from a newer Crewline: serve only the restore offer
    /// (plan, 9.5: "It never just fails to start").
    Recovery(Recovery),
}

pub struct App {
    pub mode: RwLock<Mode>,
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
            port,
            secret,
            dir: lock.dir().to_path_buf(),
            lock,
            storage,
            live,
            log_requests: std::env::var_os("CREWLINE_LOG_REQUESTS").is_some(),
            served: AtomicU64::new(0),
            refused: AtomicU64::new(0),
        }
    }

    pub fn service(&self) -> Option<Arc<Service>> {
        match &*self.mode.read().unwrap_or_else(|e| e.into_inner()) {
            Mode::Normal(s) => Some(s.clone()),
            Mode::Recovery(_) => None,
        }
    }

    fn note_refused(&self, why: &str, method: &axum::http::Method, path: &str) {
        self.refused.fetch_add(1, Ordering::Relaxed);
        eprintln!("crewline: refused ({why}) {method} {path}");
    }

    fn note_served(&self, method: &axum::http::Method, path: &str, with_secret: bool) {
        self.served.fetch_add(1, Ordering::Relaxed);
        if self.log_requests {
            eprintln!("crewline: served {method} {path} secret={with_secret}");
        }
    }
}

pub fn router(app: Arc<App>) -> Router {
    use handlers as h;
    let api = Router::new()
        .route("/api/instance", get(h::instance))
        .route("/api/state", get(h::state))
        .route("/api/setup", post(h::setup))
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
        .route("/api/live", get(h::live))
        .route("/api/recovery/restore", post(h::recovery_restore))
        .route("/healthz", get(h::healthz));
    api.fallback(ui::serve)
        .layer(middleware::from_fn_with_state(app.clone(), guard::check))
        .with_state(app)
        .method_not_allowed_fallback(|| async { (axum::http::StatusCode::METHOD_NOT_ALLOWED, "Method not allowed") })
        .layer(axum::extract::DefaultBodyLimit::max(1 << 20))
}
