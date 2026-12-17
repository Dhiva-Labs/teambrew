//! The local-network sharing engine (L1, and L2's discovery; plan 2.7, D16,
//! D17, section 10). Self-contained: the share conversion, the Sharing
//! panel and the wiring into `crewline serve --hosted` come in wave 2.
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

pub mod client;
pub mod discovery;
pub mod identity;
pub mod join;
pub mod listener;
pub mod net;
pub mod pin;
pub mod runner;
pub mod service;
pub mod tls;

use std::sync::{Arc, RwLock};

use axum::extract::{Query, State};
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

async fn instance(State(st): State<Arc<LanState>>, Query(q): Query<NonceQuery>) -> Response {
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

/// The LAN engine's routes: `GET /api/instance`, open (no credential).
pub fn routes<S: Clone + Send + Sync + 'static>(state: Arc<LanState>) -> Router<S> {
    Router::new().route("/api/instance", get(instance)).with_state(state)
}

/// Paths the LAN listener answers without a credential (section 10's open
/// routes that this engine serves).
pub fn is_open(method: &Method, path: &str) -> bool {
    method == Method::GET && matches!(path, "/api/instance" | "/healthz")
}

/// Tables this engine adds that are not content tables: none (it adds
/// instance columns only).
pub const NOT_CONTENT: &[&str] = &[];
