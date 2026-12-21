//! The Dhiva Labs relay for self-hosted team servers (docs/GOOGLE.md,
//! "Team servers: the relay").
//!
//! A Web application client needs every redirect address registered exactly,
//! and its secret for every code exchange and every refresh. Each team server
//! has its own domain, and a secret shipped with every server is no secret.
//! So one small, stateless relay, run by Dhiva Labs at one fixed address,
//! holds the client secret and does three things:
//!
//! 1. `POST /google/start` (back channel, from a server): checks the server's
//!    public address (https, a public DNS name) and answers the client id,
//!    the relay's fixed redirect address and a state it signs: the server's
//!    address, the server's own single-use state, and an expiry 10 minutes
//!    out, under HMAC-SHA256 with the relay's key.
//! 2. `GET /google/callback` (Google sends the browser here): forwards
//!    `code` and the server's own state to
//!    `https://<that server>/api/calendar/google/callback` with a 303, and
//!    only when the signed state checks out and has not expired. It never
//!    redirects anywhere else, so it is no open redirect.
//! 3. `POST /google/token` and `POST /google/refresh` (back channel): adds
//!    the client secret and passes the exchange (code plus the PKCE verifier
//!    the server kept) or the refresh to Google, and answers Google's reply.
//!
//! The relay keeps nothing: no database, no log of codes or tokens. PKCE
//! stays on the server, so a code that passes through the browser is useless
//! without the server's verifier; the server's own state check (single-use,
//! bound to the browser session) still decides which flow a reply belongs
//! to. Revoking needs no secret, so servers revoke at Google directly.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Form, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Endpoints;
use super::http::form;
use crate::features::calendar::util;

/// How long a signed state is good for: as long as a connect flow.
pub const STATE_LIFETIME: Duration = Duration::from_secs(600);
/// The relay's default address. A build may change it at compile time
/// (`TEAMBREW_GOOGLE_RELAY_URL`), a server at run time (`TEAMBREW_GOOGLE_RELAY`).
pub const DEFAULT_RELAY: &str = match option_env!("TEAMBREW_GOOGLE_RELAY_URL") {
    Some(u) => u,
    None => "https://auth.dhivalabs.com",
};
pub const CALLBACK_PATH: &str = "/google/callback";

/// HMAC-SHA256 (RFC 2104) over the slice's SHA-256.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut k = if key.len() > 64 { util::sha256(key) } else { key.to_vec() };
    k.resize(64, 0);
    let ipad: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    let opad: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    let inner = util::sha256(&[ipad.as_slice(), msg].concat());
    util::sha256(&[opad.as_slice(), inner.as_slice()].concat())
}

/// The relay's configuration. The secret and key come from its environment
/// (never a file in git, never an argument).
#[derive(Clone)]
pub struct RelayConfig {
    /// The relay's own public address, e.g. https://auth.dhivalabs.com.
    pub public_url: String,
    pub client_id: String,
    pub client_secret: String,
    /// The HMAC key for states: 32 random bytes or more.
    pub key: Vec<u8>,
    pub google: Endpoints,
    /// Tests only: forward to http://127.0.0.1 servers. Never set from the
    /// environment.
    pub allow_loopback: bool,
}

