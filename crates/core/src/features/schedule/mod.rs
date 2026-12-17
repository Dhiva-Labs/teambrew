//! The schedule slice: timeline, dependencies and pushes, baselines, calendar view, portfolio, workload and holidays. Paths under /api/schedule/....
//! Owned by the schedule slice alone (docs/dev/SLICES.md).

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

/// This slice's state on `App` (`app.slices.schedule`), made with Default.
#[derive(Default)]
pub struct State {}

/// The push engine (contract, docs/dev/SLICES.md). Call it inside the same
/// command, after a task's planned dates changed: it moves the task's
/// successors along their dependencies when the project has auto_schedule
/// on, logging each move in the command's batch, and returns the ids of the
/// tasks it moved. A stub until the schedule slice builds it: moves nothing.
pub fn push_from(_w: &mut crate::service::W<'_>, _task_id: &str) -> crate::Result<Vec<String>> {
    Ok(Vec::new())
}
