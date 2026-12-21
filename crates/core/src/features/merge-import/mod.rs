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
//!   waits until that member confirms it. The source's server admin becomes
//!   a placeholder too ("Server admin of <workspace>"), never this server's
//!   admin.
//! - A confirmed match carries over to later imports for what only names
//!   the member (assignee, watchers, mentions, project lead). Anything a
//!   later bundle says the member wrote (history in their name, a new
//!   comment, new text in one of their comments) goes to a new placeholder
//!   that waits for them to confirm again: a bundle's ids prove nothing,
//!   and anyone can claim to be the same source.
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
//!   field someone changed here since an import last wrote that field
//!   (reported as a conflict, on every later import that brings another
//!   value). A task's project, parent and labels are taken together or not
//!   at all, and never so that a task becomes its own subtask. Importing
//!   again after an undo brings the rows back, and its history with them
//!   (`import_restore`).
//! - Undo goes newest first: an import is not undone while a later import
//!   of the same projects is still here.
//! - The import is an ordinary batch: the instance row, its id and epoch are
//!   never touched (D17). A bundle exported from this workspace is refused.
//! - The command's `Outcome.events` lists the copied events as well as its
//!   own; tell them apart by `origin_event_id` (set only on copies). The
//!   completeness rule holds for the command's own events.
//!
//! Hooks for the integration wave (nothing here is mounted yet):
//! - Routes: [`routes`] is empty and not merged into `features::routes()`.
//!   Suggested paths, all taking `CurrentActor`: `POST /api/imports/preview`
//!   and `POST /api/imports` (a bundle upload plus [`service::ImportChoices`];
//!   raise axum's 2 MB body limit to [`bundle::MAX_BUNDLE_BYTES`] there, and
//!   open the upload with [`bundle::open`] off the async runtime),
//!   `POST /api/imports/{id}/undo` (`{"confirm": bool}`),
//!   `GET /api/imports/people/pending` and
//!   `POST /api/imports/people/{id}` (`{"accept": bool}`), and
//!   `POST /api/imports/export` (project ids or keys; answers the bundle
//!   file). History and Activity: serve [`history::task_history`] and
//!   [`history::project_activity`] (or call [`history::attach`] on the
//!   team slice's own event lists).
//! - CLI: `teambrew export-projects <KEY>... --out FILE` and
//!   `teambrew import-projects FILE [--yes]` for headless servers, calling
//!   [`service::export::export_projects`] and [`bundle::open`] then
//!   [`service::import`] as the server admin.
//! - Who may import or export: the server slice's role check, once it lands.
//!   The engine checks only that the member answering a match is that
//!   member.
//! - Memberships: the bundle carries none. On a server, add the importer to
//!   each imported project (the team slice's membership write) in the same
//!   command as [`service::import`], so the project is visible to them.
//! - `features::team::revert`: imported events revert like native ones
//!   through their `changes`; [`service::revert_imported_event`] refuses
//!   events that were not imported, whose import was undone, or whose
//!   changes name a project, task or label outside the projects imported
//!   from that source, then calls it. When the event's batch is an import ([`service::import_batch_of`])
//!   and `batch` is true, call [`service::undo_import`] instead.
//! - Credentials: the bundle never holds them, and the importer reads only
//!   allow-listed tables and columns (people: name, colour, timezone, email,
//!   deleted_at), dropping every event outside [`bundle::HISTORY_TYPES`].
//!   When the server slice adds credential tables in `0004_server.sql`,
//!   nothing here needs to change; keep them out of `bundle::read`.
//! - `0005_moves.sql` adds `imported_at` and `import_batch_id`: delete the two
//!   ALTERs (and the `activity_event_import` index if 0005 has one on the
//!   same column) from `0013_merge_import.sql`. Steps 10 to 12 here are
//!   placeholders. `tests/log_shape.rs` added a column named `imported_at`
//!   in its VACUUM test; on this branch it adds `shape_probe` instead.
//! - Other slices' rules: [`bundle`]'s checks for dependencies (type `fs`,
//!   lag within ten years), comments (100,000 characters), baselines and
//!   holidays (120-character names) are this branch's guesses; match them
//!   to the team and schedule slices' services, or genuine exports are
//!   refused. A column another slice appends to `service/fields.rs` travels
//!   unchecked: add a check for it in `Bundle::validate`, and add any column
//!   holding a person's id to [`bundle::PERSON_FIELDS`]. A new content table
//!   does not travel until it is added to the export, `bundle::read` and the
//!   import.
//! - Side effects: the import writes rows with `fields::insert`, not through
//!   other slices' service functions, so their side effects (search index,
//!   notifications, calendar pushes, the schedule push engine) do not run.
//!   Rebuild what needs it after an import, and have anything driven off the
//!   log skip events with `import_batch_id` set (no notifications for a
//!   month of someone else's history).
//! - Offline copies (sync slice): imported rows are ordinary rows, and the
//!   import's `imported` events are ordinary events. The copied events keep
//!   their source times; the sync feed sends them by `seq` like any other.

pub mod bundle;
pub mod history;
mod routes;
pub mod service;

use std::sync::Arc;

use axum::Router;
use axum::http::Method;

use crate::api::App;

/// This slice's state on `App` (`app.slices.merge_import`).
pub type State = routes::StateData;

/// This slice's routes, with full paths.
pub fn routes() -> Router<Arc<App>> {
    routes::routes()
}

/// Paths this slice serves on the desktop listener without the launch secret.
pub fn is_open(_method: &Method, _path: &str) -> bool {
    false
}

/// Tables this slice adds that are not content tables (never logged): the
/// record of each import, the people mapping, and which import history
/// brought back after an undo belongs to. The rows an import writes, and
/// their events, are ordinary content.
pub const NOT_CONTENT: &[&str] = &["import_batch", "import_person", "import_restore"];
