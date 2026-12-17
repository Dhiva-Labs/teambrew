//! The moves slice: local only or on a server, where the workspace lives, move, export and import, and joining a team. Paths under /api/moves/....
//! Owned by the moves slice alone (docs/dev/SLICES.md).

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

/// This slice's state on `App` (`app.slices.moves`), made with Default.
#[derive(Default)]
pub struct State {}

/// What an import brought in.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ImportReport {
    pub people: usize,
    pub projects: usize,
    pub tasks: usize,
    pub events: usize,
}

/// Imports a desktop workspace (an export bundle or a desktop database file)
/// into the empty workspace in the locked data folder (contract,
/// docs/dev/SLICES.md). The team server's setup Step 1 calls this. A stub
/// until the moves slice builds it: refuses.
pub fn import_desktop(_lock: &crate::ops::DataLock, _bundle: &std::path::Path) -> crate::Result<ImportReport> {
    Err(crate::Error::Refused("Importing a workspace is not built yet.".into()))
}
