//! The engine's HTTP endpoints, and its two server-rendered pages.
//!
//! | Method and path | What |
//! |---|---|
//! | GET /.well-known/oauth-protected-resource/mcp (and without /mcp) | protected resource metadata (RFC 9728) |
//! | GET /.well-known/oauth-authorization-server | authorization server metadata (RFC 8414) |
//! | GET /oauth/authorize | the authorization endpoint; hands over to /oauth/consent |
//! | GET /oauth/consent | the consent page (after Teambrew sign-in) |
//! | POST /oauth/consent | the member's answer |
//! | POST /oauth/token | authorization_code and refresh_token grants |
//! | POST /oauth/revoke | token revocation (RFC 7009) |
//!
//! Why two steps for one page: a browser arriving from claude.ai is on a
//! cross-site navigation, so it does not send the SameSite=Strict session
//! cookie. /oauth/authorize therefore checks only the request's shape and,
//! unless the cookie came anyway, answers with a small page of our own that
//! continues to /oauth/consent; that navigation starts on this site, so
//! the cookie comes with it. The consent page asks the sign-in hook who the
//! member is, and only then fetches the client's metadata document, so a
//! signed-out visitor can never make the server fetch anything.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use super::config::{Level, parse_scope};
use super::engine::OAuthEngine;
use super::hooks::{Member, Session};
use super::secrets::{self, ACCESS_PREFIX, CODE_PREFIX, REFRESH_PREFIX, REQUEST_PREFIX};
use super::service::{self, CodeExchange, Exchange, NewRequest, RefreshExchange, TokenHashes};
use super::url::{Host, WebUrl, check_client_id, check_redirect_uri, redirect_matches};
use crate::service::{Actor, Service, Via};

/// The engine's routes, with full paths, for any router state: the engine
/// is their own state. Not merged into `features::routes()`; a server
/// merges them when it runs the engine (docs/OAUTH.md, "Hooks").
pub fn routes<S: Clone + Send + Sync + 'static>(engine: Arc<OAuthEngine>) -> Router<S> {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(resource_metadata))
        .route("/.well-known/oauth-protected-resource/mcp", get(resource_metadata))
        .route("/.well-known/oauth-authorization-server", get(server_metadata))
        .route("/oauth/authorize", get(authorize))
        .route("/oauth/consent", get(consent).post(decide))
        .route("/oauth/token", post(token))
        .route("/oauth/revoke", post(revoke))
        .with_state(engine)
}

/// The engine's paths, which a server's own guard must let through without
/// a session or token, and without its CSRF check: the metadata and the
/// token and revocation endpoints are called by the client's backend, and
/// the consent pages do their own session check (through the sign-in
/// hook), their own Origin check and their own single-use form id.
pub fn is_open_on_server(method: &Method, path: &str) -> bool {
    match path {
        "/.well-known/oauth-protected-resource"
        | "/.well-known/oauth-protected-resource/mcp"
        | "/.well-known/oauth-authorization-server"
        | "/oauth/authorize" => method == Method::GET || method == Method::HEAD,
        "/oauth/consent" => method == Method::GET || method == Method::HEAD || method == Method::POST,
        "/oauth/token" | "/oauth/revoke" => method == Method::POST,
        _ => false,
    }
}

/// What an answer of /oauth/token or /oauth/revoke says about the code or
/// token that came, for the server's failed-token limits (plan, section
/// 10). Set on the response's extensions: `Passed` when it was a live one
/// of ours, `Failed` when it was not (an unknown, used, expired or revoked
/// code or token, or one of another client). Answers about the request's
/// shape carry neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialCheck {
    Passed,
    Failed,
}

fn marked(mut r: Response, c: CredentialCheck) -> Response {
    r.extensions_mut().insert(c);
    r
}

/// The longest query or form body read.
const MAX_PARAMS: usize = 8 * 1024;
/// The longest state echoed back to the client.
const MAX_STATE: usize = 2048;

