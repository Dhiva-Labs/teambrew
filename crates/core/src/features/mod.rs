//! The six slices built on top of M0 (docs/dev/SLICES.md). Each slice owns
//! its own folder here and fills only its own `routes()`, `is_open()` and
//! `NOT_CONTENT`; this file only joins them.

pub mod ai;
pub mod calendar;
/// The local-network sharing engine (L1). Its routes join the LAN listener
/// in wave 2, not `routes()` below.
pub mod lan;
pub mod moves;
pub mod schedule;
pub mod server;
pub mod team;
// Offline copies (S1), kept in features/sync-s1/ (docs/dev/SYNC.md).
#[path = "sync-s1/mod.rs"]
pub mod sync_s1;
// Offline edits (S2; docs/dev/SYNC.md).
pub mod sync_s2;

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
    pub lan: lan::State,
    pub sync_s1: sync_s1::State,
    pub sync_s2: sync_s2::State,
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
        .merge(lan::api_routes())
        .merge(sync_s1::routes())
        .merge(sync_s2::routes())
}

/// Paths some slice serves on the desktop listener without the launch secret.
pub fn is_open(method: &Method, path: &str) -> bool {
    server::is_open(method, path)
        || moves::is_open(method, path)
        || team::is_open(method, path)
        || schedule::is_open(method, path)
        || calendar::is_open(method, path)
        || ai::is_open(method, path)
        || lan::is_open(method, path)
}

/// Every table that is not a content table: the core's and each slice's.
/// The completeness test (tests/log_rules.rs) skips exactly these.
pub fn not_content_tables() -> Vec<&'static str> {
    [fields::NOT_CONTENT, server::NOT_CONTENT, moves::NOT_CONTENT, team::NOT_CONTENT, schedule::NOT_CONTENT]
        .into_iter()
        .chain([calendar::NOT_CONTENT, ai::NOT_CONTENT, lan::NOT_CONTENT, sync_s1::NOT_CONTENT, sync_s2::NOT_CONTENT])
        .flatten()
        .copied()
        .collect()
}
