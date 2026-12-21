//! OAuth 2.1 for /mcp (M6; plan 11.4, 11.2, D9 and section 10): an
//! authorization server for a Teambrew server on public HTTPS, so each
//! member of a Claude Team or Enterprise org connects Claude as themselves.
//! docs/OAUTH.md explains how claude.ai and Claude Code connect, and the
//! hooks the integration wave wires.
//!
//! What it is:
//! - discovery: protected resource metadata (RFC 9728) for /mcp and
//!   authorization server metadata (RFC 8414)
//! - clients identify with a Client ID Metadata Document (CIMD), fetched
//!   through an SSRF guard ([`ssrf`]); there is no dynamic registration
//! - the authorization code flow with PKCE S256 only, state, the `iss`
//!   response parameter and a consent page behind Teambrew's own sign-in
//!   and two-factor ([`hooks::SignInGate`])
//! - single-use codes and consent pages, short-lived, stored as hashes
//! - access tokens bound to this server's /mcp (resource indicators), and
//!   refresh tokens that rotate, with reuse revoking the grant
//! - one grant per member and connection, so revoking one member's leaves
//!   everyone else's working; grants and revocations are logged as
//!   api_token events, never with a secret
//! - revocation (RFC 7009)
//!
//! What it refuses to be: anything but a server on public HTTPS. A LAN host
//! (D9), or a server on plain http, keeps personal tokens only:
//! [`OAuthConfig::new`] and [`OAuthEngine::new`] refuse such an address.
//!
//! Where it is wired (docs/OAUTH.md, "Hooks"):
//! - the server slice builds the engine in `serve::open_app` when the
//!   public address is public https ([`install`]), keeps it in
//!   `app.slices.oauth`, merges [`routes`] into its router, lets
//!   [`is_open_on_server`] through its guard, and limits /oauth/token and
//!   /oauth/revoke with the failed-token budget (`server::oauth`)
//! - the ai slice answers /mcp's 401 and 403 with the engine's
//!   WWW-Authenticate values, checks access tokens on every call and inside
//!   every write, and keeps an api_token row per grant (`ai::service::ApiTokenRows`)

pub mod cimd;
pub mod config;
pub mod engine;
pub mod hooks;
pub mod http;
pub mod secrets;
pub mod service;
pub mod ssrf;
pub mod url;

pub use config::{Level, OAuthConfig};
pub use engine::{AccessGrant, GrantView, OAuthEngine, TokenRefusal, list_grants};
pub use hooks::{ApiTokenLink, LinkedGrant, Member, NoLink, ServiceFn, Session, SignInGate, fixed_service};
pub use http::{CredentialCheck, is_open_on_server, routes};
pub use ssrf::FetchPolicy;

use std::sync::{Arc, OnceLock};

use crate::api::App;

/// The engine's place on `App` (`app.slices.oauth`): set once, on a server
/// on public https, before it serves. Never set on a desktop, a LAN host or
/// a server on plain http (D9).
#[derive(Default)]
pub struct State {
    engine: OnceLock<Arc<OAuthEngine>>,
}

impl State {
    pub fn engine(&self) -> Option<&Arc<OAuthEngine>> {
        self.engine.get()
    }
}

/// The running engine, if this app runs one.
pub fn engine(app: &App) -> Option<Arc<OAuthEngine>> {
    app.slices.oauth.engine().cloned()
}

/// Keeps `engine` on the app. Only the first one counts.
pub fn install(app: &App, engine: Arc<OAuthEngine>) -> Arc<OAuthEngine> {
    let _ = app.slices.oauth.engine.set(engine);
    app.slices.oauth.engine.get().expect("installed").clone()
}

/// Tables this engine adds that are not content tables (never logged as
/// content; grants and revocations are logged as api_token events).
///
/// The order is a safe delete order: oauth_code and oauth_token point at
/// oauth_grant, so they come before it. A bundle's strip empties these
/// tables in this order on a connection with foreign keys on.
pub const NOT_CONTENT: &[&str] = &["oauth_request", "oauth_code", "oauth_token", "oauth_grant"];

/// Does `bearer` look like an OAuth access token (and not a personal
/// `crw_` token)? The /mcp layer uses it to pick the check.
pub fn is_access_token(bearer: &str) -> bool {
    secrets::well_formed(bearer, secrets::ACCESS_PREFIX)
}