// ---------------------------------------------------------------- helpers

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode(s: &str) -> Result<String, String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                let hi = b.get(i + 1).copied().and_then(hex_val);
                let lo = b.get(i + 2).copied().and_then(hex_val);
                match (hi, lo) {
                    (Some(h), Some(l)) => out.push(h * 16 + l),
                    _ => return Err("a parameter has a broken %-escape".into()),
                }
                i += 3;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| "a parameter is not UTF-8".into())
}

/// Reads `a=b&c=d` (a query or a form body). A parameter given twice is an
/// error (RFC 6749, 3.1); empty values count as absent.
fn parse_params(raw: &str) -> Result<HashMap<String, String>, String> {
    if raw.len() > MAX_PARAMS {
        return Err("the request is too long".into());
    }
    let mut out = HashMap::new();
    for pair in raw.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let k = decode(k)?;
        let v = decode(v)?;
        if out.contains_key(&k) {
            return Err(format!("the parameter {} is given twice", k.chars().take(40).collect::<String>()));
        }
        if !v.is_empty() {
            out.insert(k, v);
        }
    }
    Ok(out)
}

/// Percent-encodes everything but unreserved characters.
fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `base` with parameters added to its query.
fn with_params(base: &str, params: &[(&str, &str)]) -> String {
    let sep = if base.contains('?') { '&' } else { '?' };
    let q: Vec<String> = params.iter().map(|(k, v)| format!("{k}={}", pct(v))).collect();
    format!("{base}{sep}{}", q.join("&"))
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn is_form(headers: &HeaderMap) -> bool {
    headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| {
        v.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case("application/x-www-form-urlencoded")
    })
}

fn see_other(location: &str) -> Response {
    let mut r = StatusCode::SEE_OTHER.into_response();
    if let Ok(v) = HeaderValue::from_str(location) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.headers_mut().insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    r
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> crate::Result<T> + Send + 'static) -> crate::Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| crate::Error::Refused(format!("worker failed: {e}")))?
}

async fn session_of(engine: &Arc<OAuthEngine>, svc: &Arc<Service>, headers: &HeaderMap) -> crate::Result<Session> {
    let (e, s, h) = (engine.clone(), svc.clone(), headers.clone());
    blocking(move || e.gate.session(&s, &h)).await
}

// ------------------------------------------------------------------ pages

const STYLE: &str = "body{font:15px/1.5 system-ui,sans-serif;color:#1d1b19;background:#f6f3ee;margin:0}\
main{max-width:30rem;margin:3rem auto;padding:1.5rem 1.75rem;background:#fff;border:1px solid #e2ddd5;border-radius:10px}\
h1{font-size:1.25rem;margin:0 0 .75rem}p{margin:.6rem 0}.who{color:#5c5650;font-size:.9rem}\
.warn{background:#fff4e0;border:1px solid #f0c97a;padding:.6rem .75rem;border-radius:6px}\
.small{color:#5c5650;font-size:.85rem}label{display:block;margin:.9rem 0}\
.row{display:flex;gap:.75rem;margin-top:1.25rem}button{font:inherit;padding:.5rem 1.1rem;border-radius:6px;border:1px solid #bdb5aa;background:#fff;cursor:pointer}\
button.go{background:#23756b;border-color:#23756b;color:#fff}code{font-size:.9em}";

/// The referrer policy of our pages. Not no-referrer: under it browsers
/// send `Origin: null` even with a POST to the page's own origin (Fetch,
/// "append a request Origin header"), and the consent answer could not
/// show where it came from. same-origin sends nothing to any other site,
/// and the redirect to the client carries no-referrer itself.
const REFERRER_POLICY: &str = "same-origin";

