//! The authority's side of offline copies: what a team server, LAN box or
//! desktop host serves under `/api/sync/v1/` (SYNC.md, section 6).
//!
//! | Route | Auth | Module |
//! |---|---|---|
//! | `POST /api/sync/v1/device/sign-in` | credentials in the body ([`Credentials`] hook) | [`device`] |
//! | `GET /api/sync/v1/snapshot` | device token | [`snapshot`] |
//! | `POST /api/sync/v1/pull` | device token | [`pull`] |
//! | `GET /api/sync/v1/poke` | device token | [`poke`] |
//! | `POST /api/sync/v1/device/revoke` | device token (itself) | [`device`] |
//! | `GET /api/sync/v1/devices` | session (`CurrentActor`) | [`device`] |
//! | `POST /api/sync/v1/devices/{id}/revoke` | session (`CurrentActor`) | [`device`] |
//!
//! `POST /api/sync/v1/hello` is L1's: it adds [`hello_fields`] to its signed
//! answer.

pub mod auth;
pub mod device;
pub mod epoch;
pub mod feed;
pub mod level;
pub mod poke;
pub mod pull;
pub mod snapshot;

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};

use super::error::{SyncError, SyncResult};
use super::protocol::{self, Hello, ProtocolRange, PullRequest, SignInRequest};
use crate::api::App;
use crate::api::actor::{AppKind, CurrentActor};
use crate::service::{Actor, Service, Via};

/// Checks a device sign-in's credentials against the authority's accounts
/// (hook for the server slice: `verify_password`, two-factor, the sign-in
/// limiter and the hash cap; SYNC.md, 6.6). Answers the person's user id.
/// A server may also accept a signed-in session here.
pub trait Credentials: Send + Sync {
    fn check(
        &self,
        c: &Connection,
        form: &SignInRequest,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
    ) -> SyncResult<String>;
}

/// The authority's sync settings and hooks, on `app.slices.sync_s1.authority`.
pub struct Settings {
    credentials: RwLock<Option<Arc<dyn Credentials>>>,
    protocols: RwLock<ProtocolRange>,
    page_size: AtomicUsize,
    /// Snapshots streaming at once. Each holds its own connection and read
    /// transaction for as long as the device reads, so they are capped.
    pub(crate) snapshots: Arc<tokio::sync::Semaphore>,
    snapshot_stall_ms: AtomicU64,
}

/// How many snapshots an authority streams at once; more answer 503.
pub const MAX_SNAPSHOTS: usize = 4;

/// A snapshot whose device reads nothing for this long is ended, so it
/// gives back its place, its read transaction and the WAL it pins. The
/// device's own limit is the same (SYNC.md, 7.3: 60 s without a byte).
pub const SNAPSHOT_STALL: Duration = Duration::from_secs(60);

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            credentials: RwLock::new(None),
            protocols: RwLock::new(ProtocolRange::served()),
            page_size: AtomicUsize::new(pull::PAGE_SIZE),
            snapshots: Arc::new(tokio::sync::Semaphore::new(MAX_SNAPSHOTS)),
            snapshot_stall_ms: AtomicU64::new(SNAPSHOT_STALL.as_millis() as u64),
        }
    }
}

impl Settings {
    /// Installs the sign-in check (the server slice's, at integration).
    pub fn set_credentials(&self, c: Arc<dyn Credentials>) {
        *self.credentials.write().unwrap_or_else(|e| e.into_inner()) = Some(c);
    }

    pub fn credentials(&self) -> Option<Arc<dyn Credentials>> {
        self.credentials.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The protocols served: N and N-1 ([`ProtocolRange::served`]). Tests set
    /// other ranges to play an older or newer authority.
    pub fn protocols(&self) -> ProtocolRange {
        *self.protocols.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_protocols(&self, r: ProtocolRange) {
        *self.protocols.write().unwrap_or_else(|e| e.into_inner()) = r;
    }

    pub fn page_size(&self) -> usize {
        self.page_size.load(Ordering::Relaxed)
    }

    pub fn set_page_size(&self, n: usize) {
        self.page_size.store(n.max(1), Ordering::Relaxed);
    }

    /// How long a snapshot waits for its device to read before it ends
    /// ([`SNAPSHOT_STALL`]; tests set less).
    pub fn snapshot_stall(&self) -> Duration {
        Duration::from_millis(self.snapshot_stall_ms.load(Ordering::Relaxed))
    }

    pub fn set_snapshot_stall(&self, d: Duration) {
        self.snapshot_stall_ms.store(d.as_millis().max(1) as u64, Ordering::Relaxed);
    }
}

pub fn settings(app: &App) -> &Settings {
    &app.slices.sync_s1.authority
}

/// The fields sync adds to L1's hello (SYNC.md, 1.1), read from this
/// authority: instance id, epoch, app version and the protocols served.
/// L1 adds `public_url`, `moved_to`, the leaf binding and the signature.
pub fn hello_fields(app: &App, c: &Connection) -> crate::Result<Hello> {
    Ok(Hello {
        instance_id: epoch::instance_id(c)?,
        epoch: epoch::current(c)?,
        public_url: None,
        moved_to: None,
        app_version: crate::ops::upgrade::VERSION.to_string(),
        sync_protocols: settings(app).protocols(),
    })
}

/// The authority's routes, with full paths.
pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/sync/v1/device/sign-in", post(sign_in))
        .route("/api/sync/v1/snapshot", get(snapshot::handler))
        .route("/api/sync/v1/pull", post(pull_handler))
        .route("/api/sync/v1/poke", get(poke::handler))
        .route("/api/sync/v1/device/revoke", post(revoke_self))
        .route("/api/sync/v1/devices", get(list_devices))
        .route("/api/sync/v1/devices/{id}/revoke", post(revoke_device))
}

/// The authority's service. Only an authority answers `/api/sync/v1/`
/// (SYNC.md, 6.5): on any other kind of App these routes are not found.
pub(crate) fn service(app: &App) -> SyncResult<Arc<Service>> {
    if app.kind != AppKind::Server {
        return Err(SyncError::new(axum::http::StatusCode::NOT_FOUND, "not_found", "Not found."));
    }
    app.service().ok_or_else(|| SyncError::unavailable("The host is updating."))
}

pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> SyncResult<T> + Send + 'static) -> SyncResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| SyncError::from(crate::Error::Refused(format!("worker failed: {e}"))))?
}

