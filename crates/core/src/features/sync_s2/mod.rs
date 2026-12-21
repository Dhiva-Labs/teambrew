//! Offline edits, S2 (plan, sections 2.8, 4, 5, 8 and 9.5, D21 and D22;
//! docs/dev/SYNC.md, sections 4.2, 6.11 to 6.13 and 12). Built beside S1
//! (`features/sync_s1` on its own branch); the integration wave joins the
//! two into one `sync` slice.
//!
//! - [`protocol`]: push, preview and hold shapes, and `preview_hash`.
//! - [`authority`]: push with sync_client, op receipts and replay; the
//!   conflict checks of D21; holds and their resolutions; preview.
//! - [`client`]: the outbox, the working copy and its write order, sending
//!   online or offline, provisional keys, "Changes to review", undo (D22),
//!   "Export pending changes" and `include_pending`.
//! - [`service`]: the command catalogue both sides run.
//! - [`hooks`]: what S2 needs from S1, schedule and team, as small traits.
//!
//! [`routes`] and [`client::view::routes`] are not merged into
//! `features::routes()` yet: the authority's routes wait for the server
//! guard to pass `/api/sync/v1/` through, and the view's routes belong on a
//! copy-view listener (S1's `start_view`). Tests mount them on their own
//! router.
//!
//! # Hooks the integration wave wires
//!
//! Joining S1 (`features/sync-s1`, module `sync_s1`):
//! - **One slice.** `protocol`, `error` and the step-14 schema join S1's
//!   (`PROTOCOL` becomes 2 there; S2's codes join S1's `SyncError`). The
//!   migration renumbers to the step SYNC.md gives (12) when the
//!   placeholders 10 to 13 are replaced.
//! - **Who calls.** [`State::auth`] gets a [`hooks::CallerAuth`] over S1's
//!   `authority::auth::DeviceCaller` and the server's session lookup. S1's
//!   `Caller` has no device name and its `level` is an enum: the adapter
//!   reads `device.name` and maps the level to `read_only` / `read_edit`.
//! - **Revocation.** S1's `authority::device::revoke` calls
//!   [`authority::on_device_revoked`]`(w.tx, id)` in its command, so the
//!   device's receipts go and its `sync_client` rows stay.
//! - **The copy's pull.** [`client::ConfirmedCopy::pull`] reaches S1's
//!   private `TeamWorker::pull` by nudging the worker and waiting for its
//!   step (S2 calls it after an online apply, a resolution and an undo,
//!   never while it holds its push lock, and rebuilds the working copy over
//!   what it brought).
//!   S1's own step calls [`client::TeamCopy::push_outbox`] (step 4), then
//!   its pull, then [`client::TeamCopy::after_pull`]`(changed)` and
//!   [`client::TeamCopy::refresh_holds`]; never [`client::TeamCopy::sync`],
//!   which pulls itself and would re-enter the worker.
//! - **State S1 learns.** `set_reachable` after each hello, pull or poke;
//!   `set_level` after each pull or sign-in (5.1).
//! - **Resets and wipes.** S1's `engine::reset` calls
//!   [`client::TeamCopy::reset`] first (it returns the pending export to
//!   offer, then drops the working copy and renumbers the outbox under a new
//!   client_id), archives and rebuilds, then calls `push_outbox`. `wipe` and
//!   `turn_off` offer [`client::pending::export_pending`] (it replaces S1's
//!   empty one) and then call [`client::TeamCopy::delete_files`].
//! - **The copy view.** S1's `start_view` sets [`State::copy`], merges
//!   [`client::view::routes`], and layers [`client::view::intercept`] in
//!   place of the read-only write guard on a "Read and edit" copy. While a
//!   working copy exists the view serves it (`replica_meta.kind =
//!   'working'`, which S1's `open_read` refuses today: it reads the working
//!   copy through [`client::TeamCopy::read`] instead).
//! - **Transport.** A [`client::transport::PushTransport`] over S1's
//!   `client::transport::Transport` (device token, `Crewline-Sync-Protocol`,
//!   L1's pinned client), mapping 6.2 error bodies to
//!   [`client::CallError::Sync`] and no answer to `Unreachable`.
//!
//! Other slices:
//! - **Schedule** implements [`hooks::Schedule`] (`set_dates`,
//!   `move_tasks`, `shift`, the dependency writes with a device-chosen id,
//!   `take_baseline`), and **team** implements [`hooks::Team`]
//!   (`comments::add` with an id, `team::revert`, `team::notify` with kind
//!   `overwritten`), set on [`State::hooks`] and passed to `TeamCopy::open`.
//!   Until then `service::fallback` stands in, and `team::revert` is the
//!   base branch's stub, so History's Revert from a copy is refused.
//! - **Server**: its guard passes `/api/sync/v1/push`, `/preview` and
//!   `/holds` to these routes; `Service::prune_receipts` already keeps
//!   receipts with a `client_id`.
//! - **Moves and L1**: push answers 409 `locked` while `instance.lock` or
//!   `sealed_at` is set; nothing to wire.
//! - **AI**: `teambrew mcp --team` reads through [`client::mcp`] for
//!   `include_pending`.
//! - **UI**: `ui/src/features/sync_s2` exports `<ChangesToReview />`,
//!   `<SyncHeader />` and `<PendingBadge />` for the copy view's routes
//!   and the authority's `/review`.

pub mod authority;
pub mod client;
pub mod error;
pub mod hooks;
pub mod protocol;
pub mod service;
pub mod wiring;

use std::sync::{Arc, RwLock};

use axum::Router;
use axum::http::Method;

use crate::api::App;

/// The authority's S2 routes, with full paths under `/api/sync/v1/`.
pub fn routes() -> Router<Arc<App>> {
    authority::routes()
}

/// No S2 path is open on the desktop listener.
pub fn is_open(_method: &Method, _path: &str) -> bool {
    false
}

/// Tables this slice adds that are not content tables (never logged as
/// content, never synced, never exported).
pub const NOT_CONTENT: &[&str] = &["sync_client", "sync_hold"];

/// This slice's state on `App` (`app.slices.sync_s2`).
#[derive(Default)]
pub struct State {
    /// Set by the integration wave on an authority: S1's device and
    /// session checks.
    pub auth: RwLock<Option<Arc<dyn hooks::CallerAuth>>>,
    /// The schedule and team writes commands run with; None uses
    /// `Hooks::default()`.
    pub hooks: RwLock<Option<hooks::Hooks>>,
    /// Set on a copy-view listener: the team copy it serves.
    pub copy: RwLock<Option<Arc<client::TeamCopy>>>,
}

impl State {
    pub fn auth(&self) -> Option<Arc<dyn hooks::CallerAuth>> {
        self.auth.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn hooks(&self) -> hooks::Hooks {
        self.hooks.read().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
    }

    pub fn copy(&self) -> Option<Arc<client::TeamCopy>> {
        self.copy.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}