/// A page of ours, with the headers every one gets: no framing, no
/// caching, no referrer to any other site, nothing loaded from anywhere.
/// `form_to` is a CSP source for the redirect URI ([`form_action_source`]),
/// added to form-action because browsers apply form-action to the
/// redirect that follows the consent form.
fn page(status: StatusCode, title: &str, body: &str, form_to: Option<&str>) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <meta name=\"referrer\" content=\"{REFERRER_POLICY}\"><title>{}</title><style>{STYLE}</style></head><body><main>{body}</main></body></html>",
        esc(title)
    );
    let csp = match form_to {
        Some(source) => format!(
            "default-src 'none'; style-src 'unsafe-inline'; form-action 'self' {source}; frame-ancestors 'none'; base-uri 'none'"
        ),
        None => {
            "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"
                .into()
        }
    };
    let mut r = (status, html).into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    if let Ok(v) = HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static(REFERRER_POLICY));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    r
}

/// The form-action source that lets the browser follow the consent form's
/// redirect to `redirect`: its origin, except for an IPv6 address. CSP's
/// host-source grammar cannot name one, and browsers drop
/// `http://[::1]:5555` as an invalid source, which would block the
/// redirect; so for an IPv6 literal (in practice a native app's
/// `http://[::1]` loopback redirect) the scheme alone is named.
fn form_action_source(redirect: &WebUrl) -> String {
    match redirect.host() {
        Host::V6(_) if redirect.is_https() => "https:".into(),
        Host::V6(_) => "http:".into(),
        _ => redirect.origin(),
    }
}

/// An error shown to the person, never sent to the client: used while the
/// redirect URI is not yet known to be the client's (OAuth 2.1, 4.1.2.1).
fn error_page(status: StatusCode, msg: &str) -> Response {
    page(
        status,
        "Teambrew could not connect this app",
        &format!(
            "<h1>Teambrew could not connect this app</h1><p>{}</p><p class=\"small\">Close this page and start again from the app.</p>",
            esc(msg)
        ),
        None,
    )
}

/// An error sent back to the client, on its redirect URI.
fn back_to_client(redirect: &str, issuer: &str, state: Option<&str>, error: &str, description: &str) -> Response {
    let mut p = vec![("error", error), ("error_description", description)];
    if let Some(s) = state {
        p.push(("state", s));
    }
    p.push(("iss", issuer));
    see_other(&with_params(redirect, &p))
}

// -------------------------------------------------------------- discovery

fn json_open(v: Value) -> Response {
    let mut r = axum::Json(v).into_response();
    let h = r.headers_mut();
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=300"));
    r
}

async fn resource_metadata(State(e): State<Arc<OAuthEngine>>) -> Response {
    json_open(e.protected_resource_metadata())
}

async fn server_metadata(State(e): State<Arc<OAuthEngine>>) -> Response {
    json_open(e.authorization_server_metadata())
}

// ------------------------------------------------------- authorize, consent

async fn authorize(State(e): State<Arc<OAuthEngine>>, headers: HeaderMap, RawQuery(q): RawQuery) -> Response {
    show(e, headers, q.unwrap_or_default(), true).await
}

async fn consent(State(e): State<Arc<OAuthEngine>>, headers: HeaderMap, RawQuery(q): RawQuery) -> Response {
    show(e, headers, q.unwrap_or_default(), false).await
}

/// The page that hands a cross-site arrival over to /oauth/consent.
fn hand_over(raw: &str) -> Response {
    let next = format!("/oauth/consent?{raw}");
    let body =
        format!("<h1>Continuing to Teambrew</h1><p><a href=\"{0}\">Continue</a> if nothing happens.</p>", esc(&next));
    let mut r = page(StatusCode::OK, "Teambrew", &body, None);
    if let Ok(v) = HeaderValue::from_str(&format!("0;url={next}")) {
        r.headers_mut().insert(header::REFRESH, v);
    }
    r
}

