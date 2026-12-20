//! The team slice: people, assignee and watchers, comments, notifications, My Work, Board, filters, live updates, audit and revert. Paths under /api/team/..., /api/people/..., /api/events/... and /api/notifications/....
//! Owned by the team slice alone (docs/dev/SLICES.md).

mod handlers;
mod lead_handlers;
pub mod lead_query;
pub mod live;
pub mod query;
pub mod service;

use std::sync::Arc;

use axum::Router;
use axum::http::Method;
use axum::routing::{get, patch, post, put};

use crate::api::App;

/// This slice's routes, with full paths.
pub fn routes() -> Router<Arc<App>> {
    use handlers as h;
    use lead_handlers as l;
    Router::new()
        .route("/api/people", get(h::list_people).post(h::create_person))
        .route("/api/people/{id}", patch(h::update_person).delete(h::delete_person))
        .route("/api/people/{id}/restore", post(h::restore_person))
        .route("/api/team/my-work", get(h::my_work))
        .route("/api/team/board/{id}/place", post(h::place_task))
        .route("/api/tasks/{id}/watchers", post(h::set_watching))
        .route("/api/tasks/{id}/comments", get(h::list_comments).post(h::add_comment))
        .route("/api/team/comments/{id}", patch(h::edit_comment).delete(h::delete_comment))
        .route("/api/notifications", get(h::list_notifications))
        .route("/api/notifications/count", get(h::notification_count))
        .route("/api/notifications/read", post(h::mark_read))
        .route("/api/notifications/settings", get(h::get_settings).post(h::put_settings))
        .route("/api/events", get(h::audit))
        .route("/api/events/export", get(h::export))
        .route("/api/events/batches", get(h::batches))
        .route("/api/events/days", get(h::days))
        .route("/api/events/live", get(live::stream))
        .route("/api/events/{event_id}/revert", post(h::revert_event))
        // Team roles and the lead's view (docs/dev/PLAN-reports-roles.md).
        .route("/api/team/projects/{id}/members", get(l::list_members))
        .route("/api/team/projects/{id}/members/{user_id}", put(l::set_member))
        .route("/api/team/permissions", get(l::get_permissions).patch(l::set_permissions))
        .route("/api/team/requests", get(l::list_requests).post(l::ask))
        .route("/api/team/requests/{id}/decide", post(l::decide))
        .route("/api/team/requests/{id}/withdraw", post(l::withdraw))
        .route("/api/team/tasks/{id}/requests", get(l::task_requests))
        .route("/api/team/tasks/{id}/nudge", post(l::nudge))
        .route("/api/team/my-team", get(l::my_team))
        .route("/api/team/follow-ups", get(l::follow_ups))
        .route("/api/team/calendar", get(l::calendar))
}

/// Paths this slice serves on the desktop listener without the launch secret.
pub fn is_open(_method: &Method, _path: &str) -> bool {
    false
}

/// Tables this slice adds that are not content tables (never logged).
pub const NOT_CONTENT: &[&str] =
    &["notification", "notification_setting", "team_cursor", "revert_link", "access_request", "follow_up"];

/// This slice's state on `App` (`app.slices.team`), made with Default.
#[derive(Default)]
pub struct State {
    /// The live-update pump and its subscribers.
    pub live: live::Hub,
}

/// What a revert did, or why it waits.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct RevertOutcome {
    /// True when the inverse was written.
    pub reverted: bool,
    /// Fields changed since the event, as `{entity_type, entity_id, field,
    /// expected, current}`. With confirm false and any of these, nothing is
    /// written.
    pub conflicts: Vec<serde_json::Value>,
    /// The new batch the revert wrote, when it wrote one.
    #[serde(default)]
    pub batch_id: Option<String>,
    /// Why nothing was written, or what was left alone, in plain words.
    #[serde(default)]
    pub message: Option<String>,
}

/// Reverts one event, or its whole batch, as a new command (contract,
/// docs/dev/SLICES.md; the route is POST /api/events/{event_id}/revert with
/// {"batch": bool, "confirm": bool}). `event_id` is the event's id, or its
/// seq as digits.
pub fn revert(
    w: &mut crate::service::W<'_>,
    event_id: &str,
    batch: bool,
    confirm: bool,
) -> crate::Result<RevertOutcome> {
    service::revert::revert(w, event_id, batch, confirm)
}
