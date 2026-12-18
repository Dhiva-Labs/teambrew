//! The schedule slice: timeline, dependencies and pushes, baselines, calendar view, portfolio, workload and holidays. Paths under /api/schedule/....
//! Owned by the schedule slice alone (docs/dev/SLICES.md).
//!
//! - `engine`: the scheduling rules as pure functions (working days, pushes,
//!   shifts, conflicts, cycles).
//! - `service`: every write, through `W` and the activity log.
//! - `query`: the reads behind each view.

pub mod engine;
mod handlers;
pub mod query;
pub mod service;

use std::sync::Arc;

use axum::Router;
use axum::http::Method;
use axum::routing::{get, patch, post};

use crate::api::App;

/// This slice's routes, with full paths.
pub fn routes() -> Router<Arc<App>> {
    use handlers as h;
    Router::new()
        .route("/api/schedule/projects/{id}/timeline", get(h::timeline))
        .route("/api/schedule/projects/{id}/shift/preview", post(h::shift_preview))
        .route("/api/schedule/projects/{id}/shift", post(h::shift))
        .route("/api/schedule/projects/{id}/baselines", get(h::list_baselines).post(h::take_baseline))
        .route("/api/schedule/projects/{id}/slippage", get(h::slippage))
        .route("/api/schedule/baselines/{id}", patch(h::rename_baseline).delete(h::remove_baseline))
        .route("/api/schedule/tasks/{id}/dates", post(h::set_dates))
        .route("/api/schedule/tasks/{id}/dates/preview", post(h::preview_dates))
        .route("/api/schedule/tasks/{id}/push", post(h::push_after))
        .route("/api/schedule/tasks/{id}/dependencies", get(h::task_links))
        .route("/api/schedule/dependencies", post(h::add_dependency))
        .route("/api/schedule/dependencies/{id}", patch(h::update_dependency).delete(h::remove_dependency))
        .route("/api/schedule/calendar", get(h::calendar))
        .route("/api/schedule/portfolio", get(h::portfolio))
        .route("/api/schedule/workload", get(h::workload))
        .route("/api/schedule/work-week", get(h::work_week))
        .route("/api/schedule/working-days", post(h::set_working_days))
        .route("/api/schedule/holidays", post(h::add_holiday))
        .route("/api/schedule/holidays/{id}", patch(h::update_holiday).delete(h::remove_holiday))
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
/// tasks it moved. Successors are pushed by working days (weekends and
/// workspace holidays skipped), never pulled earlier, and finished tasks
/// keep their dates. Each task is written once, however many paths reach it.
pub fn push_from(w: &mut crate::service::W<'_>, task_id: &str) -> crate::Result<Vec<String>> {
    service::push_from(w, task_id)
}