async fn show(e: Arc<OAuthEngine>, headers: HeaderMap, raw: String, first_hop: bool) -> Response {
    let cfg = e.config().clone();
    if raw.len() > MAX_PARAMS || !raw.bytes().all(|b| b.is_ascii_graphic()) {
        return error_page(StatusCode::BAD_REQUEST, "The link that brought you here is malformed.");
    }
    let p = match parse_params(&raw) {
        Ok(p) => p,
        Err(m) => {
            return error_page(StatusCode::BAD_REQUEST, &format!("The link that brought you here is malformed: {m}."));
        }
    };
    let Some(client_id) = p.get("client_id") else {
        return error_page(StatusCode::BAD_REQUEST, "The app did not say who it is (no client_id).");
    };
    let client_url = match check_client_id(client_id) {
        Ok(u) => u,
        Err(m) => return error_page(StatusCode::BAD_REQUEST, &format!("The app's client_id is not usable: {m}.")),
    };
    let Some(redirect_raw) = p.get("redirect_uri") else {
        return error_page(StatusCode::BAD_REQUEST, "The app did not say where to send you back (no redirect_uri).");
    };
    let redirect = match check_redirect_uri(redirect_raw) {
        Ok(u) => u,
        Err(m) => return error_page(StatusCode::BAD_REQUEST, &format!("The app's redirect_uri is not usable: {m}.")),
    };
    let Some(svc) = e.service() else {
        return error_page(StatusCode::SERVICE_UNAVAILABLE, "This Teambrew server is being restored. Try again later.");
    };
    let member = match session_of(&e, &svc, &headers).await {
        Ok(Session::SignedIn(m)) => m,
        Ok(_) if first_hop => return hand_over(&raw),
        Ok(_) => return see_other(&e.gate.sign_in_url(&format!("/oauth/consent?{raw}"))),
        Err(err) => {
            eprintln!("teambrew: oauth: session check failed: {err}");
            return error_page(StatusCode::INTERNAL_SERVER_ERROR, "Teambrew could not check your sign-in.");
        }
    };
    let meta = match e.client(&client_url).await {
        Ok(m) => m,
        Err(m) => return error_page(StatusCode::BAD_REQUEST, &m),
    };
    if !meta.redirect_uris.iter().any(|r| redirect_matches(r, &redirect)) {
        return error_page(
            StatusCode::BAD_REQUEST,
            &format!(
                "The app asked to send you back to {}, which is not one of its own addresses.",
                redirect.host_text()
            ),
        );
    }
    if cfg.same_origin_redirects && !redirect.is_loopback_http() && redirect.origin() != meta.client_origin {
        return error_page(
            StatusCode::BAD_REQUEST,
            &format!(
                "The app at {} asked to send you back to another site ({}).",
                meta.client_host,
                redirect.host_text()
            ),
        );
    }
    // From here on the redirect URI is the client's own: errors go back to it.
    let state = p.get("state").cloned();
    if state.as_ref().is_some_and(|s| s.len() > MAX_STATE || s.chars().any(char::is_control)) {
        return error_page(StatusCode::BAD_REQUEST, "The app's state parameter is too long or malformed.");
    }
    let back = |err: &str, desc: &str| back_to_client(redirect.as_str(), &cfg.issuer, state.as_deref(), err, desc);
    if p.get("response_type").map(String::as_str) != Some("code") {
        return back("unsupported_response_type", "Only response_type=code is supported.");
    }
    match p.get("code_challenge_method").map(String::as_str) {
        Some("S256") => {}
        None => {
            return back("invalid_request", "PKCE is required: send code_challenge with code_challenge_method=S256.");
        }
        Some(_) => return back("invalid_request", "Only the S256 code_challenge_method is supported."),
    }
    let challenge = match p.get("code_challenge") {
        Some(c) if secrets::valid_challenge(c) => c.clone(),
        _ => return back("invalid_request", "code_challenge must be 43 base64url characters (S256)."),
    };
    let level = match parse_scope(p.get("scope").map(String::as_str)) {
        Ok(l) => l,
        Err(m) => return back("invalid_scope", &m),
    };
    match p.get("resource") {
        None => {}
        Some(r) if cfg.is_our_resource(r) => {}
        Some(_) => return back("invalid_target", "The resource is not this server's /mcp."),
    }
    let request_secret = secrets::new_secret(REQUEST_PREFIX);
    let req = NewRequest {
        user_id: member.user_id.clone(),
        client_id: meta.client_id.clone(),
        client_name: meta.display_name(),
        redirect_uri: redirect.as_str().to_string(),
        code_challenge: challenge,
        level,
        resource: cfg.mcp_url.clone(),
        state,
    };
    let (svc2, hash, ttl) = (svc.clone(), secrets::hash(&request_secret), cfg.request_ttl);
    let actor = Actor { user_id: Some(member.user_id.clone()), via: Via::Web, agent: None };
    let saved = blocking(move || {
        svc2.command(&actor, None, |w| service::save_request(w, &req, &hash, ttl))?;
        svc2.store().read(|c| Ok(c.query_row("SELECT name FROM workspace LIMIT 1", [], |r| r.get::<_, String>(0)).ok()))
    })
    .await;
    let workspace = match saved {
        Ok(ws) => ws,
        Err(crate::Error::Refused(m)) => return error_page(StatusCode::FORBIDDEN, &m),
        Err(err) => {
            eprintln!("teambrew: oauth: could not save a consent request: {err}");
            return error_page(StatusCode::INTERNAL_SERVER_ERROR, "Teambrew could not show the consent page.");
        }
    };
    consent_page(
        cfg.host(),
        workspace.as_deref(),
        &member,
        &meta.client_name,
        &meta.client_host,
        &redirect,
        level,
        &request_secret,
    )
}

