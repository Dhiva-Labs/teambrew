//! Wiring the OAuth 2.1 engine (M6, docs/OAUTH.md) into a team server:
//! - [`ServerSignInGate`]: checks the server's session cookie (full session
//!   only; two-factor owed counts as signed out) and sends signed-out
//!   browsers to `/signin?next=...`
//! - [`install`]: builds the engine only on a server with a public https
//!   address (never on a LAN host or plain http, D9) and links its grants
//!   to `api_token` rows through [`crate::features::ai::service::ApiTokenRows`]
//! - [`routes`]: mounts the engine's routes behind section 10's failed-token
//!   rate limits on `/oauth/token` and `/oauth/revoke`

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde_json::json;

use super::auth::{self, Found};
use super::config::ServerConfig;
use crate::api::App;
use crate::error::Result;
use crate::features::ai;
use crate::features::oauth::{
    self, CredentialCheck, FetchPolicy, Member, OAuthConfig, OAuthEngine, Session, SignInGate,
};
use crate::service::Service;

struct ServerSignInGate {
    cfg: ServerConfig,
}

impl SignInGate for ServerSignInGate {
    fn session(&self, svc: &Service, headers: &HeaderMap) -> Result<Session> {
        let Some(token) = auth::cookie_token(&self.cfg, headers) else {
            return Ok(Session::SignedOut);
        };
        let found = svc.store().read(|c| auth::lookup(c, &token, Utc::now()))?;
        Ok(match found {
            Found::Full(p, _) => Session::SignedIn(Member { user_id: p.user_id, name: p.name }),
            Found::TwoFactor(_) => Session::NeedsTwoFactor,
            Found::None => Session::SignedOut,
        })
    }

    fn sign_in_url(&self, next: &str) -> String {
        format!("/signin?next={}", encode_query(next))
    }
}

fn encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Builds and installs the OAuth engine when this server has a public https
/// address. On plain http, loopback, private addresses, `.local` or
/// single-label hosts, returns None without installing anything (D9).
pub fn install(app: &Arc<App>, cfg: &ServerConfig) -> Option<Arc<OAuthEngine>> {
    install_with_fetch(app, cfg, FetchPolicy::strict())
}

/// [`install`] with a caller-supplied [`FetchPolicy`] (for in-process
/// tests with `oauth-test-override`).
pub fn install_with_fetch(app: &Arc<App>, cfg: &ServerConfig, fetch: FetchPolicy) -> Option<Arc<OAuthEngine>> {
    if !cfg.https {
        return None;
    }
    let ocfg = OAuthConfig::new(&cfg.public_url).ok()?;
    // Weak reference so App -> oauth::State -> OAuthEngine -> ServiceFn
    // never forms an Arc cycle that keeps the workspace lock alive.
    let weak = Arc::downgrade(app);
    let services: oauth::ServiceFn = Arc::new(move || weak.upgrade().and_then(|a| a.service()));
    let gate = Arc::new(ServerSignInGate { cfg: cfg.clone() });
    let link = Arc::new(ai::service::ApiTokenRows);
    let engine = OAuthEngine::new(ocfg, services, gate, link, fetch).ok()?;
    Some(oauth::install(app, engine))
}

/// The engine's routes, with section 10's failed-token limits on
/// `/oauth/token` and `/oauth/revoke`.
pub fn routes(app: Arc<App>, engine: Arc<OAuthEngine>) -> Router<Arc<App>> {
    oauth::routes(engine).layer(middleware::from_fn_with_state(app, limit_credentials))
}

fn too_many(retry: Duration, msg: &str) -> Response {
    let secs = retry.as_secs().max(1);
    let mut r = (
        StatusCode::TOO_MANY_REQUESTS,
        axum::Json(json!({ "error": "temporarily_unavailable", "error_description": msg })),
    )
        .into_response();
    if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
        r.headers_mut().insert(header::RETRY_AFTER, v);
    }
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

async fn limit_credentials(State(app): State<Arc<App>>, req: Request<Body>, next: Next) -> Response {
    let limited = *req.method() == Method::POST && matches!(req.uri().path(), "/oauth/token" | "/oauth/revoke");
    if !limited {
        return next.run(req).await;
    }
    let addr = req
        .extensions()
        .get::<ai::http::ClientAddr>()
        .map(|c| c.0)
        .or_else(|| req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip()));
    if let Some(retry) = ai::http::credential_banned(&app, addr) {
        return too_many(retry, "Too many failed token checks from this address. Try again later.");
    }
    let res = next.run(req).await;
    if let Some(check) = res.extensions().get::<CredentialCheck>().copied() {
        match check {
            CredentialCheck::Passed => {
                ai::http::credential_checked(&app, addr, true);
            }
            CredentialCheck::Failed => {
                if let Some(retry) = ai::http::credential_checked(&app, addr, false) {
                    return too_many(retry, "Too many failed token checks. Try again later.");
                }
            }
        }
    }
    res
}
