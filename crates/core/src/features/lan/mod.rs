//! The local-network sharing engine (L1, and L2's discovery; plan 2.7, D16,
//! D17, section 10). Self-contained: the share conversion, the Sharing
//! panel and the wiring into `teambrew serve --hosted` come in wave 2.
//!
//! - [`tls`]: the per-instance CA and leaf, reissue, the server config
//! - [`pin`]: the CA pin and the pinned rustls client verifier
//! - [`identity`]: the Ed25519 instance key, the signed hello and the
//!   moved-to notice
//! - [`net`]: interfaces, private ranges, the gateway, the watcher
//! - [`listener`] and [`runner`]: the LAN listener and its sharing loop
//! - [`discovery`]: mDNS adverts, browsing, duplicate hosts
//! - [`join`]: invite links, QR codes, the typed-address check
//! - [`client`]: a small pinned HTTPS client (hello, CA probe)
//! - [`service`]: the instance's LAN columns (schema step 10)
//!
//! [`routes`] is kept out of `features::routes()` until wave 2 mounts it on
//! the LAN listener.

pub mod backup;
pub mod client;
pub mod discovery;
pub mod host;
pub mod hosted;
pub mod identity;
pub mod join;
pub mod join_routes;
pub mod listener;
pub mod net;
pub mod pin;
pub mod routes;
pub mod runner;
pub mod service;
pub mod tls;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, RwLock};

use axum::extract::{Query, State as AxumState};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use identity::{Binding, Epoch, InstanceAnswer, InstanceKey, PROTOCOL, unb64};

/// The default port for sharing. PROVISIONAL: not yet checked against the
/// IANA registry (plan, open engineering detail); 47300 to 47309 is the
/// fallback range.
pub const DEFAULT_PORT: u16 = 47300;
pub const PORT_FALLBACK: std::ops::RangeInclusive<u16> = 47301..=47309;

/// What `GET /api/instance` answers with, kept current by the runner
/// (wave 2): the epoch comes from `instance.epoch_counter` and
/// `instance.epoch_nonce` (server slice), the public_url from the config.
#[derive(Debug, Clone)]
pub struct InstanceInfo {
    pub instance_id: String,
    pub epoch: Epoch,
    pub public_url: Option<String>,
}

/// The LAN engine's state for its routes.
pub struct LanState {
    pub key: InstanceKey,
    pub info: RwLock<InstanceInfo>,
    pub tls: Option<Arc<tls::TlsManager>>,
}

impl LanState {
    /// The address binding for a hello now: the public_url, and on a host
    /// with built-in TLS the current leaf's key.
    pub fn binding(&self) -> Binding {
        let public_url = self.info.read().ok().and_then(|i| i.public_url.clone());
        let leaf_key_sha256 = self.tls.as_ref().and_then(|t| t.leaf_spki_sha256().ok());
        Binding { public_url, leaf_key_sha256 }
    }

    pub fn answer(&self, nonce: &[u8; 32]) -> InstanceAnswer {
        let info = self.info.read().map(|i| i.clone()).unwrap_or_else(|p| p.into_inner().clone());
        let hello = self.key.sign_hello(&info.instance_id, &info.epoch, nonce, &self.binding());
        InstanceAnswer {
            protocol: PROTOCOL,
            instance_id: info.instance_id,
            epoch: info.epoch,
            public_key: identity::b64(&self.key.public_key()),
            ca_display: self.tls.as_ref().map(|t| t.ca_pin().display()),
            hello,
        }
    }
}

#[derive(Deserialize)]
struct NonceQuery {
    nonce: Option<String>,
}

async fn instance(AxumState(st): AxumState<Arc<LanState>>, Query(q): Query<NonceQuery>) -> Response {
    // A device sends its own nonce; without one the answer still carries a
    // signed hello, but over a random nonce no device can call fresh.
    let nonce = match q.nonce.as_deref() {
        Some(n) => match unb64::<32>(n, "nonce") {
            Ok(n) => n,
            Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        },
        None => identity::new_nonce(),
    };
    Json(st.answer(&nonce)).into_response()
}

/// The LAN engine's standalone `/api/instance` router (used in unit tests).
pub fn routes<S: Clone + Send + Sync + 'static>(state: Arc<LanState>) -> Router<S> {
    Router::new().route("/api/instance", get(instance)).with_state(state)
}

/// The LAN feature's `/api/lan/...` routes, mounted in `features::routes()`.
pub fn api_routes() -> Router<Arc<crate::api::App>> {
    routes::api_routes()
}

/// Paths this slice serves without a session or launch secret:
/// - `GET /api/instance`, `GET /healthz`: identity and liveness
/// - `GET /api/lan/ca.pem`: public team CA certificate download
/// - `POST /api/lan/fence`: cryptographic self-fencing (verified against this
///   host's own Ed25519 instance key and rate-limited by peer IP)
pub fn is_open(method: &Method, path: &str) -> bool {
    (*method == Method::GET && matches!(path, "/api/instance" | "/healthz" | "/api/lan/ca.pem"))
        || (*method == Method::POST && path == "/api/lan/fence")
}

/// Tables this engine adds that are not content tables: none (it adds
/// instance columns only).
pub const NOT_CONTENT: &[&str] = &[];

