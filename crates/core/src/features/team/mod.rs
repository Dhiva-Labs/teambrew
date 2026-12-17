//! The team slice: people, assignee and watchers, comments, notifications, My Work, Board, filters, live updates, audit and revert. Paths under /api/team/..., /api/people/..., /api/events/... and /api/notifications/....
//! Owned by the team slice alone (docs/dev/SLICES.md).

use std::sync::Arc;

use axum::Router;
use axum::http::Method;

use crate::api::App;

/// This slice's routes, with full paths.
pub fn routes() -> Router<Arc<App>> {
    Router::new()
}

/// Paths this slice serves on the desktop listener without the launch secret.
pub fn is_open(_method: &Method, _path: &str) -> bool {
    false
}

/// Tables this slice adds that are not content tables (never logged).
pub const NOT_CONTENT: &[&str] = &[];

/// This slice's state on `App` (`app.slices.team`), made with Default.
#[derive(Default)]
pub struct State {}

/// What a revert did, or why it waits.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct RevertOutcome {
    /// True when the inverse was written.
    pub reverted: bool,
    /// Fields changed since the event, as `{entity_type, entity_id, field,
    /// expected, current}`. With confirm false and any of these, nothing is
    /// written.
    pub conflicts: Vec<serde_json::Value>,
}

/// Reverts one event, or its whole batch, as a new command (contract,
/// docs/dev/SLICES.md; the route is POST /api/events/{event_id}/revert with
/// {"batch": bool, "confirm": bool}). A stub until the team slice builds it.
pub fn revert(
    _w: &mut crate::service::W<'_>,
    _event_id: &str,
    _batch: bool,
    _confirm: bool,
) -> crate::Result<RevertOutcome> {
    Err(crate::Error::Refused("Revert is not built yet.".into()))
}
