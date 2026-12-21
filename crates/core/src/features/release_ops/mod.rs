//! Release and operations (plan, sections 8, 9.5, 9.6, 9.7 and 13's M4 and
//! M5): the "due tomorrow" and "overdue" reminders and the daily email digest
//! as scheduler jobs, the desktop scheduler (a daily backup at launch and
//! reminders with catch-up), `teambrew migrate --check`, the rest of
//! `teambrew doctor`, and the signed update check.
//!
//! The scheduler loop of a team server, SMTP and the in-app notification
//! list belong to other slices (server and team). This module talks to them
//! only through the traits in [`jobs`]: [`jobs::Mailer`], [`jobs::Notifier`]
//! and [`jobs::DigestSource`]. Paths under `/api/ops/...`.
//!
//! Nothing here writes a content table. Its own tables (`reminder_sent`,
//! `ops_setting`) are not content: they are never logged, like the team
//! slice's notifications. Each person's switches are the team slice's
//! `notification_setting`.
//!
//! [`wiring`] connects the jobs to the rest of the app: the team slice's
//! notifications and the server slice's SMTP, the server's scheduler loop
//! (`features::server::serve::run`) and the desktop's (`api::desktop::run`).

pub mod data;
pub mod desktop;
pub mod doctor;
mod handlers;
pub mod jobs;
pub mod migrate_check;
pub mod release_key;
pub mod reminders;
pub mod update;
pub mod when;
pub mod wiring;

use std::sync::Arc;

use axum::Router;
use axum::http::Method;
use axum::routing::get;

use crate::api::App;

/// This module's routes, with full paths.
pub fn routes() -> Router<Arc<App>> {
    Router::new()
        // PUT or POST: the UI's client has no PUT.
        .route(
            "/api/ops/update-check",
            get(handlers::update_status).put(handlers::set_update_check).post(handlers::set_update_check),
        )
        .route("/api/ops/reminders", get(handlers::my_prefs).put(handlers::set_my_prefs).post(handlers::set_my_prefs))
}

/// Paths served on the desktop listener without the launch secret: none.
pub fn is_open(_method: &Method, _path: &str) -> bool {
    false
}

/// Tables this module adds that are not content tables (never logged).
pub const NOT_CONTENT: &[&str] = &["reminder_sent", "ops_setting"];
