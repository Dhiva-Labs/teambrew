//! Who a request on a team server acts as: the session cookie, checked
//! against the database on every request (so a disable or a sign-out from
//! the shell takes effect at once), and the cookie itself.

use std::sync::Arc;

use axum::Json;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use rusqlite::Connection;
use serde_json::json;

use super::config::ServerConfig;
use super::crypto;
use super::roles::{Principal, WsRole};
use super::store::{self, SessionRow};
use crate::api::App;
use crate::error::Result;
use crate::service::{Actor, Via};

/// A session lasts at most this long (absolute expiry).
pub const SESSION_DAYS: i64 = 30;
/// A session unused this long has ended (idle expiry).
pub const IDLE_DAYS: i64 = 14;
/// A sign-in waiting for its second factor lasts this long.
pub const TWO_FACTOR_MINUTES: i64 = 10;
/// Invite links last about a week (plan, section 8).
pub const INVITE_DAYS: i64 = 7;
/// Reset links are short-lived.
pub const RESET_HOURS: i64 = 72;

pub fn iso(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn parse_iso(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc))
}

pub fn session_expiry(now: DateTime<Utc>) -> String {
    iso(now + Duration::days(SESSION_DAYS))
}

/// The cookie's name: `__Host-` on https, so no subdomain can set it.
pub fn cookie_name(cfg: &ServerConfig) -> &'static str {
    if cfg.https { "__Host-teambrew" } else { "teambrew" }
}

pub fn set_cookie(cfg: &ServerConfig, token: &str, max_age_secs: i64) -> String {
    format!(
        "{}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age_secs}{}",
        cookie_name(cfg),
        if cfg.https { "; Secure" } else { "" }
    )
}

pub fn clear_cookie(cfg: &ServerConfig) -> String {
    format!(
        "{}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{}",
        cookie_name(cfg),
        if cfg.https { "; Secure" } else { "" }
    )
}

/// The session token from the Cookie header, if any.
pub fn cookie_token(cfg: &ServerConfig, headers: &HeaderMap) -> Option<String> {
    let name = cookie_name(cfg);
    headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k == name && crypto::token_shape_ok(v)).then(|| v.to_string())
    })
}

/// A short, readable device name from the User-Agent.
pub fn device_name(headers: &HeaderMap) -> String {
    let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    let browser = if ua.contains("Edg/") {
        "Edge"
    } else if ua.contains("Firefox/") {
        "Firefox"
    } else if ua.contains("Chrome/") || ua.contains("Chromium/") {
        "Chrome"
    } else if ua.contains("Safari/") {
        "Safari"
    } else if ua.starts_with("curl/") {
        "curl"
    } else {
        "A browser"
    };
    let os = if ua.contains("Android") {
        "Android"
    } else if ua.contains("iPhone") || ua.contains("iPad") {
        "iOS"
    } else if ua.contains("Windows") {
        "Windows"
    } else if ua.contains("Mac OS X") || ua.contains("Macintosh") {
        "macOS"
    } else if ua.contains("Linux") || ua.contains("X11") {
        "Linux"
    } else {
        ""
    };
    if os.is_empty() { browser.to_string() } else { format!("{browser} on {os}") }
}

/// What a session cookie stands for, checked now.
pub enum Found {
    Full(Principal, SessionRow),
    /// Signed in with a password, waiting for the second factor.
    TwoFactor(SessionRow),
    None,
}

/// Looks the token up and checks expiry and the person's access.
pub fn lookup(c: &Connection, token: &str, now: DateTime<Utc>) -> Result<Found> {
    let Some(s) = store::session_by_hash(c, &crypto::sha256_hex(token))? else { return Ok(Found::None) };
    let expired = parse_iso(&s.expires_at).is_none_or(|t| t <= now)
        || (s.stage == "full" && parse_iso(&s.last_seen_at).is_none_or(|t| t <= now - Duration::days(IDLE_DAYS)));
    if expired {
        return Ok(Found::None);
    }
    let Some(acct) = store::account(c, &s.user_id)? else { return Ok(Found::None) };
    if acct.disabled || acct.deleted || !acct.can_sign_in {
        return Ok(Found::None);
    }
    let Some(role) = WsRole::parse(&acct.role) else { return Ok(Found::None) };
    Ok(match s.stage.as_str() {
        "full" => Found::Full(Principal { user_id: acct.id, name: acct.name, role, session_id: Some(s.id.clone()) }, s),
        "two_factor" => Found::TwoFactor(s),
        _ => Found::None,
    })
}

/// A request the guard let in on an API token rather than a session: the
/// token's actor (via `api`, with the token's name as its agent), so its
/// changes are logged as the token's.
#[derive(Clone, Debug)]
pub struct ViaToken(pub Actor);

/// The actor a server request acts as, from the session (or API token) the
/// guard found; 401 when it has none. Called by `api::actor::CurrentActor`.
pub async fn actor_from_parts(_app: &Arc<App>, parts: &mut Parts) -> Result<Actor, Response> {
    if let Some(ViaToken(a)) = parts.extensions.get::<ViaToken>() {
        return Ok(a.clone());
    }
    match parts.extensions.get::<Principal>() {
        Some(p) => Ok(Actor { user_id: Some(p.user_id.clone()), via: Via::Web, agent: None }),
        None => Err((StatusCode::UNAUTHORIZED, Json(json!({ "error": "Sign in first." }))).into_response()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_are_strict_and_secure_on_https() {
        let https = ServerConfig::from_input(&super::super::config::Input {
            public_url: Some("https://plan.example.com"),
            bind: None,
            trusted_proxies: None,
            allow_insecure_http: false,
            backup_hour: None,
        })
        .unwrap();
        let c = set_cookie(&https, "abc", 60);
        assert!(c.starts_with("__Host-teambrew=abc; Path=/; HttpOnly; SameSite=Strict"));
        assert!(c.ends_with("; Secure"));
        let http = ServerConfig::loopback(8080);
        assert!(!set_cookie(&http, "abc", 60).contains("Secure"));
        let mut h = HeaderMap::new();
        let t = crypto::new_token();
        h.insert(header::COOKIE, format!("other=1; teambrew={t}").parse().unwrap());
        assert_eq!(cookie_token(&http, &h), Some(t));
        assert_eq!(cookie_token(&https, &h), None);
    }
}
