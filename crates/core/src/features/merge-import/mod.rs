//! Merge import (plan, milestone M7): joining a workspace that already has
//! data. Chosen projects are exported from a desktop, a desktop host or a
//! server into a project bundle, and imported into another workspace as one
//! undoable batch, with their whole history.
//!
//! The parts:
//! - [`bundle`]: the bundle file, its hostile-file checks and the row and
//!   event checks ([`bundle::open`]).
//! - [`service::export`]: writes a bundle from a workspace
//!   ([`service::export::export_projects`]).
//! - [`service`]: the import itself ([`service::preview`],
//!   [`service::import`]), undoing it ([`service::undo_import`]), the people
//!   step ([`service::confirm_person`], [`service::pending_for`]) and the
//!   single-event revert hook ([`service::revert_imported_event`]).
//! - [`history`]: "imported by X, originally recorded as Y" and
//!   "AI (imported)" for History and Activity.
//!
//! How an import maps onto the workspace:
//! - Rows keep their ids, so references stay valid; a project key that is
//!   taken here is renamed (WEB becomes WEB2), which is safe because every
//!   reference is by id.
//! - People never keep their ids. Each person in the bundle becomes a person
//!   without sign-in here (a placeholder); a match by email with a member
//!   waits until that member confirms it.
//! - Labels merge by name within their project; holidays merge by name and
//!   date with the workspace's holidays; a dependency between the same two
//!   tasks merges with the one already here.
//! - Each event from the bundle is copied with a new id, its original id in
//!   `origin_event_id`, its original time, author (mapped), via and agent,
//!   and `import_batch_id`/`imported_at` naming the import. Besides those,
//!   each row the import writes gets one ordinary `imported` event in the
//!   import's batch, so the import is described like any other command.
//! - A repeat import of the same projects skips events whose original id is
//!   already here, and brings rows up to date field by field, keeping any
//!   field someone changed here since the last import (reported as a
//!   conflict).
//!
//! Hooks for the integration wave (nothing here is mounted yet):
//! - Routes: [`routes`] is empty and not merged into `features::routes()`.
//!   Suggested paths, all taking `CurrentActor`: `POST /api/imports/preview`
//!   and `POST /api/imports` (a bundle upload plus [`service::ImportChoices`]),
//!   `POST /api/imports/{id}/undo` (`{"confirm": bool}`),
//!   `GET /api/imports/people/pending` and
//!   `POST /api/imports/people/{id}` (`{"accept": bool}`), and
//!   `POST /api/projects/export` (project ids, answers the bundle file).
//! - Who may import or export: the server slice's role check, once it lands.
//! - `features::team::revert`: when the event belongs to an import batch
//!   ([`service::import_batch_of`]) and `batch` is true, call
//!   [`service::undo_import`] instead. Imported events revert like native
//!   ones through their `changes`.
//! - `0005_moves.sql` adds `imported_at` and `import_batch_id`: delete the two
//!   ALTERs (and a clashing index) from `0013_merge_import.sql`.

pub mod bundle;
pub mod history;
pub mod service;

use std::sync::Arc;

use axum::Router;
use axum::http::Method;

use crate::api::App;

/// This slice's routes, with full paths. Empty until the integration wave
/// (see the module docs for the suggested paths).
pub fn routes() -> Router<Arc<App>> {
    Router::new()
}

/// Paths this slice serves on the desktop listener without the launch secret.
pub fn is_open(_method: &Method, _path: &str) -> bool {
    false
}

/// Tables this slice adds that are not content tables (never logged): the
/// record of each import and the people mapping. The rows an import writes,
/// and their events, are ordinary content.
pub const NOT_CONTENT: &[&str] = &["import_batch", "import_person"];
