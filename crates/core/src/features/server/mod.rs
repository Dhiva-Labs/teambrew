//! The server slice: team server mode, accounts, roles and Docker. Paths under /api/auth/..., /api/admin/... and /api/server/....
//! Owned by the server slice alone (docs/dev/SLICES.md).
//!
//! - `serve`: `crewline serve` without `--desktop` (plan, 9.2 to 9.4)
//! - `guard`: Host and Origin checks, CSRF, sessions, roles, headers
//! - `auth`, `roles`: who a request acts as, and what they may do
//! - `service`: every write this slice makes, through `Service::command`
//! - `routes_*`: the HTTP handlers
//! - `backups`, `restore`, `mail`, `checks`, `setup_link`: operations
//! - `markdown`: the safe markdown renderer other slices use

pub mod auth;
pub mod backups;
pub mod checks;
pub mod config;
pub mod crypto;
pub mod guard;
pub mod limiter;
pub mod mail;
pub mod markdown;
pub mod oauth;
pub mod open;
pub mod restore;
pub mod roles;
mod routes_admin;
mod routes_auth;
mod routes_keys;
mod routes_setup;
pub mod secrets;
pub mod serve;
pub mod service;
pub mod setup_key;
pub mod setup_link;
pub mod store;

use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use axum::Router;
use axum::http::Method;
use axum::routing::{delete, get, patch, post, put};

use crate::api::App;

/// This slice's routes, with full paths.
pub fn routes() -> Router<Arc<App>> {
    use routes_admin as a;
    use routes_auth as u;
    use routes_setup as s;
    Router::new()
        // Signing in, one's own account, invites and resets.
        .route("/api/auth/signin", post(u::signin))
        .route("/api/auth/two-factor", post(u::two_factor))
        .route("/api/auth/signout", post(u::signout))
        .route("/api/auth/signout-everywhere", post(u::signout_everywhere))
        .route("/api/auth/me", get(u::me))
        .route("/api/auth/sessions", get(u::my_sessions))
        .route("/api/auth/sessions/{id}", delete(u::end_my_session))
        .route("/api/auth/password", post(u::change_password))
        .route("/api/auth/two-factor/setup", post(u::two_factor_setup))
        .route("/api/auth/two-factor/enable", post(u::two_factor_enable))
        .route("/api/auth/two-factor/disable", post(u::two_factor_disable))
        .route("/api/auth/two-factor/recovery-codes", post(u::two_factor_new_codes))
        .route("/api/auth/invite/check", post(u::invite_check))
        .route("/api/auth/invite/accept", post(u::invite_accept))
        .route("/api/auth/reset/check", post(u::reset_check))
        .route("/api/auth/reset/accept", post(u::reset_accept))
        // Admin pages.
        .route("/api/admin/overview", get(a::overview))
        .route("/api/admin/users", get(a::users))
        .route("/api/admin/users/{id}", patch(a::set_role))
        .route("/api/admin/users/{id}/disable", post(a::disable))
        .route("/api/admin/users/{id}/enable", post(a::enable))
        .route("/api/admin/users/{id}/projects/{project_id}", put(a::set_project_role))
        .route("/api/admin/users/{id}/reset-link", post(a::reset_link))
        .route("/api/admin/sessions", get(a::sessions))
        .route("/api/admin/sessions/{id}", delete(a::end_session))
        .route("/api/admin/sessions/sign-out-everyone", post(a::sign_out_everyone))
        .route("/api/admin/invites", get(a::invites).post(a::create_invite))
        .route("/api/admin/invites/{id}/revoke", post(a::revoke_invite))
        .route("/api/admin/invites/{id}/reissue", post(a::reissue_invite))
        .route("/api/admin/email", get(a::email).put(a::save_email))
        .route("/api/admin/email/test", post(a::test_email))
        .route("/api/admin/backups/run", post(a::backup_now))
        .route("/api/admin/restore-notice/dismiss", post(a::dismiss_restore_notice))
        .route("/api/admin/restore/revoke-tokens", post(a::revoke_tokens))
        .route("/api/admin/keys", get(routes_keys::keys))
        .route("/api/admin/keys/admin-key", post(routes_keys::new_admin_key))
        .route("/api/admin/keys/rotate-ca", post(routes_keys::rotate_ca))
        .route("/api/admin/keys/rotate-instance-key", post(routes_keys::rotate_instance_key))
        .route("/api/admin/transfer-owner", post(routes_keys::transfer_owner))
        .route("/api/admin/connections", get(a::connections))
        .route("/api/admin/connections/{id}/disconnect", post(a::disconnect_connection))
        // The server itself and its first-run setup.
        .route("/api/server/status", get(s::status))
        .route("/api/server/setup", get(s::setup_state))
        .route("/api/server/setup/owner", post(s::create_owner))
        .route("/api/server/setup/check-key", post(s::check_key))
        // The handler streams the body to a file and caps it itself
        // (routes_setup::IMPORT_LIMIT), after checking the token.
        .route("/api/server/setup/import", post(s::import_workspace))
        .route("/api/server/setup/workspace", post(s::workspace))
        .route("/api/server/setup/email", post(s::email))
        .route("/api/server/setup/checks", get(s::checks))
        .route("/api/server/setup/finish", post(s::finish))
}

