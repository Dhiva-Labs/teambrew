//! What a team server lets in (plan, D7 and section 10):
//! - Host must be the public address's (no DNS rebinding); /healthz answers
//!   any Host, so container health checks work
//! - Origin, when sent, must be the public origin; a state-changing request
//!   that carries the session cookie must send it (the CSRF guard, with
//!   SameSite=Strict cookies). A cross-site request is refused unless it is
//!   a top-level read (a GET navigation): an invite link clicked in webmail,
//!   or the Google callback, arrives cross-site, and without the cookie
//! - the desktop launch secret is refused outright
//! - with no owner yet, every API route except setup's answers "setup
//!   required"
//! - every route but the open ones needs a session, checked against the
//!   database; then the role check in `roles::authorize`
//! - every answer carries the security headers, and HSTS on https

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde_json::{Value, json};

use super::auth::{self, Found};
use super::config::client_ip;
use super::roles::{self, Principal, WsRole};
use super::{Runtime, Seen, store};
use crate::api::App;
use crate::api::handlers::blocking;

/// The client's address as the guard found it, for handlers (the limiter,
/// session records).
#[derive(Clone, Copy, Debug)]
pub struct Client {
    pub ip: Option<std::net::IpAddr>,
}

/// Routes that answer without a session on a team server (section 10's
/// open routes): health, the instance, sign-in, the second factor, invite
/// and reset links, and setup's first step. Other slices' open routes
/// (feeds, which carry their own token) come from `features::is_open`.
pub fn open_route(method: &Method, path: &str) -> bool {
    path == "/healthz"
        || (*method == Method::GET && matches!(path, "/api/instance" | "/api/server/status"))
        || (*method == Method::POST
            && matches!(
                path,
                "/api/server/setup/owner"
                    | "/api/server/setup/check-key"
                    | "/api/server/setup/import"
                    | "/api/auth/signin"
                    | "/api/auth/two-factor"
                    | "/api/auth/signout"
                    | "/api/auth/invite/check"
                    | "/api/auth/invite/accept"
                    | "/api/auth/reset/check"
                    | "/api/auth/reset/accept"
            ))
        || crate::features::is_open(method, path)
        || crate::features::calendar::is_open_on_server(method, path)
        || crate::features::oauth::is_open_on_server(method, path)
        || crate::features::sync_s1::server_open(method, path)
}

fn refuse(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

fn header_str<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

fn is_write(m: &Method) -> bool {
    !matches!(*m, Method::GET | Method::HEAD | Method::OPTIONS)
}

pub async fn check(State(app): State<Arc<App>>, req: Request<Body>, next: Next) -> Response {
    let Some(rt) = super::runtime(&app) else {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "The server is not configured.");
    };
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let api = path.starts_with("/api/");
    let mut res = guarded(app, rt.clone(), req, next, &path, &method).await;
    add_security_headers(&rt, res.headers_mut(), api, &path);
    res
}

