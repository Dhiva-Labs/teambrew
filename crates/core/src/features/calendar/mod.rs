//! The calendar slice: iCal feeds, Google Calendar push, the Done report, CSV and JSON export and CSV import. Paths under /api/calendar/... and /feed/....
//! Owned by the calendar slice alone (docs/dev/SLICES.md).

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

/// This slice's state on `App` (`app.slices.calendar`), made with Default.
#[derive(Default)]
pub struct State {}
