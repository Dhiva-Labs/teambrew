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

pub mod authority;
pub mod client;
pub mod error;
pub mod hooks;
pub mod protocol;
pub mod service;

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
