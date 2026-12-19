//! Who a sync call is from. Device routes take [`DeviceCaller`]: the device
//! token from `Authorization: Bearer`, never from a URL, checked by
//! `device::check`. A session never opens a device route, and a device token
//! never opens a session route.
//!
//! Hook for the server slice: its guard passes `/api/sync/v1/` through to
//! these extractors, and counts failed token checks against its budget.

use std::net::IpAddr;
use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::request::Parts;

use super::device::{self, Caller};
use super::{blocking, request_protocol, service};
use crate::api::App;
use crate::features::sync_s1::error::SyncError;

/// The bearer token of a request, if any.
pub fn bearer(headers: &HeaderMap) -> Option<String> {
    let v = headers.get(axum::http::header::AUTHORIZATION)?.to_str().ok()?;
    let t = v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer "))?;
    Some(t.trim().to_string())
}

/// The caller's address, as the server's proxy rules gave it. Hook: the
/// server slice puts the client address in a request extension; until then
/// this reads nothing.
pub fn peer(_headers: &HeaderMap) -> Option<IpAddr> {
    None
}

/// A device call that passed every check.
#[derive(Clone, Debug)]
pub struct DeviceCaller(pub Caller);

impl std::ops::Deref for DeviceCaller {
    type Target = Caller;
    fn deref(&self) -> &Caller {
        &self.0
    }
}

impl FromRequestParts<Arc<App>> for DeviceCaller {
    type Rejection = SyncError;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self, Self::Rejection> {
        let protocol = request_protocol(app, &parts.headers)?;
        let svc = service(app)?;
        let token = bearer(&parts.headers);
        let peer = parts
            .extensions
            .get::<crate::features::server::guard::Client>()
            .and_then(|c| c.ip)
            .or_else(|| parts.extensions.get::<crate::features::ai::http::ClientAddr>().map(|c| c.0))
            .or_else(|| peer(&parts.headers));
        let caller = blocking(move || device::check(&svc, token.as_deref(), protocol, peer)).await?;
        Ok(DeviceCaller(caller))
    }
}