#[allow(clippy::too_many_arguments)]
fn consent_page(
    server_host: &str,
    workspace: Option<&str>,
    member: &Member,
    client_name: &Option<String>,
    client_host: &str,
    redirect: &WebUrl,
    level: Level,
    request_secret: &str,
) -> Response {
    let app = match client_name {
        Some(n) => format!("<b>{}</b> from <b>{}</b>", esc(n), esc(client_host)),
        None => format!("An app at <b>{}</b>", esc(client_host)),
    };
    let ws = workspace.map(|w| format!(" ({})", esc(w))).unwrap_or_default();
    let back = if redirect.is_loopback_http() {
        format!(
            "<p class=\"warn\">This sends you back to a program on this computer (<code>{}:{}</code>), not to a website. \
             Allow it only if you just started this from Claude Code or another app on this computer: \
             any program here could have asked.</p>",
            esc(&redirect.host_text()),
            redirect.effective_port()
        )
    } else {
        format!("<p>When you answer, your browser goes back to <b>{}</b>.</p>", esc(&redirect.host_text()))
    };
    let access = match level {
        Level::ReadWrite => {
            "<label><input type=\"checkbox\" name=\"write\" value=\"yes\" checked> Also let it make changes: \
             create, edit and move tasks. Leave this off to let it read only.</label>"
                .to_string()
        }
        Level::Read => "<p>It asks to read your plan only.</p>".to_string(),
    };
    let body = format!(
        "<h1>Connect {app_title} to Teambrew?</h1>\
         <p class=\"who\">Signed in as <b>{name}</b> on <b>{server}</b>{ws}</p>\
         <p>{app} asks to use your Teambrew plan as you. What it changes is logged under your name, marked as made by AI, and can be undone from History.</p>\
         {back}\
         <form method=\"post\" action=\"/oauth/consent\">\
         <input type=\"hidden\" name=\"request\" value=\"{secret}\">{access}\
         <div class=\"row\"><button class=\"go\" type=\"submit\" name=\"decision\" value=\"allow\">Allow</button>\
         <button type=\"submit\" name=\"decision\" value=\"deny\">Deny</button></div></form>\
         <p class=\"small\">Only you are connected: other members connect their own. You can disconnect it at any time under Connect Claude in Settings. Never allow an app you did not just start yourself.</p>",
        app_title = esc(client_host),
        name = esc(&member.name),
        server = esc(server_host),
        secret = esc(request_secret),
    );
    page(StatusCode::OK, "Connect an app to Teambrew", &body, Some(&form_action_source(redirect)))
}

