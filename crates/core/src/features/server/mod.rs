//! The server slice: team server mode, accounts, roles and Docker. Paths under /api/auth/..., /api/admin/... and /api/server/....
//! Owned by the server slice alone (docs/dev/SLICES.md).

pub mod auth;
pub mod markdown;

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

/// This slice's state on `App` (`app.slices.server`), made with Default.
#[derive(Default)]
pub struct State {}
