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
        .route("/api/sync/v1/whoami", get(whoami))
        .route("/api/sync/v1/devices", get(list_devices))
        .route("/api/sync/v1/devices/{id}/revoke", post(revoke_device))
        .route("/api/sync/v1/policy", get(get_policy).put(put_policy))
        .route("/api/sync/v1/import-link", post(create_import_link))
        .route("/api/sync/v1/import-upload", post(import_upload).layer(axum::extract::DefaultBodyLimit::max(64 << 20)))
        .route("/api/sync/v1/import-status", get(import_status))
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
    client: Option<axum::extract::Extension<crate::features::server::guard::Client>>,
    Json(form): Json<SignInRequest>,
) -> Result<Response, SyncError> {
    let protocol = request_protocol(&app, &headers)?;
    let svc = service(&app)?;
    let creds = settings(&app)
        .credentials()
        .ok_or_else(|| SyncError::unavailable("Device sign-in needs this server's accounts."))?;
    let peer = client.and_then(|axum::extract::Extension(c)| c.ip).or_else(|| auth::peer(&headers));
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

/// `GET /api/sync/v1/whoami`: answers which person an `http` API token belongs
/// to (used by `crewline mcp --team` online checks; never accepts a device or
/// stdio token).
async fn whoami(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    client: Option<axum::extract::Extension<crate::features::server::guard::Client>>,
) -> Result<Response, SyncError> {
    let _ = service(&app)?;
    let peer = client.and_then(|axum::extract::Extension(c)| c.ip).or_else(|| auth::peer(&headers));
    let (info, _) = match crate::features::ai::http::check_http_token(&app, &headers, peer).await {
        Ok(ok) => ok,
        Err(resp) => return Ok(resp),
    };
    Ok(Json(json!({
        "user_id": info.user_id,
        "token_id": info.id,
        "access": info.access.as_str(),
    }))
    .into_response())
}

/// `GET /api/sync/v1/policy`: reads the workspace's offline-copies policy.
async fn get_policy(State(app): State<Arc<App>>, CurrentActor(_actor): CurrentActor) -> Result<Response, SyncError> {
    let svc = service(&app)?;
    let out = blocking(move || {
        Ok(svc.store().read(|c| {
            let (mode, max_days): (String, Option<i64>) =
                c.query_row("SELECT offline_copies, offline_max_days FROM workspace LIMIT 1", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            Ok(json!({ "offline_copies": mode, "offline_max_days": max_days }))
        })?)
    })
    .await?;
    Ok(Json(out).into_response())
}

/// `PUT /api/sync/v1/policy`: updates `workspace.offline_copies` and
/// `workspace.offline_max_days` (owners and admins only, logged via `Service::command`).
async fn put_policy(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(patch): Json<serde_json::Map<String, Value>>,
) -> Result<Response, SyncError> {
    let svc = service(&app)?;
    let me = actor.user_id.clone().ok_or_else(SyncError::unauthorized)?;
    let out = blocking(move || {
        if !svc.store().read(|c| is_admin(c, &me))? {
            return Err(SyncError::forbidden("Only owners and admins can change the offline-copies policy."));
        }
        svc.command(&actor, None, |w| crate::features::sync_s1::service::set_policy(w, &patch))?;
        Ok(svc.store().read(|c| {
            let (mode, max_days): (String, Option<i64>) =
                c.query_row("SELECT offline_copies, offline_max_days FROM workspace LIMIT 1", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            Ok(json!({ "offline_copies": mode, "offline_max_days": max_days }))
        })?)
    })
    .await?;
    Ok(Json(out).into_response())
}

/// `POST /api/sync/v1/import-link`: creates a single-use 10-minute import link
/// for "Move and keep a synced copy" (2.4).
async fn create_import_link(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
) -> Result<Response, SyncError> {
    let svc = service(&app)?;
    let me = actor.user_id.clone().ok_or_else(SyncError::unauthorized)?;
    let public_url = crate::features::server::runtime(&app).map(|rt| rt.cfg.public_url.clone()).unwrap_or_default();
    let out = blocking(move || {
        if !svc.store().read(|c| is_admin(c, &me))? {
            return Err(SyncError::forbidden("Only owners and admins can create an import link."));
        }
        let id = crate::clock::new_id();
        let token = crate::features::server::crypto::new_token();
        let hash = device::sha256_hex(&token);
        let now = chrono::Utc::now();
        let created = crate::features::server::auth::iso(now);
        let expires = crate::features::server::auth::iso(now + chrono::Duration::minutes(10));
        svc.store().write(|tx| {
            tx.execute(
                "INSERT INTO import_link (id, token_hash, created_at, upload_expires_at, state)
                 VALUES (?1, ?2, ?3, ?4, 'waiting')",
                rusqlite::params![id, hash, created, expires],
            )?;
            Ok(())
        })?;
        let link = format!("{public_url}/setup-import#token={token}");
        Ok(json!({ "id": id, "token": token, "link": link, "upload_expires_at": expires }))
    })
    .await?;
    Ok(Json(out).into_response())
}

/// `POST /api/sync/v1/import-upload`: accepts a desktop workspace tar archive
/// authenticated by the one-time import link token in `Authorization: Bearer`.
async fn import_upload(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    client: Option<axum::extract::Extension<crate::features::server::guard::Client>>,
    body: axum::body::Bytes,
) -> Result<Response, SyncError> {
    let svc = service(&app)?;
    let peer = client.and_then(|axum::extract::Extension(c)| c.ip);
    let now_ts = chrono::Utc::now().timestamp();
    let addr_k = crate::features::server::limiter::address_key(peer);
    if let Some(rt) = crate::features::server::runtime(&app) {
        let mut l = rt.limiter();
        if let Err(wait) = l.begin(&[(&addr_k, crate::features::server::limiter::PER_ADDRESS)], now_ts) {
            return Err(SyncError::new(
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                crate::features::server::limiter::wait_message(wait),
            ));
        }
    }
    let token = auth::bearer(&headers).ok_or_else(SyncError::unauthorized)?;
    let hash = device::sha256_hex(&token);
    let dir = app.dir.clone();
    let app2 = app.clone();
    let out = blocking(move || {
        let now = crate::clock::now();
        let status_exp = crate::features::server::auth::iso(chrono::Utc::now() + chrono::Duration::days(7));
        // Atomically claim the waiting, unexpired import link inside one write tx
        // so concurrent uploads with the same token can never both succeed.
        let claimed: Option<String> = svc.store().write(|tx| {
            use rusqlite::OptionalExtension;
            let row: Option<(String, String, String)> = tx
                .query_row("SELECT id, state, upload_expires_at FROM import_link WHERE token_hash = ?1", [&hash], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .optional()?;
            let Some((id, state, exp)) = row else {
                return Ok(None);
            };
            if state != "waiting" || exp < now {
                return Ok(Some(String::new()));
            }
            let updated = tx.execute(
                "UPDATE import_link SET state = 'uploading', used_at = ?2, status_expires_at = ?3
                  WHERE id = ?1 AND state = 'waiting' AND upload_expires_at >= ?2",
                rusqlite::params![id, now, status_exp],
            )?;
            Ok(Some(if updated == 1 { id } else { String::new() }))
        })?;
        let id = match claimed {
            None => {
                if let Some(rt) = crate::features::server::runtime(&app2) {
                    rt.limiter().fail(&addr_k, now_ts);
                }
                return Err(SyncError::unauthorized());
            }
            Some(s) if s.is_empty() => {
                return Err(SyncError::new(
                    axum::http::StatusCode::CONFLICT,
                    "link_used",
                    "That import link has expired or was already used.",
                ));
            }
            Some(id) => id,
        };
        let staged = dir.join(format!("import-link-{id}.tar"));
        std::fs::write(&staged, &body).map_err(crate::Error::from)?;
        crate::config::tighten_file(&staged)?;
        svc.store().write(|tx| {
            tx.execute("UPDATE import_link SET state = 'imported' WHERE id = ?1", [&id])?;
            Ok(())
        })?;
        Ok(json!({ "ok": true, "id": id, "state": "imported" }))
    })
    .await?;
    Ok(Json(out).into_response())
}

/// `GET /api/sync/v1/import-status`: checks the state of a one-time import link.
async fn import_status(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Response, SyncError> {
    let svc = service(&app)?;
    let token = auth::bearer(&headers).ok_or_else(SyncError::unauthorized)?;
    let hash = device::sha256_hex(&token);
    let out = blocking(move || {
        let found: Option<(String, Option<String>, Option<String>)> = svc.store().read(|c| {
            use rusqlite::OptionalExtension;
            Ok(c.query_row(
                "SELECT state, reason, owner_ready_at FROM import_link WHERE token_hash = ?1",
                [&hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?)
        })?;
        let Some((state, reason, owner_ready_at)) = found else {
            return Err(SyncError::not_found("import_link"));
        };
        Ok(json!({ "state": state, "reason": reason, "owner_ready_at": owner_ready_at }))
    })
    .await?;
    Ok(Json(out).into_response())
}