/// Does this POST come from one of our own pages? Browsers send Origin on
/// every POST, and it must be this server. `Origin: null` is what a browser
/// sends from a page under a no-referrer policy (ours, if a browser or an
/// extension forces one), from a sandboxed frame or from a data: URL; it
/// passes only with `Sec-Fetch-Site: same-origin`, which a browser sends
/// only for a request started by a page of this origin, and which no page
/// can set. With no Origin at all, Sec-Fetch-Site decides alone.
fn same_origin(headers: &HeaderMap, issuer: &str) -> bool {
    let fetch_site_same = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) == Some("same-origin");
    match headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        Some("null") => fetch_site_same,
        Some(o) => o.eq_ignore_ascii_case(issuer),
        None => fetch_site_same,
    }
}

async fn decide(State(e): State<Arc<OAuthEngine>>, headers: HeaderMap, body: Bytes) -> Response {
    let cfg = e.config().clone();
    if !same_origin(&headers, &cfg.issuer) {
        return error_page(StatusCode::FORBIDDEN, "This answer did not come from Teambrew's own page.");
    }
    if !is_form(&headers) {
        return error_page(StatusCode::BAD_REQUEST, "The answer was not a form.");
    }
    let p = match std::str::from_utf8(&body).map_err(|_| "not UTF-8".to_string()).and_then(parse_params) {
        Ok(p) => p,
        Err(m) => return error_page(StatusCode::BAD_REQUEST, &format!("The answer is malformed: {m}.")),
    };
    let request = match p.get("request") {
        Some(r) if secrets::well_formed(r, REQUEST_PREFIX) => r.clone(),
        _ => return error_page(StatusCode::BAD_REQUEST, "The answer is missing its page id."),
    };
    let allow = match p.get("decision").map(String::as_str) {
        Some("allow") => true,
        Some("deny") => false,
        _ => return error_page(StatusCode::BAD_REQUEST, "The answer is neither Allow nor Deny."),
    };
    let wants_write = p.get("write").map(String::as_str) == Some("yes");
    let Some(svc) = e.service() else {
        return error_page(StatusCode::SERVICE_UNAVAILABLE, "This Teambrew server is being restored. Try again later.");
    };
    let member = match session_of(&e, &svc, &headers).await {
        Ok(Session::SignedIn(m)) => m,
        Ok(_) => {
            return error_page(
                StatusCode::UNAUTHORIZED,
                "You are no longer signed in. Sign in, then start again from the app.",
            );
        }
        Err(err) => {
            eprintln!("teambrew: oauth: session check failed: {err}");
            return error_page(StatusCode::INTERNAL_SERVER_ERROR, "Teambrew could not check your sign-in.");
        }
    };
    let code = secrets::new_secret(CODE_PREFIX);
    let (req_hash, code_hash, ttl) = (secrets::hash(&request), secrets::hash(&code), cfg.code_ttl);
    let actor = Actor { user_id: Some(member.user_id.clone()), via: Via::Web, agent: None };
    let uid = member.user_id.clone();
    let taken = blocking(move || {
        svc.command(&actor, None, move |w| {
            let Some(req) = service::take_request(w, &req_hash, &uid)? else {
                return Ok(None);
            };
            let asked = Level::from_scope(&req.scope).unwrap_or(Level::Read);
            let level = if allow && asked == Level::ReadWrite && wants_write { Level::ReadWrite } else { Level::Read };
            if allow {
                service::save_code(w, &req, level, &code_hash, ttl)?;
            }
            Ok(Some(req))
        })
    })
    .await;
    let req = match taken {
        Ok(Some(r)) => r,
        Ok(None) => {
            return error_page(
                StatusCode::BAD_REQUEST,
                "This page has expired or was already answered. Start again from the app.",
            );
        }
        Err(err) => {
            eprintln!("teambrew: oauth: could not record an answer: {err}");
            return error_page(StatusCode::INTERNAL_SERVER_ERROR, "Teambrew could not record your answer.");
        }
    };
    if !allow {
        return back_to_client(
            &req.redirect_uri,
            &cfg.issuer,
            req.state.as_deref(),
            "access_denied",
            "The member did not allow it.",
        );
    }
    let mut params = vec![("code", code.as_str())];
    if let Some(s) = req.state.as_deref() {
        params.push(("state", s));
    }
    params.push(("iss", &cfg.issuer));
    see_other(&with_params(&req.redirect_uri, &params))
}