/// The protocol a request speaks, from its header: 426 outside the range.
pub(crate) fn request_protocol(app: &App, headers: &HeaderMap) -> SyncResult<u32> {
    let served = settings(app).protocols();
    let p = headers
        .get(protocol::PROTOCOL_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u32>().ok())
        .ok_or_else(|| {
            SyncError::invalid("Send the Crewline-Sync-Protocol header.").with("field", json!("protocol"))
        })?;
    if !served.contains(p) {
        return Err(SyncError::update_needed(served, crate::ops::upgrade::VERSION));
    }
    Ok(p)
}

async fn sign_in(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(form): Json<SignInRequest>,
) -> Result<Response, SyncError> {
    let protocol = request_protocol(&app, &headers)?;
    let svc = service(&app)?;
    let creds = settings(&app)
        .credentials()
        .ok_or_else(|| SyncError::unavailable("Device sign-in needs this server's accounts."))?;
    let peer = auth::peer(&headers);
    let out = blocking(move || {
        let user_id = svc.store().read(|c| Ok(creds.check(c, &form, &headers, peer)))??;
        device::sign_in(&svc, &user_id, &form, protocol, peer)
    })
    .await?;
    Ok(Json(out).into_response())
}

async fn pull_handler(
    State(app): State<Arc<App>>,
    caller: auth::DeviceCaller,
    Json(req): Json<PullRequest>,
) -> Result<Response, SyncError> {
    let svc = service(&app)?;
    let page_size = settings(&app).page_size();
    let out = blocking(move || Ok(svc.store().read(|c| pull::pull(c, &caller, &req, page_size))?)).await?;
    Ok(Json(out).into_response())
}

async fn revoke_self(State(app): State<Arc<App>>, caller: auth::DeviceCaller) -> Result<Response, SyncError> {
    let svc = service(&app)?;
    let actor = Actor { user_id: Some(caller.user_id.clone()), via: Via::App, agent: None };
    blocking(move || {
        svc.command(&actor, None, |w| device::revoke(w, &caller.device_id, Some(&caller.user_id), "signed_out"))
            .map_err(SyncError::from)
    })
    .await?;
    Ok(Json(json!({ "revoked": true })).into_response())
}

#[derive(Deserialize)]
struct Scope {
    #[serde(default)]
    scope: Option<String>,
}

/// Owners and admins may see and revoke every device; anyone else only
/// their own. Role checks are the server slice's (SLICES.md, rule 5): this
/// reads the workspace role the same way until its check lands.
fn is_admin(c: &Connection, user_id: &str) -> crate::Result<bool> {
    use rusqlite::OptionalExtension;
    let role: Option<String> = c
        .query_row("SELECT role FROM user WHERE id = ?1 AND deleted_at IS NULL AND disabled = 0", [user_id], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(matches!(role.as_deref(), Some("owner" | "admin")))
}

async fn list_devices(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(q): Query<Scope>,
) -> Result<Response, SyncError> {
    let svc = service(&app)?;
    let me = actor.user_id.clone().ok_or_else(SyncError::unauthorized)?;
    let all = q.scope.as_deref() == Some("all");
    let list = blocking(move || {
        svc.store().read(|c| {
            if all && !is_admin(c, &me)? {
                return Ok(Err(SyncError::forbidden("Only owners and admins see every device.")));
            }
            Ok(Ok(device::list(c, if all { None } else { Some(&me) })?))
        })?
    })
    .await?;
    Ok(Json(json!({ "devices": list })).into_response())
}

async fn revoke_device(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
) -> Result<Response, SyncError> {
    let svc = service(&app)?;
    let me = actor.user_id.clone().ok_or_else(SyncError::unauthorized)?;
    let out: Value = blocking(move || {
        let (owner, admin) = svc.store().read(|c| {
            use rusqlite::OptionalExtension;
            let owner: Option<String> =
                c.query_row("SELECT user_id FROM device WHERE id = ?1", [&id], |r| r.get(0)).optional()?;
            Ok((owner, is_admin(c, &me)?))
        })?;
        let owner = owner.ok_or_else(|| SyncError::not_found("device"))?;
        if owner != me && !admin {
            return Err(SyncError::forbidden("You can revoke only your own devices."));
        }
        svc.command(&actor, None, |w| device::revoke(w, &id, Some(&me), "revoked"))?;
        let list = svc.store().read(|c| device::list(c, Some(&owner)))?;
        Ok(json!(list.into_iter().find(|d| d.id == id)))
    })
    .await?;
    Ok(Json(out).into_response())
}