/// Paths this slice serves on the desktop listener without the launch secret.
pub fn is_open(_method: &Method, _path: &str) -> bool {
    false
}

/// Tables this slice adds that are not content tables (never synced or
/// exported; their changes are logged under credential entity types).
pub const NOT_CONTENT: &[&str] = &["credential", "session", "invite", "reset_link", "server_setting"];

/// This slice's state on `App` (`app.slices.server`), made with Default.
/// A team server installs its [`Runtime`] once, before it serves.
#[derive(Default)]
pub struct State {
    rt: OnceLock<Arc<Runtime>>,
}

impl State {
    pub fn runtime(&self) -> Option<&Arc<Runtime>> {
        self.rt.get()
    }

    pub fn install(&self, rt: Runtime) -> Arc<Runtime> {
        let _ = self.rt.set(Arc::new(rt));
        self.rt.get().expect("installed").clone()
    }

    pub fn install_arc(&self, rt: Arc<Runtime>) {
        let _ = self.rt.set(rt);
    }
}

/// What the last request looked like, for setup's checks and `doctor`.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Seen {
    pub at: String,
    pub client: Option<IpAddr>,
    pub peer: Option<IpAddr>,
    pub through_trusted_proxy: bool,
    pub had_forwarded_header: bool,
    pub https_forwarded: Option<String>,
}

pub struct Runtime {
    pub cfg: config::ServerConfig,
    pub secrets: RwLock<secrets::Secrets>,
    pub limiter: Mutex<limiter::Limiter>,
    /// The cap on password hashes running at once (plan, section 10).
    pub hashing: Arc<tokio::sync::Semaphore>,
    owner_ready: AtomicBool,
    pub seen: Mutex<Option<Seen>>,
    /// When the last request seen was last written down for `doctor`.
    pub seen_saved_at: std::sync::atomic::AtomicI64,
}

impl Runtime {
    pub fn new(cfg: config::ServerConfig, secrets: secrets::Secrets) -> Runtime {
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        Self::new_with_hash_cap(cfg, secrets, (cpus / 2).clamp(1, 4))
    }

    pub fn new_with_hash_cap(cfg: config::ServerConfig, secrets: secrets::Secrets, hash_cap: usize) -> Runtime {
        Runtime {
            cfg,
            secrets: RwLock::new(secrets),
            limiter: Mutex::new(limiter::Limiter::default()),
            hashing: Arc::new(tokio::sync::Semaphore::new(hash_cap.max(1))),
            owner_ready: AtomicBool::new(false),
            seen: Mutex::new(None),
            seen_saved_at: std::sync::atomic::AtomicI64::new(0),
        }
    }

    pub fn secrets(&self) -> secrets::Secrets {
        self.secrets.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn limiter(&self) -> std::sync::MutexGuard<'_, limiter::Limiter> {
        self.limiter.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Once an owner exists it always does (until a restore, which restarts
    /// the server), so the answer is kept after the first yes.
    pub fn owner_ready_cached(&self) -> bool {
        self.owner_ready.load(Ordering::Relaxed)
    }

    pub fn mark_owner_ready(&self) {
        self.owner_ready.store(true, Ordering::Relaxed);
    }
}

/// The runtime of a server app; None on the desktop.
pub fn runtime(app: &App) -> Option<Arc<Runtime>> {
    app.slices.server.runtime().cloned()
}