// ------------------------------------------------------------ token, revoke

/// An OAuth error from the token or revocation endpoint (RFC 6749, 5.2).
fn token_error(status: StatusCode, error: &str, description: &str) -> Response {
    let r = token_json(status, json!({ "error": error, "error_description": description }));
    if error == "invalid_grant" { marked(r, CredentialCheck::Failed) } else { r }
}

fn token_json(status: StatusCode, v: Value) -> Response {
    let mut r = (status, axum::Json(v)).into_response();
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    r
}

fn form_params(headers: &HeaderMap, body: &Bytes) -> Result<HashMap<String, String>, Response> {
    if !is_form(headers) {
        return Err(token_error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Send the request as application/x-www-form-urlencoded.",
        ));
    }
    std::str::from_utf8(body)
        .map_err(|_| "the body is not UTF-8".to_string())
        .and_then(parse_params)
        .map_err(|m| token_error(StatusCode::BAD_REQUEST, "invalid_request", &m))
}

async fn token(State(e): State<Arc<OAuthEngine>>, headers: HeaderMap, body: Bytes) -> Response {
    let p = match form_params(&headers, &body) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let cfg = e.config().clone();
    let need = |k: &str| {
        p.get(k)
            .cloned()
            .ok_or_else(|| token_error(StatusCode::BAD_REQUEST, "invalid_request", &format!("{k} is required.")))
    };
    let access = secrets::new_secret(ACCESS_PREFIX);
    let refresh = secrets::new_secret(REFRESH_PREFIX);
    let hashes = TokenHashes { access: secrets::hash(&access), refresh: secrets::hash(&refresh) };
    let Some(svc) = e.service() else {
        return token_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "temporarily_unavailable",
            "The server is being restored.",
        );
    };
    let link = e.link.clone();
    // The client's backend calls this; the member's consent is what the
    // grant records (the actor is set from the code inside the command).
    let actor = Actor { user_id: None, via: Via::Api, agent: None };
    let outcome = match p.get("grant_type").map(String::as_str) {
        Some("authorization_code") => {
            let (code, client_id, redirect_uri, verifier) =
                match (need("code"), need("client_id"), need("redirect_uri"), need("code_verifier")) {
                    (Ok(a), Ok(b), Ok(c), Ok(d)) => (a, b, c, d),
                    (Err(r), ..) | (_, Err(r), ..) | (_, _, Err(r), _) | (.., Err(r)) => return r,
                };
            if !secrets::well_formed(&code, CODE_PREFIX) {
                return token_error(StatusCode::BAD_REQUEST, "invalid_grant", "The authorization code is not valid.");
            }
            if !secrets::valid_verifier(&verifier) {
                return token_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "code_verifier must be 43 to 128 unreserved characters.",
                );
            }
            let x = CodeExchange {
                code_hash: secrets::hash(&code),
                client_id,
                redirect_uri,
                code_verifier: verifier,
                resource: p.get("resource").cloned(),
            };
            blocking(move || svc.command(&actor, None, |w| service::redeem_code(w, link.as_ref(), &cfg, &x, &hashes)))
                .await
        }
        Some("refresh_token") => {
            let rt = match need("refresh_token") {
                Ok(t) => t,
                Err(r) => return r,
            };
            if !secrets::well_formed(&rt, REFRESH_PREFIX) {
                return token_error(StatusCode::BAD_REQUEST, "invalid_grant", "The refresh token is not valid.");
            }
            let x = RefreshExchange {
                refresh_hash: secrets::hash(&rt),
                client_id: p.get("client_id").cloned(),
                scope: p.get("scope").cloned(),
                resource: p.get("resource").cloned(),
            };
            blocking(move || svc.command(&actor, None, |w| service::refresh(w, link.as_ref(), &cfg, &x, &hashes))).await
        }
        Some(_) => {
            return token_error(
                StatusCode::BAD_REQUEST,
                "unsupported_grant_type",
                "Only authorization_code and refresh_token are supported.",
            );
        }
        None => return token_error(StatusCode::BAD_REQUEST, "invalid_request", "grant_type is required."),
    };
    match outcome {
        Ok(Exchange::Issued { scope, .. }) => marked(
            token_json(
                StatusCode::OK,
                json!({
                    "access_token": access,
                    "token_type": "Bearer",
                    "expires_in": e.config().access_ttl.as_secs(),
                    "refresh_token": refresh,
                    "scope": scope,
                }),
            ),
            CredentialCheck::Passed,
        ),
        Ok(Exchange::Refused { error, description }) => token_error(StatusCode::BAD_REQUEST, &error, &description),
        Err(err) => {
            eprintln!("teambrew: oauth: token request failed: {err}");
            token_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "The server could not complete the request.")
        }
    }
}