impl RelayConfig {
    /// From `TEAMBREW_RELAY_PUBLIC_URL`, `TEAMBREW_RELAY_CLIENT_ID` and
    /// `TEAMBREW_RELAY_CLIENT_SECRET` (or `TEAMBREW_RELAY_CLIENT_JSON`, the
    /// path of Google's client file), and `TEAMBREW_RELAY_KEY` (hex).
    pub fn from_env() -> Result<RelayConfig, String> {
        let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let public_url = var("TEAMBREW_RELAY_PUBLIC_URL").ok_or("TEAMBREW_RELAY_PUBLIC_URL is not set")?;
        if !public_url.starts_with("https://") {
            return Err("TEAMBREW_RELAY_PUBLIC_URL must be an https address".into());
        }
        let key = var("TEAMBREW_RELAY_KEY")
            .and_then(|k| data_encoding::HEXLOWER_PERMISSIVE.decode(k.as_bytes()).ok())
            .filter(|k| k.len() >= 32)
            .ok_or("TEAMBREW_RELAY_KEY must be at least 32 random bytes, in hex (openssl rand -hex 32)")?;
        // The Web application client: two variables, or Google's downloaded
        // JSON file (`{"web": {...}}`) at TEAMBREW_RELAY_CLIENT_JSON.
        let from_file = match var("TEAMBREW_RELAY_CLIENT_JSON") {
            Some(path) => {
                let raw = std::fs::read_to_string(&path).map_err(|e| format!("TEAMBREW_RELAY_CLIENT_JSON: {e}"))?;
                let v: Value =
                    serde_json::from_str(&raw).map_err(|_| "TEAMBREW_RELAY_CLIENT_JSON is not Google's client file")?;
                let w = &v["web"];
                match (w["client_id"].as_str(), w["client_secret"].as_str()) {
                    (Some(i), Some(s)) => Some((i.to_string(), s.to_string())),
                    _ => return Err("TEAMBREW_RELAY_CLIENT_JSON is not a Web application client file".into()),
                }
            }
            None => None,
        };
        let (client_id, client_secret) = match from_file {
            Some(x) => x,
            None => (
                var("TEAMBREW_RELAY_CLIENT_ID").ok_or("TEAMBREW_RELAY_CLIENT_ID is not set")?,
                var("TEAMBREW_RELAY_CLIENT_SECRET").ok_or("TEAMBREW_RELAY_CLIENT_SECRET is not set")?,
            ),
        };
        Ok(RelayConfig {
            public_url: public_url.trim_end_matches('/').to_string(),
            client_id,
            client_secret,
            key,
            google: Endpoints::google(),
            allow_loopback: false,
        })
    }

    pub fn redirect_uri(&self) -> String {
        format!("{}{CALLBACK_PATH}", self.public_url)
    }
}

/// A server's own state: what Teambrew makes (base64url of 32 bytes).
fn state_ok(s: &str) -> bool {
    (16..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Checks a server's public address for forwarding: https and a public DNS
/// name (no IP address, no local name, no path, no user part).
pub fn check_target(url: &str, allow_loopback: bool) -> Result<String, String> {
    let u = url.trim().trim_end_matches('/');
    if u.contains(['@', '?', '#', '\\', ' ']) {
        return Err("The server's address may hold only its scheme, name and port.".into());
    }
    if allow_loopback && u.starts_with("http://127.0.0.1:") && !u[17..].contains('/') {
        return Ok(u.to_string());
    }
    let checked = super::check_public_url(u).map_err(|e| e.to_string())?;
    let host = checked.trim_start_matches("https://").trim_start_matches("http://");
    if !checked.starts_with("https://")
        || host.starts_with("127.")
        || host.starts_with("localhost")
        || host.starts_with('[')
    {
        return Err("The relay forwards only to https servers with a public name.".into());
    }
    Ok(checked)
}

/// The signed state: base64url(JSON {u, s, e}) "." base64url(HMAC).
pub fn sign_state(key: &[u8], server_url: &str, server_state: &str, now: i64) -> String {
    let body = util::b64url(
        json!({ "u": server_url, "s": server_state, "e": now + STATE_LIFETIME.as_secs() as i64 })
            .to_string()
            .as_bytes(),
    );
    let mac = util::b64url(&hmac_sha256(key, body.as_bytes()));
    format!("{body}.{mac}")
}

/// Opens a signed state: (server address, server state), or why not.
pub fn open_state(key: &[u8], state: &str, now: i64, allow_loopback: bool) -> Result<(String, String), &'static str> {
    let (body, mac) = state.split_once('.').ok_or("bad state")?;
    let want = util::b64url(&hmac_sha256(key, body.as_bytes()));
    use subtle::ConstantTimeEq;
    if !bool::from(want.as_bytes().ct_eq(mac.as_bytes())) {
        return Err("bad state");
    }
    let v: Value = util::b64url_decode(body).and_then(|b| serde_json::from_slice(&b).ok()).ok_or("bad state")?;
    let (Some(u), Some(s), Some(e)) = (v["u"].as_str(), v["s"].as_str(), v["e"].as_i64()) else {
        return Err("bad state");
    };
    if e < now {
        return Err("expired");
    }
    if !state_ok(s) {
        return Err("bad state");
    }
    let u = check_target(u, allow_loopback).map_err(|_| "bad target")?;
    Ok((u, s.to_string()))
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

struct Relay {
    cfg: RelayConfig,
    agent: ureq::Agent,
}

/// The relay's routes.
pub fn router(cfg: RelayConfig) -> Router {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .max_redirects(0)
        .user_agent("Teambrew relay")
        .build()
        .into();
    Router::new()
        .route("/google/start", post(start))
        .route(CALLBACK_PATH, get(callback))
        .route("/google/token", post(token))
        .route("/google/refresh", post(refresh))
        .route("/healthz", get(|| async { "ok" }))
        .with_state(Arc::new(Relay { cfg, agent }))
}

fn plain(status: StatusCode, msg: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8"), (header::CACHE_CONTROL, "no-store")],
        msg.to_string(),
    )
        .into_response()
}

fn json_answer(status: u16, v: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
        [(header::CONTENT_TYPE, "application/json"), (header::CACHE_CONTROL, "no-store")],
        v.to_string(),
    )
        .into_response()
}