async fn guarded(
    app: Arc<App>,
    rt: Arc<Runtime>,
    mut req: Request<Body>,
    next: Next,
    path: &str,
    method: &Method,
) -> Response {
    let cfg = &rt.cfg;
    if path == "/healthz" {
        return next.run(req).await;
    }
    let headers = req.headers().clone();
    let host = header_str(&headers, header::HOST.as_str()).unwrap_or("");
    let host_ok = host.eq_ignore_ascii_case(&cfg.authority) || app.slices.lan.allows_host(host);
    if !host_ok {
        return refuse(StatusCode::MISDIRECTED_REQUEST, &format!("This server answers only at {}.", cfg.public_url));
    }
    if headers.contains_key(crate::api::guard::SECRET_HEADER) {
        return refuse(
            StatusCode::BAD_REQUEST,
            "This is a team server; the desktop window's secret is not accepted here.",
        );
    }

    // Who is calling: the peer (from TCP ConnectInfo or the LAN listener's
    // PeerAddr), or the client a trusted proxy names.
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip()).or_else(|| {
        req.extensions().get::<ConnectInfo<crate::features::lan::listener::PeerAddr>>().map(|c| c.0.0.ip())
    });
    let xff = header_str(&headers, "x-forwarded-for");
    let (ip, via_proxy) = client_ip(cfg, peer, xff);
    let seen = Seen {
        at: crate::clock::now(),
        client: ip,
        peer,
        through_trusted_proxy: via_proxy,
        had_forwarded_header: xff.is_some(),
        https_forwarded: header_str(&headers, "x-forwarded-proto").map(str::to_string),
    };
    if let Ok(mut s) = rt.seen.lock() {
        *s = Some(seen.clone());
    }
    // Written down once a minute, so `crewline doctor` can show the real
    // client address from a shell.
    let now_s = Utc::now().timestamp();
    let last = rt.seen_saved_at.load(std::sync::atomic::Ordering::Relaxed);
    if now_s - last >= 60
        && rt
            .seen_saved_at
            .compare_exchange(last, now_s, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed)
            .is_ok()
        && let Some(svc) = app.service()
    {
        let v = serde_json::to_value(&seen).unwrap_or_default();
        tokio::task::spawn_blocking(move || svc.store().write(|tx| store::set_setting(tx, "last_request", &v)));
    }
    req.extensions_mut().insert(Client { ip });
    // The ai slice's failed-token limits count the real caller too.
    if let Some(ip) = ip {
        req.extensions_mut().insert(crate::features::ai::http::ClientAddr(ip));
    }

    // OAuth 2.1 endpoints (M6, docs/OAUTH.md): mounted only on public https.
    // Discovery, token and revocation are called by OAuth clients, and the
    // consent pages check their own session, Origin and single-use request id.
    if crate::features::oauth::engine(&app).is_some() && crate::features::oauth::is_open_on_server(method, path) {
        return next.run(req).await;
    }

    // Cross-site requests and forged origins (the CSRF guard).
    let origin = header_str(&headers, header::ORIGIN.as_str());
    if let Some(o) = origin
        && o != cfg.origin
        && !app.slices.lan.allows_origin(o)
    {
        return refuse(StatusCode::FORBIDDEN, "Wrong Origin.");
    }
    // A link followed from another site (webmail, a chat app) is a GET
    // navigation; the Strict cookie stays behind, so it reaches only what
    // anyone may open. Every other cross-site request is refused.
    let navigation = !is_write(method) && header_str(&headers, "sec-fetch-mode") == Some("navigate");
    if header_str(&headers, "sec-fetch-site") == Some("cross-site") && !navigation {
        return refuse(StatusCode::FORBIDDEN, "Cross-site request.");
    }
    let token = auth::cookie_token(cfg, &headers);
    if is_write(method) && origin.is_none() && token.is_some() {
        return refuse(StatusCode::FORBIDDEN, "Missing Origin.");
    }

    let api = path.starts_with("/api/");
    let open = open_route(method, path);
    if !api && !open {
        // The UI's files: the page itself holds no data.
        // Hook (ai, calendar): `/mcp` and `/feed/...` also arrive here
        // without a session. Their handlers check their own tokens and call
        // `roles::require_*`; `CurrentActor` answers 401 on them.
        return next.run(req).await;
    }

    // Setup mode: nothing but setup until an owner exists.
    let Some(svc) = app.service() else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "The workspace is not open.");
    };
    if !rt.owner_ready_cached() {
        let s2 = svc.clone();
        match blocking(move || s2.store().read(store::owner_ready)).await {
            Ok(true) => rt.mark_owner_ready(),
            Ok(false) if !open => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({ "error": "This server is not set up yet.", "setup_required": true })),
                )
                    .into_response();
            }
            Ok(false) => {}
            Err(_) => return refuse(StatusCode::SERVICE_UNAVAILABLE, "The workspace could not be read."),
        }
    }
    // Step 1's routes close for good once an owner exists.
    if rt.owner_ready_cached() && path == "/api/server/setup/check-key" {
        return refuse(StatusCode::FORBIDDEN, &super::setup_key::Refusal::None.message(true));
    }
    if rt.owner_ready_cached() && matches!(path, "/api/server/setup/owner" | "/api/server/setup/import") {
        return refuse(StatusCode::FORBIDDEN, "This server already has an owner; setup's first step is closed.");
    }
    if open {
        return next.run(req).await;
    }

    // An API token instead of a session (`Authorization: Bearer`, no
    // cookie): the ai slice checks it (an http token of an active person,
    // its limits, read-only and the planning routes it may reach), and it
    // then goes through the same role check as its person.
    if token.is_none() && headers.contains_key(header::AUTHORIZATION) {
        let (parts, body) = req.into_parts();
        let found = crate::features::ai::http::rest_actor(&app, &parts).await;
        req = Request::from_parts(parts, body);
        let actor = match found {
            None => return refuse(StatusCode::UNAUTHORIZED, "Sign in first."),
            Some(Err(r)) => return r,
            Some(Ok(a)) => a,
        };
        let s2 = svc.clone();
        let a2 = actor.clone();
        let principal = match blocking(move || s2.store().read(|c| roles::principal_for(c, &a2))).await {
            Ok(Some(p)) => p,
            Ok(None) => return refuse(StatusCode::UNAUTHORIZED, "Sign in first."),
            Err(_) => return refuse(StatusCode::SERVICE_UNAVAILABLE, "The workspace could not be read."),
        };
        let mut body_project = None;
        if roles::is_move(method, path) {
            let (parts, body) = req.into_parts();
            let bytes = match to_bytes(body, 1 << 20).await {
                Ok(b) => b,
                Err(_) => return refuse(StatusCode::PAYLOAD_TOO_LARGE, "The request is too large."),
            };
            body_project = serde_json::from_slice::<crate::api::handlers::MoveBody>(&bytes).ok().map(|b| b.project_id);
            req = Request::from_parts(parts, Body::from(bytes));
        }
        let s2 = svc.clone();
        let p2 = principal.clone();
        let (m2, path2) = (method.clone(), path.to_string());
        let decision =
            blocking(move || s2.store().read(|c| Ok(roles::authorize(c, &p2, &m2, &path2, body_project.as_deref()))))
                .await;
        match decision {
            Ok(Ok(())) => {}
            Ok(Err(roles::Denied(msg))) => return refuse(StatusCode::FORBIDDEN, &msg),
            Err(_) => return refuse(StatusCode::SERVICE_UNAVAILABLE, "The workspace could not be read."),
        }
        req.extensions_mut().insert(principal.clone());
        req.extensions_mut().insert(auth::ViaToken(actor));
        let res = next.run(req).await;
        return shape_response(&app, &rt, &principal, method, path, res).await;
    }

    // A session, checked against the database now.
    let Some(token) = token else {
        return refuse(StatusCode::UNAUTHORIZED, "Sign in first.");
    };
    let now = Utc::now();
    let s2 = svc.clone();
    let tok = token.clone();
    let found = match blocking(move || s2.store().read(|c| auth::lookup(c, &tok, now))).await {
        Ok(f) => f,
        Err(_) => return refuse(StatusCode::SERVICE_UNAVAILABLE, "The workspace could not be read."),
    };
    let (principal, session) = match found {
        Found::Full(p, s) => (p, s),
        _ => {
            let mut r = refuse(StatusCode::UNAUTHORIZED, "Sign in first.");
            if let Ok(v) = HeaderValue::from_str(&auth::clear_cookie(cfg)) {
                r.headers_mut().insert(header::SET_COOKIE, v);
            }
            return r;
        }
    };
    // Keep the idle clock going, at most once every five minutes.
    if auth::parse_iso(&session.last_seen_at).is_none_or(|t| t < now - chrono::Duration::minutes(5)) {
        let s2 = svc.clone();
        let id = session.id.clone();
        let ipstr = ip.map(|i| i.to_string());
        let at = auth::iso(now);
        let _ = blocking(move || {
            s2.store().write(|tx| {
                tx.execute(
                    "UPDATE session SET last_seen_at = ?2, ip = coalesce(?3, ip) WHERE id = ?1",
                    rusqlite::params![id, at, ipstr],
                )?;
                Ok(())
            })
        })
        .await;
    }

    // A task move names its destination in the body: read it for the check,
    // with the handler's own struct, so a body the handler would accept is
    // never one the check skipped. One that can't be read has no
    // destination, and `authorize` refuses it.
    let mut body_project = None;
    if roles::is_move(method, path) {
        let (parts, body) = req.into_parts();
        let bytes = match to_bytes(body, 1 << 20).await {
            Ok(b) => b,
            Err(_) => return refuse(StatusCode::PAYLOAD_TOO_LARGE, "The request is too large."),
        };
        body_project = serde_json::from_slice::<crate::api::handlers::MoveBody>(&bytes).ok().map(|b| b.project_id);
        req = Request::from_parts(parts, Body::from(bytes));
    }

    let s2 = svc.clone();
    let p2 = principal.clone();
    let m2 = method.clone();
    let path2 = path.to_string();
    let decision =
        blocking(move || s2.store().read(|c| Ok(roles::authorize(c, &p2, &m2, &path2, body_project.as_deref())))).await;
    match decision {
        Ok(Ok(())) => {}
        Ok(Err(roles::Denied(msg))) => return refuse(StatusCode::FORBIDDEN, &msg),
        Err(_) => return refuse(StatusCode::SERVICE_UNAVAILABLE, "The workspace could not be read."),
    }
    req.extensions_mut().insert(principal.clone());
    let res = next.run(req).await;
    shape_response(&app, &rt, &principal, method, path, res).await
}