async fn revoke(State(e): State<Arc<OAuthEngine>>, headers: HeaderMap, body: Bytes) -> Response {
    let p = match form_params(&headers, &body) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let Some(tok) = p.get("token").cloned() else {
        return token_error(StatusCode::BAD_REQUEST, "invalid_request", "token is required.");
    };
    // RFC 7009, 2.2: an unknown or malformed token is answered with 200 too.
    if !(secrets::well_formed(&tok, ACCESS_PREFIX) || secrets::well_formed(&tok, REFRESH_PREFIX)) {
        return marked(token_json(StatusCode::OK, json!({})), CredentialCheck::Failed);
    }
    let Some(svc) = e.service() else {
        return token_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "temporarily_unavailable",
            "The server is being restored.",
        );
    };
    let link = e.link.clone();
    let client_id = p.get("client_id").cloned();
    let actor = Actor { user_id: None, via: Via::Api, agent: None };
    let hash = secrets::hash(&tok);
    match blocking(move || {
        svc.command(&actor, None, |w| service::revoke_by_token(w, link.as_ref(), &hash, client_id.as_deref()))
    })
    .await
    {
        Ok(found) => marked(
            token_json(StatusCode::OK, json!({})),
            if found { CredentialCheck::Passed } else { CredentialCheck::Failed },
        ),
        Err(err) => {
            eprintln!("teambrew: oauth: revocation failed: {err}");
            token_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "The server could not complete the request.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params() {
        let p = parse_params("a=1&b=x%20y+z&c=&d").unwrap();
        assert_eq!(p.get("a").unwrap(), "1");
        assert_eq!(p.get("b").unwrap(), "x y z");
        assert!(!p.contains_key("c") && !p.contains_key("d"));
        assert!(parse_params("a=1&a=2").is_err());
        assert!(parse_params("a=%zz").is_err());
        assert!(parse_params("a=%ff").is_err());
        assert_eq!(pct("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
        assert_eq!(with_params("https://x/cb", &[("code", "c"), ("state", "s t")]), "https://x/cb?code=c&state=s%20t");
        assert_eq!(with_params("https://x/cb?k=v", &[("code", "c")]), "https://x/cb?k=v&code=c");
        assert_eq!(esc("<a href=\"x\">'&'</a>"), "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;");
    }

    #[test]
    fn open_paths() {
        assert!(is_open_on_server(&Method::POST, "/oauth/token"));
        assert!(!is_open_on_server(&Method::GET, "/oauth/token"));
        assert!(is_open_on_server(&Method::GET, "/.well-known/oauth-authorization-server"));
        assert!(!is_open_on_server(&Method::GET, "/mcp"));
    }
}