#[derive(Deserialize)]
struct StartBody {
    server_url: String,
    state: String,
}

async fn start(State(r): State<Arc<Relay>>, Form(b): Form<StartBody>) -> Response {
    let url = match check_target(&b.server_url, r.cfg.allow_loopback) {
        Ok(u) => u,
        Err(m) => return json_answer(400, json!({ "error": "bad_server_url", "error_description": m })),
    };
    if !state_ok(&b.state) {
        return json_answer(400, json!({ "error": "bad_state" }));
    }
    json_answer(
        200,
        json!({
            "client_id": r.cfg.client_id,
            "redirect_uri": r.cfg.redirect_uri(),
            "state": sign_state(&r.cfg.key, &url, &b.state, now()),
        }),
    )
}

#[derive(Deserialize)]
struct CallbackQuery {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

async fn callback(State(r): State<Arc<Relay>>, Query(q): Query<CallbackQuery>) -> Response {
    let Some(state) = q.state.as_deref() else {
        return plain(StatusCode::BAD_REQUEST, "This link is missing its state. Start again in Teambrew.");
    };
    let (server, server_state) = match open_state(&r.cfg.key, state, now(), r.cfg.allow_loopback) {
        Ok(x) => x,
        Err("expired") => return plain(StatusCode::BAD_REQUEST, "This link has expired. Start again in Teambrew."),
        Err(_) => {
            return plain(StatusCode::BAD_REQUEST, "This link was not made by Teambrew. Start again in Teambrew.");
        }
    };
    let mut pairs = vec![("state", server_state.as_str())];
    let code;
    if let Some(c) = q.code.as_deref().filter(|c| c.len() <= 2048) {
        code = c.to_string();
        pairs.push(("code", code.as_str()));
    } else {
        let e =
            q.error.as_deref().filter(|e| e.len() <= 64 && e.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
        pairs.push(("error", e.unwrap_or("access_denied")));
    }
    let to = format!("{server}/api/calendar/google/callback?{}", form(&pairs));
    (
        StatusCode::SEE_OTHER,
        [
            (header::LOCATION, to),
            (header::CACHE_CONTROL, "no-store".into()),
            (header::REFERRER_POLICY, "no-referrer".into()),
        ],
    )
        .into_response()
}

#[derive(Deserialize)]
struct TokenBody {
    code: String,
    code_verifier: String,
}

/// Passes one request to Google's token endpoint with the client's id and
/// secret; answers Google's status and JSON. Nothing is kept or logged.
fn google_token<'a>(r: &'a Relay, mut pairs: Vec<(&'a str, &'a str)>) -> Response {
    pairs.push(("client_id", r.cfg.client_id.as_str()));
    pairs.push(("client_secret", r.cfg.client_secret.as_str()));
    let res = r
        .agent
        .post(&r.cfg.google.token)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(form(&pairs));
    match res {
        Ok(mut res) => {
            let status = res.status().as_u16();
            let v: Value = res
                .body_mut()
                .read_to_string()
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or(json!({ "error": "bad_answer" }));
            json_answer(status, v)
        }
        Err(_) => json_answer(502, json!({ "error": "google_unreachable" })),
    }
}

async fn token(State(r): State<Arc<Relay>>, Form(b): Form<TokenBody>) -> Response {
    if b.code.is_empty() || b.code.len() > 2048 || !(43..=128).contains(&b.code_verifier.len()) {
        return json_answer(400, json!({ "error": "invalid_request" }));
    }
    let redirect = r.cfg.redirect_uri();
    tokio::task::spawn_blocking(move || {
        google_token(
            &r,
            vec![
                ("grant_type", "authorization_code"),
                ("code", b.code.as_str()),
                ("code_verifier", b.code_verifier.as_str()),
                ("redirect_uri", redirect.as_str()),
            ],
        )
    })
    .await
    .unwrap_or_else(|_| json_answer(500, json!({ "error": "relay_failed" })))
}

#[derive(Deserialize)]
struct RefreshBody {
    refresh_token: String,
}

async fn refresh(State(r): State<Arc<Relay>>, Form(b): Form<RefreshBody>) -> Response {
    if b.refresh_token.is_empty() || b.refresh_token.len() > 2048 {
        return json_answer(400, json!({ "error": "invalid_request" }));
    }
    tokio::task::spawn_blocking(move || {
        google_token(&r, vec![("grant_type", "refresh_token"), ("refresh_token", b.refresh_token.as_str())])
    })
    .await
    .unwrap_or_else(|_| json_answer(500, json!({ "error": "relay_failed" })))
}

/// Serves the relay on `addr` (behind a TLS proxy) until stopped.
pub async fn serve(cfg: RelayConfig, addr: std::net::SocketAddr) -> std::io::Result<()> {
    let l = tokio::net::TcpListener::bind(addr).await?;
    eprintln!("teambrew relay: listening on {addr} for {}", cfg.public_url);
    axum::serve(l, router(cfg)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc_4231() {
        // RFC 4231, test case 2.
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            data_encoding::HEXLOWER.encode(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn states_are_signed_short_lived_and_point_only_at_public_https_servers() {
        let key = [5u8; 32];
        let s = sign_state(&key, "https://plan.example.com", "abcdefghijklmnopqrstuvwxyz012345", 1000);
        assert_eq!(
            open_state(&key, &s, 1000, false).unwrap(),
            ("https://plan.example.com".into(), "abcdefghijklmnopqrstuvwxyz012345".into())
        );
        assert_eq!(open_state(&key, &s, 1000 + 601, false), Err("expired"));
        assert_eq!(open_state(&[6u8; 32], &s, 1000, false), Err("bad state"));
        // A changed target, even with the same MAC, is refused.
        let (body, mac) = s.split_once('.').unwrap();
        let mut v: Value = serde_json::from_slice(&util::b64url_decode(body).unwrap()).unwrap();
        v["u"] = json!("https://evil.example.net");
        let forged = format!("{}.{mac}", util::b64url(v.to_string().as_bytes()));
        assert_eq!(open_state(&key, &forged, 1000, false), Err("bad state"));
        for bad in [
            "http://plan.example.com",
            "https://192.168.1.2",
            "https://teambrew.local",
            "https://localhost:8443",
            "https://user@plan.example.com",
            "https://plan.example.com/x",
            "https://plan.example.com?x=1",
            "http://127.0.0.1:9000",
        ] {
            assert!(check_target(bad, false).is_err(), "{bad}");
        }
        assert!(check_target("http://127.0.0.1:9000", true).is_ok());
        assert!(check_target("https://plan.example.com:8443", false).is_ok());
    }
}