/// A warning shown on the Sharing panel (two claims, unverified duplicate).
#[derive(Debug, Clone, serde::Serialize)]
pub struct LanWarning {
    pub kind: String,
    pub message: String,
    pub at: String,
}

/// The LAN feature's state on `App` (`app.slices.lan`). Shared between
/// desktop hosts, `init --lan` boxes, and standalone servers (which still
/// hold an `identity` so `GET /api/instance` answers with a signed hello).
#[derive(Default)]
pub struct State {
    identity: RwLock<Option<Arc<LanState>>>,
    host: RwLock<Option<Arc<hosted::HostRuntime>>>,
    allowlist: RwLock<Option<Arc<listener::HostAllowlist>>>,
    lan_port: RwLock<Option<u16>>,
    retired: RwLock<Option<host::RetiredNotice>>,
    told_apps: Mutex<BTreeSet<String>>,
    warnings: Mutex<Vec<LanWarning>>,
    hosted_lock: Mutex<Option<Arc<crate::ops::DataLock>>>,
}

impl State {
    pub fn install_identity(&self, st: Arc<LanState>) {
        if let Ok(mut g) = self.identity.write() {
            *g = Some(st);
        }
    }

    pub fn identity(&self) -> Option<Arc<LanState>> {
        self.identity.read().ok().and_then(|g| g.clone())
    }

    pub fn install_host(&self, rt: Arc<hosted::HostRuntime>) {
        if let Ok(mut g) = self.host.write() {
            *g = Some(rt);
        }
    }

    pub fn host(&self) -> Option<Arc<hosted::HostRuntime>> {
        self.host.read().ok().and_then(|g| g.clone())
    }

    pub fn hold_hosted_lock(&self, lock: Arc<crate::ops::DataLock>) {
        if let Ok(mut g) = self.hosted_lock.lock() {
            *g = Some(lock);
        }
    }

    pub fn release_hosted_lock(&self) {
        if let Ok(mut g) = self.hosted_lock.lock() {
            *g = None;
        }
    }

    pub fn set_allowlist(&self, a: Option<Arc<listener::HostAllowlist>>) {
        if let Ok(mut g) = self.allowlist.write() {
            *g = a;
        }
    }

    pub fn allowed_hosts(&self) -> Vec<String> {
        self.allowlist.read().ok().and_then(|g| g.as_ref().map(|a| a.list())).unwrap_or_default()
    }

    pub fn allows_host(&self, host_header: &str) -> bool {
        let host_ok =
            self.allowlist.read().ok().and_then(|g| g.as_ref().map(|a| a.allows(host_header))).unwrap_or(false);
        if !host_ok {
            return false;
        }
        // When a LAN port is active, require the port in Host/Origin to match
        // it (defaulting omitted HTTPS port to 443) to block cross-port CSRF.
        if let Some(expected_port) = self.lan_port() {
            let got = listener::port_of(host_header).unwrap_or(443);
            return got == expected_port;
        }
        true
    }

    pub fn set_lan_port(&self, port: Option<u16>) {
        if let Ok(mut g) = self.lan_port.write() {
            *g = port;
        }
    }

    pub fn lan_port(&self) -> Option<u16> {
        self.lan_port.read().ok().and_then(|g| *g)
    }

    /// True if `origin` is `https://<allowed-host>` (with any port matching
    /// the active LAN listener or omitted on 443).
    pub fn allows_origin(&self, origin: &str) -> bool {
        let Some(rest) = origin.strip_prefix("https://") else {
            return false;
        };
        if rest.contains('/') {
            return false;
        }
        self.allows_host(rest)
    }

    pub fn sync_epoch(&self, epoch: Epoch) {
        if let Some(st) = self.identity()
            && let Ok(mut info) = st.info.write()
        {
            info.epoch = epoch;
        }
    }

    pub fn sync_public_url(&self, url: Option<String>) {
        if let Some(st) = self.identity()
            && let Ok(mut info) = st.info.write()
        {
            info.public_url = url;
        }
    }

    pub fn ca_pem(&self) -> Option<String> {
        self.identity().and_then(|st| st.tls.as_ref().map(|t| t.ca_pem()))
    }

    pub fn ca_fingerprint(&self) -> Option<String> {
        self.identity().and_then(|st| st.tls.as_ref().map(|t| t.ca_pin().display()))
    }

    pub fn has_team_ca(&self) -> bool {
        self.identity().is_some_and(|st| st.tls.is_some())
    }

    pub fn set_retired(&self, r: Option<host::RetiredNotice>) {
        if let Ok(mut g) = self.retired.write() {
            *g = r;
        }
    }

    pub fn retired(&self) -> Option<host::RetiredNotice> {
        self.retired.read().ok().and_then(|g| g.clone())
    }

    pub fn note_told(&self, id: &str) {
        if let Ok(mut g) = self.told_apps.lock() {
            g.insert(id.to_string());
        }
    }

    pub fn told_count(&self) -> usize {
        self.told_apps.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn add_warning(&self, kind: &str, message: &str) {
        if let Ok(mut g) = self.warnings.lock() {
            g.retain(|w| w.kind != kind);
            g.push(LanWarning { kind: kind.into(), message: message.into(), at: crate::clock::now() });
        }
    }

    pub fn warnings(&self) -> Vec<LanWarning> {
        self.warnings.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn clear_warnings(&self) {
        if let Ok(mut g) = self.warnings.lock() {
            g.clear();
        }
    }
}
