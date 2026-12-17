//! Offline copies, S1: read-only copies of a team workspace on a teammate's
//! computer (plan, sections 2.5, 2.8, 4, 5, 8, 9.5, 9.6 and 11.3;
//! docs/dev/SYNC.md). Built as its own slice: the module is `sync_s1`, kept in
//! `features/sync-s1/` (SYNC.md calls it `features/sync/`).
//!
//! - [`protocol`]: every wire shape, shared by both sides.
//! - [`authority`]: what a team server, LAN box or desktop host serves under
//!   `/api/sync/v1/`: device sign-in, snapshot, pull, poke and revocation,
//!   with the copy filter and who may keep a copy.
//! - [`client`]: what a desktop keeps: the replica file, the engine that keeps
//!   it current, the read-only copy view, the device-token keyring, archives
//!   and "Export what the server lost", and the offline reads for
//!   `crewline mcp --team`.
//! - [`service`]: the slice's only content write, the offline-copies policy.
//!
//! [`routes`] is not merged into `features::routes()` yet: the integration
//! wave mounts it once the server's guard passes `/api/sync/v1/` through
//! (SYNC.md, section 1). Tests mount it on their own router.
//!
//! # Hooks the integration wave wires
//!
//! Server slice:
//! - `features::routes()` merges [`routes`]; its guard opens [`server_open`]
//!   paths and hands every other `/api/sync/v1/` path to
//!   `authority::auth::DeviceCaller` (device routes) or `CurrentActor`
//!   (the device lists). Failed device-token checks count against its token
//!   budget; `authority::auth::peer` reads its client-address extension.
//! - Device sign-in: `authority::settings(&app).set_credentials(..)` with an
//!   [`authority::Credentials`] that runs the password hash, two-factor, the
//!   sign-in limiter and the hash cap, or accepts a signed-in session (the
//!   request's headers are passed), and answers the person's id.
//! - `disable-user` calls `authority::device::revoke_for_user(w, id,
//!   "disabled")` in its command; `crewline admin list-devices` and
//!   `revoke-device <id>` call `authority::device::list` and `revoke` (actor
//!   `server-admin`, `via = cli`); Admin → Workspace calls
//!   [`service::set_policy`] behind its role check.
//! - Schema step 4's `instance.epoch_counter` and `epoch_nonce`:
//!   `authority::epoch::current` reads them when present (epoch 0 before).
//!
//! L1 (LAN engine):
//! - Its signed hello (`GET /api/instance?nonce=`) adds
//!   `authority::hello_fields`' `sync_protocols` and `app_version`.
//! - An HTTPS `client::transport::Transport` on its pinned client, whose
//!   `hello()` answers only a hello `verify_hello` accepted against the
//!   stored instance key, and whose `send_lines` streams the snapshot.
//! - Step 10 replaces `migrations/0010_lan_placeholder.sql`.
//!
//! Team slice: the poke subscribes to its live Hub (`Msg::Change`,
//! `Msg::Reload`) instead of reading the log's head every second.
//!
//! Desktop (`serve --desktop`, moves): `client::tidy` at start; one
//! `client::engine::TeamWorker` per joined team with `run()` on its own
//! thread, nudged by the poke; `set_notify` sends
//! `engine::status_message` through `api::desktop::emit`;
//! `client::view::start_view` serves the copy and its port and secret go to
//! `copies.js` in a `sync.view` message; the Settings panel's
//! `/api/sync/local/...` routes call `TeamWorker::sign_in`, `turn_off`,
//! `status`, `export_lost` and `client::pending::export_pending`.
//! `AppKind::Copy` (shared `api/actor.rs`) makes the copy's person the
//! view's actor.
//!
//! AI slice: `crewline mcp --team <id>` forwards online after a hello and
//! `GET /api/sync/v1/whoami` (its `check_http_token`), records each success
//! with `client::bridge::record_token_check`, and offline answers through
//! `client::bridge::call_offline`, or its own tool code on
//! `OfflineCopy::service` with `bridge::CopyInfo` (`CrewlineMcp::copy`).

pub mod authority;
pub mod client;
pub mod error;
pub mod protocol;
pub mod service;

use std::sync::{Arc, RwLock};

use axum::Router;
use axum::http::Method;

use crate::api::App;

/// The authority's routes, with full paths under `/api/sync/v1/`. Not yet in
/// `features::routes()` (see the module notes).
pub fn routes() -> Router<Arc<App>> {
    authority::routes()
}

/// Paths the desktop listener opens without the launch secret: none. The
/// sync routes are an authority's, never the desktop loopback's (SYNC.md,
/// 6.5).
pub fn is_open(_method: &Method, _path: &str) -> bool {
    false
}

/// Paths the server slice's guard lets through without a session: device
/// sign-in carries its credentials in the body (hello is L1's). Every other
/// `/api/sync/v1/` path goes to this slice's own extractors
/// (`authority::auth`), which accept only the credential each route names.
pub fn server_open(method: &Method, path: &str) -> bool {
    method == Method::POST && path == "/api/sync/v1/device/sign-in"
}

/// Tables this slice adds that are not content tables (never logged as
/// content, never synced, never exported).
pub const NOT_CONTENT: &[&str] = &["device", "import_link"];

/// This slice's state on `App` (`app.slices.sync_s1`).
#[derive(Default)]
pub struct State {
    /// The authority's settings and hooks (credentials, protocol range,
    /// page size).
    pub authority: authority::Settings,
    /// Set on a copy-view listener: which copy it serves.
    pub view: RwLock<Option<client::view::ViewInfo>>,
}