/// Answers the core's whole-workspace reads as a team server should: the
/// signed-in person as `me`, the server's address as where it is kept, and
/// a guest's project list cut to their projects.
async fn shape_response(
    app: &Arc<App>,
    rt: &Runtime,
    who: &Principal,
    method: &Method,
    path: &str,
    res: Response,
) -> Response {
    let state = *method == Method::GET && path == "/api/state";
    let projects = *method == Method::GET && path == "/api/projects" && who.role == WsRole::Guest;
    if !(state || projects) || !res.status().is_success() {
        return res;
    }
    let Some(svc) = app.service() else { return res };
    let (parts, body) = res.into_parts();
    let Ok(bytes) = to_bytes(body, 64 << 20).await else {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong.");
    };
    let Ok(mut v) = serde_json::from_slice::<Value>(&bytes) else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    let who2 = who.clone();
    let lookups = blocking(move || {
        svc.store().read(|c| Ok((store::account(c, &who2.user_id)?, roles::visible_projects(c, &who2)?)))
    })
    .await;
    let Ok((acct, visible)) = lookups else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "The workspace could not be read.");
    };
    if state {
        if let Some(a) = acct {
            v["me"] = json!({ "id": a.id, "name": a.name, "colour": a.colour, "role": a.role });
        }
        v["kept_on"] = json!(rt.cfg.authority);
        v["storage_warning"] = Value::Null;
        if who.role < WsRole::Admin {
            v["data_dir"] = json!("");
        }
    }
    if projects && let (Some(ids), Some(arr)) = (visible, v.as_array_mut()) {
        arr.retain(|p| p.get("id").and_then(Value::as_str).is_some_and(|id| ids.iter().any(|i| i == id)));
    }
    let mut res = (parts.status, Json(v)).into_response();
    for (k, val) in parts.headers.iter() {
        if k != header::CONTENT_LENGTH {
            res.headers_mut().insert(k.clone(), val.clone());
        }
    }
    res
}

