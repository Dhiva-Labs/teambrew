//! The six slices built on top of M0 (docs/dev/SLICES.md). Each slice owns
//! its own folder here and fills only its own `routes()`, `is_open()` and
//! `NOT_CONTENT`; this file only joins them.

pub mod ai;
pub mod calendar;
// The M7 merge-import engine (joining a server that already has data). Its
// folder name has a hyphen, so it is named here; its routes() is not merged
// into routes() below until the integration wave.
#[path = "merge-import/mod.rs"]
pub mod merge_import;
pub mod moves;
pub mod oauth;
// Release and operations (M4, M5): reminders, the digest, the update check,
// the desktop scheduler and `migrate --check`. Not one of the six slices.
pub mod release_ops;
pub mod schedule;
pub mod server;
pub mod team;

use std::sync::Arc;

use axum::Router;
use axum::http::Method;

use crate::api::App;
use crate::service::fields;

/// Each slice's state on `App` (`app.slices.<slice>`). A slice fills only
/// its own `State`, which must implement Default.
#[derive(Default)]
pub struct SliceState {
    pub server: server::State,
    pub moves: moves::State,
    pub team: team::State,
    pub schedule: schedule::State,
    pub calendar: calendar::State,
    pub ai: ai::State,
    pub merge_import: merge_import::State,
    pub oauth: oauth::State,
}

/// Every slice's routes. Each slice uses full paths, so two slices must
/// never register the same method and path (axum panics at start if they do).
pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .merge(server::routes())
        .merge(moves::routes())
        .merge(team::routes())
        .merge(schedule::routes())
        .merge(calendar::routes())
        .merge(ai::routes())
        .merge(merge_import::routes())
        .merge(release_ops::routes())
}

/// Paths some slice serves on the desktop listener without the launch secret.
pub fn is_open(method: &Method, path: &str) -> bool {
    server::is_open(method, path)
        || moves::is_open(method, path)
        || team::is_open(method, path)
        || schedule::is_open(method, path)
        || calendar::is_open(method, path)
        || ai::is_open(method, path)
        || merge_import::is_open(method, path)
        || release_ops::is_open(method, path)
}

/// Every table that is not a content table: the core's and each slice's.
/// The completeness test (tests/log_rules.rs) skips exactly these.
pub fn not_content_tables() -> Vec<&'static str> {
    [fields::NOT_CONTENT, server::NOT_CONTENT, moves::NOT_CONTENT, team::NOT_CONTENT, schedule::NOT_CONTENT]
        .into_iter()
        .chain([
            calendar::NOT_CONTENT,
            ai::NOT_CONTENT,
            merge_import::NOT_CONTENT,
            oauth::NOT_CONTENT,
            release_ops::NOT_CONTENT,
        ])
        .flatten()
        .copied()
        .collect()
}
