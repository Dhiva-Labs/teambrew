//! What the desktop listener lets in (plan, D7 and section 10):
//! - Host must be exactly 127.0.0.1:<port> (no DNS rebinding)
//! - Origin, when sent, must be exactly http://127.0.0.1:<port>, and every
//!   state-changing request must send it
//! - every route but the open ones needs the launch secret header; sessions
//!   and tokens are never accepted here
//! - every answer carries the security headers

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use subtle::ConstantTimeEq;

use super::App;

pub const SECRET_HEADER: &str = "x-crewline-launch";

/// Routes that answer without the secret (section 10's open routes that
/// exist in M0, and any a slice declares open in its `is_open`).
fn is_open(method: &Method, path: &str) -> bool {
    path == "/healthz" || (method == Method::GET && path == "/api/instance") || crate::features::is_open(method, path)
}

fn refuse(status: StatusCode, msg: &'static str) -> Response {
    (status, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], msg).into_response()
}

pub async fn check(State(app): State<Arc<App>>, mut req: Request<Body>, next: Next) -> Response {
    let origin_ok = format!("http://127.0.0.1:{}", app.port);
    let host_ok = format!("127.0.0.1:{}", app.port);
    let headers = req.headers();
    let path = req.uri().path().to_string();
    let method = req.method().clone();

    if header_str(headers, header::HOST.as_str()) != Some(host_ok.as_str()) {
        app.note_refused("host", &method, &path);
        return refuse(StatusCode::MISDIRECTED_REQUEST, "Wrong Host.");
    }
    match header_str(headers, header::ORIGIN.as_str()) {
        Some(o) if o != origin_ok => {
            app.note_refused("origin", &method, &path);
            return refuse(StatusCode::FORBIDDEN, "Wrong Origin.");
        }
        None if !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) => {
            app.note_refused("no-origin", &method, &path);
            return refuse(StatusCode::FORBIDDEN, "Missing Origin.");
        }
        _ => {}
    }
    if header_str(headers, "sec-fetch-site").is_some_and(|s| s == "cross-site") {
        app.note_refused("cross-site", &method, &path);
        return refuse(StatusCode::FORBIDDEN, "Cross-site request.");
    }
    let has_secret =
        headers.get(SECRET_HEADER).map(|v| bool::from(v.as_bytes().ct_eq(app.secret.as_bytes()))).unwrap_or(false);
    if !is_open(&method, &path) && !has_secret {
        app.note_refused("no-secret", &method, &path);
        return refuse(
            StatusCode::UNAUTHORIZED,
            "This address belongs to a Teambrew desktop window and answers only that window.",
        );
    }
    // On a desktop host (localhost listener with launch secret), the owner's
    // own window acts as the workspace owner for admin/server routes too.
    if has_secret
        && app.slices.server.runtime().is_some()
        && let Some(svc) = app.service()
        && let Ok(Some(owner)) = tokio::task::spawn_blocking(move || svc.store().read(crate::service::query::owner))
            .await
            .unwrap_or(Ok(None))
    {
        req.extensions_mut().insert(crate::features::server::roles::Principal {
            user_id: owner.id,
            name: owner.name,
            role: crate::features::server::roles::WsRole::Owner,
            session_id: None,
        });
    }
    app.note_served(&method, &path, has_secret);
    let mut res = next.run(req).await;
    add_security_headers(res.headers_mut(), path.starts_with("/api/"));
    res
}

fn header_str<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

pub const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
    font-src 'self'; connect-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

fn add_security_headers(h: &mut HeaderMap, api: bool) {
    let set = |h: &mut HeaderMap, k: &'static str, v: &'static str| {
        h.insert(k, HeaderValue::from_static(v));
    };
    set(h, "content-security-policy", CSP);
    set(h, "x-content-type-options", "nosniff");
    set(h, "referrer-policy", "no-referrer");
    set(h, "x-frame-options", "DENY");
    set(h, "cross-origin-opener-policy", "same-origin");
    set(h, "cross-origin-resource-policy", "same-origin");
    set(h, "permissions-policy", "camera=(), microphone=(), geolocation=(), usb=(), serial=()");
    if api {
        set(h, "cache-control", "no-store");
    }
}