fn add_security_headers(rt: &Runtime, h: &mut HeaderMap, api: bool, path: &str) {
    let set = |h: &mut HeaderMap, k: &'static str, v: &'static str| {
        h.insert(k, HeaderValue::from_static(v));
    };
    let set_default = |h: &mut HeaderMap, k: &'static str, v: &'static str| {
        if !h.contains_key(k) {
            h.insert(k, HeaderValue::from_static(v));
        }
    };
    set_default(h, "content-security-policy", crate::api::guard::CSP);
    set(h, "x-content-type-options", "nosniff");
    set_default(h, "referrer-policy", "no-referrer");
    set(h, "x-frame-options", "DENY");
    set(h, "cross-origin-opener-policy", "same-origin");
    if !path.starts_with("/.well-known/oauth-") {
        set(h, "cross-origin-resource-policy", "same-origin");
    }
    set(h, "permissions-policy", "camera=(), microphone=(), geolocation=(), usb=(), serial=()");
    if rt.cfg.https {
        set(h, "strict-transport-security", "max-age=31536000");
    }
    if api {
        set_default(h, "cache-control", "no-store");
    }
    // Live updates, sync poke and /mcp stream: a proxy must not hold them back.
    if path == "/api/events/live" || path == "/mcp" || path == "/api/sync/v1/poke" {
        set(h, "x-accel-buffering", "no");
    }
}
