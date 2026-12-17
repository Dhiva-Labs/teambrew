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

/// Paths a server's guard must answer without a session (hook for the
/// server slice's guard): the iCal feed, which carries its own secret and
/// never challenges or redirects (section 8), and Google's callback, which
/// carries a single-use state bound to the person who started (section 10).
pub fn is_open_on_server(method: &Method, path: &str) -> bool {
    *method == Method::GET
        && ((path.starts_with("/feed/") && path.ends_with(".ics") && path[6..].len() > 4 && !path[6..].contains('/'))
            || path == "/api/calendar/google/callback")
}

/// Tables this slice adds that are not content tables (never logged).
pub const NOT_CONTENT: &[&str] =
    &["feed_token", "google_client", "google_link", "google_event", "google_calendar_kept"];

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

// ---- Hooks for the other slices ----
//
// Section 8: disabling a person, "Revoke every API token and calendar
// link" (9.6), the lost-or-stolen revoke (2.7) and every move off this
// machine end calendar links. Feed links end inside the caller's command, so
// they share its batch; Google links end after it, because Disconnect talks
// to Google. The Google calls block: from async code, run them in
// `spawn_blocking`.

/// Offboarding, inside the command that disables or removes a person (team,
/// server): ends their subscribe links in the same batch.
pub fn revoke_person_feeds(w: &mut crate::service::W<'_>, user_id: &str) -> crate::Result<usize> {
    service::feed_revoke_every(w, Some(user_id))
}

/// Offboarding, after that command: removes the person's events from Google
/// and forgets their link, as Disconnect does. The pusher also does this on
/// its own at its next run for anyone disabled or removed.
pub fn disconnect_person(app: &App, user_id: &str) -> crate::Result<bool> {
    let Some(svc) = app.service() else { return Ok(false) };
    let st = &app.slices.calendar.google;
    Ok(google::push::disconnect_person(&svc, st, app.kind, user_id, "person_disabled")?.is_some())
}

/// "Revoke every API token and calendar link" and the lost-or-stolen
/// revoke, inside their command: ends every subscribe link.
pub fn revoke_all_feeds(w: &mut crate::service::W<'_>) -> crate::Result<usize> {
    service::feed_revoke_every(w, None)
}

/// After that command, and before any move off this machine ("Move to a
/// server", "Move and keep a synced copy", "Move this team to a server")
/// while this copy still holds the tokens: disconnects every Google link.
/// `why` is logged on each google_link event ("revoked", "moved").
pub fn disconnect_all(app: &App, why: &str) -> crate::Result<usize> {
    let Some(svc) = app.service() else { return Ok(0) };
    let st = &app.slices.calendar.google;
    Ok(google::push::disconnect_all(&svc, st, app.kind, why)?.len())
}

/// After a restore of the same instance: links are kept, and each runs a
/// full check at its next push, taking its calendar over through the fence.
pub fn after_restore(app: &App) -> crate::Result<()> {
    let Some(svc) = app.service() else { return Ok(()) };
    google::push::request_check_all(&svc)?;
    app.slices.calendar.google.kick.notify_one();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_paths_on_a_server() {
        assert!(is_open_on_server(&Method::GET, "/feed/abc.ics"));
        assert!(is_open_on_server(&Method::GET, "/api/calendar/google/callback"));
        assert!(!is_open_on_server(&Method::POST, "/feed/abc.ics"));
        assert!(!is_open_on_server(&Method::GET, "/feed/.ics"));
        assert!(!is_open_on_server(&Method::GET, "/feed/a/b.ics"));
        assert!(!is_open_on_server(&Method::GET, "/api/calendar/feeds"));
        assert!(!is_open(&Method::GET, "/feed/abc.ics"), "the desktop listener keeps feeds closed");
    }
}
