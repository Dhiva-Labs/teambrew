//! The calendar slice: iCal feeds, Google Calendar push, the Done report, CSV and JSON export and CSV import. Paths under /api/calendar/... and /feed/....
//! Owned by the calendar slice alone (docs/dev/SLICES.md).
//!
//! - `events`: section 8's one rule that turns tasks into calendar events,
//!   used by the feed, "Export .ics" and the Google pusher alike.
//! - `service`: every write this slice makes (feed links, the Google
//!   policy, CSV import, Google link state), through `Service::command`.
//! - `report`, `export`: the Done report, CSV and JSON exports, CSV parsing.
//! - `google`: the client setup, the connect flow and the pusher (D23).

pub mod events;
pub mod export;
pub mod google;
mod handlers;
pub mod report;
pub mod service;
pub mod util;

use std::sync::Arc;

use axum::Router;
use axum::http::Method;
use axum::routing::{delete, get, post};

use crate::api::App;

/// This slice's routes, with full paths.
pub fn routes() -> Router<Arc<App>> {
    use handlers as h;
    Router::new()
        .route("/feed/{file}", get(h::feed))
        .route("/api/calendar/feeds", get(h::list_feeds).post(h::create_feed))
        .route("/api/calendar/feeds/{id}", delete(h::revoke_feed))
        .route("/api/calendar/export.ics", get(h::export_ics))
        .route("/api/calendar/people", get(h::people))
        .route("/api/calendar/report", get(h::done_report))
        .route("/api/calendar/report.csv", get(h::done_report_csv))
        .route("/api/calendar/export/tasks.csv", get(h::tasks_csv))
        .route("/api/calendar/export/workspace.json", get(h::workspace_json))
        .route("/api/calendar/import/preview", post(h::import_preview))
        .route("/api/calendar/import", post(h::import))
        .route("/api/calendar/google", get(h::google_status))
        .route("/api/calendar/google/client", post(h::google_set_client).delete(h::google_forget_client))
        .route("/api/calendar/google/policy", post(h::google_set_policy))
        .route("/api/calendar/google/connect", post(h::google_connect))
        .route("/api/calendar/google/connect/{id}", get(h::google_flow).delete(h::google_cancel_flow))
        .route("/api/calendar/google/connect/{id}/confirm", post(h::google_confirm))
        .route("/api/calendar/google/callback", get(h::google_callback))
        .route("/api/calendar/google/selection", post(h::google_selection))
        .route("/api/calendar/google/check", post(h::google_check_now))
        .route("/api/calendar/google/recreate", post(h::google_recreate))
        .route("/api/calendar/google/disconnect", post(h::google_disconnect))
}

/// Paths this slice serves on the desktop listener without the launch secret.
/// None: the desktop listener takes only the launch secret (plan 2.1 and
/// section 10), so feeds work on a server only, and the one-time Google
/// listener is a listener of its own.
pub fn is_open(_method: &Method, _path: &str) -> bool {
    false
}

/// Tables this slice adds that are not content tables (never logged).
pub const NOT_CONTENT: &[&str] = &["feed_token", "google_client", "google_link", "google_event"];

/// This slice's state on `App` (`app.slices.calendar`), made with Default.
#[derive(Default)]
pub struct State {
    pub google: google::GoogleState,
}

/// Starts the Google pusher for this app: it pushes while the app runs and
/// catches up at launch. Safe to call more than once.
pub fn start(app: &Arc<App>) {
    google::worker::start(app);
}
