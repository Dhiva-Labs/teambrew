//! The calendar slice: iCal feeds, Google Calendar push, the Done report, CSV and JSON export and CSV import. Paths under /api/calendar/... and /feed/....
//! Owned by the calendar slice alone (docs/dev/SLICES.md).
//!
//! - `events`: section 8's one rule that turns tasks into calendar events,
//!   used by the feed, "Export .ics" and the Google pusher alike.
//! - `service`: every write this slice makes (feed links, the Google
//!   policy, CSV import, Google link state), through `Service::command`.
//! - `report`, `export`: the Done report, CSV and JSON exports, CSV parsing.
//! - `google`: the client setup, the connect flow and the pusher (D23).

pub mod delivered;
pub mod events;
pub mod export;
pub mod google;
mod handlers;
pub mod report;
pub mod service;
mod svg;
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
        .route("/api/calendar/report/delivered", get(h::delivered))
        .route("/api/calendar/report/delivered.csv", get(h::delivered_csv))
        .route("/api/calendar/report/delivered.html", get(h::delivered_html))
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
        .route("/api/calendar/google/two-way", post(h::google_two_way))
        .route("/api/calendar/google/recreate", post(h::google_recreate))
        .route("/api/calendar/google/disconnect", post(h::google_disconnect))
        .route("/api/calendar/drive", get(h::drive_status))
        .route("/api/calendar/drive/connect", post(h::drive_connect))
        .route("/api/calendar/drive/disconnect", post(h::drive_disconnect))
        .route("/api/calendar/drive/weekly", post(h::drive_weekly))
        .route("/api/calendar/drive/save", post(h::drive_save))
        .route("/api/calendar/drive/files", get(h::drive_files))
        .route("/api/calendar/drive/files/refresh", post(h::drive_refresh))
        .route("/api/calendar/drive/backup", post(h::drive_backup_settings))
        .route("/api/calendar/drive/backup/now", post(h::drive_backup_now))
        .route("/api/calendar/drive/backups", get(h::drive_backups))
        .route("/api/calendar/drive/backups/restore", post(h::drive_restore))
        .route("/api/calendar/drive/backup-key", post(h::drive_backup_key))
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
/// Listed in safe delete order with foreign keys on (`google_event` points
/// at `google_link`).
pub const NOT_CONTENT: &[&str] = &[
    "feed_token",
    "google_client",
    "google_event",
    "google_link",
    "google_calendar_kept",
    "drive_file",
    "drive_backup",
    "google_drive",
];

/// This slice's state on `App` (`app.slices.calendar`), made with Default.
#[derive(Default)]
pub struct State {
    pub google: google::GoogleState,
}

/// Starts the Google pusher for this app: it pushes while the app runs and
/// catches up at launch. Safe to call more than once.
pub fn start(app: &Arc<App>) {
    google::worker::start(app);
    google::drive::start(app);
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

/// Revokes any project feed links a guest can no longer see (after role change
/// to guest or project membership removal).
pub fn revoke_inaccessible_feeds(w: &mut crate::service::W<'_>, user_id: &str) -> crate::Result<usize> {
    service::feed_revoke_inaccessible(w, user_id)
}

/// Offboarding, after that command: removes the person's events from Google
/// and forgets their link, as Disconnect does. The pusher also does this on
/// its own at its next run for anyone disabled or removed. `actor` is who
/// disabled them, for the google_link event. None when they had no link;
/// `pending` when Google could not be reached (the link has stopped, and
/// the pusher finishes it once Google answers).
pub fn disconnect_person(
    app: &App,
    actor: &crate::service::Actor,
    user_id: &str,
) -> crate::Result<Option<google::push::Disconnected>> {
    let Some(svc) = app.service() else { return Ok(None) };
    let st = &app.slices.calendar.google;
    google::push::disconnect_person(&svc, st, app.kind, actor, user_id, "person_disabled")
}

/// "Revoke every API token and calendar link" and the lost-or-stolen
/// revoke, inside their command: ends every subscribe link.
pub fn revoke_all_feeds(w: &mut crate::service::W<'_>) -> crate::Result<usize> {
    service::feed_revoke_every(w, None)
}

/// What `disconnect_all` did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Ended {
    /// Links whose events left Google, whose token was revoked (or was
    /// already dead) and which were forgotten.
    pub disconnected: usize,
    /// Links that stopped but wait for Google, which could not be reached:
    /// they keep their token until the pusher removes their events, revokes
    /// it and forgets them, at its next run once Google answers. The screen
    /// that called should say so.
    pub waiting_for_google: usize,
}

/// After that command, and before any move off this machine ("Move to a
/// server", "Move and keep a synced copy", "Move this team to a server")
/// while this copy still holds the tokens: disconnects every Google link.
/// `why` is logged on each google_link event ("revoked", "moved"), with
/// `actor` (the admin who chose it).
pub fn disconnect_all(app: &App, actor: &crate::service::Actor, why: &str) -> crate::Result<Ended> {
    let Some(svc) = app.service() else { return Ok(Ended::default()) };
    let st = &app.slices.calendar.google;
    let all = google::push::disconnect_all(&svc, st, app.kind, actor, why)?;
    let waiting = all.iter().filter(|d| d.pending).count();
    Ok(Ended { disconnected: all.len() - waiting, waiting_for_google: waiting })
}

/// After a restore of the same instance, and whenever this copy's epoch
/// changes: links are kept, each runs a full check at its next push and
/// takes its calendar over through the fence, and links another copy's
/// fence paused read that fence again (resuming if this copy now owns it).
pub fn after_restore(app: &App) -> crate::Result<()> {
    let Some(svc) = app.service() else { return Ok(()) };
    google::push::request_check_all(&svc)?;
    let st = &app.slices.calendar.google;
    st.fences_due.store(true, std::sync::atomic::Ordering::SeqCst);
    st.kick.notify_one();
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
