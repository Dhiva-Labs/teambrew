//! Integration wiring for S1 offline copies (`feat/int-sync-s1`):
//! - [`ServerCredentials`]: verifies device sign-in against the server slice's
//!   accounts, Argon2id password check, TOTP/recovery codes, limiter, and
//!   Argon2 hash cap (or an active signed-in session cookie).
//! - [`HttpsTransport`]: reaches a LAN host (pinned CA via L1) or public HTTPS
//!   server (webpki roots; loopback HTTP in tests) with verified hello checks.
//! - [`LocalSyncManager`] + `/api/sync/local/...` desktop routes: manages per-team
//!   `TeamWorker` threads, read-only copy views (`sync.view` events),
//!   "Export what the server lost", "Move and keep a synced copy", and
//!   "Link this computer to the server".

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use chrono::Utc;
use rusqlite::Connection;
use rustls::pki_types::ServerName;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use super::authority::{self, Credentials};
use super::client::engine::{SignInError, SignInForm, TeamStatus, TeamWorker};
use super::client::keyring::{self, TokenStorage};
use super::client::settings::{Choice, CopySettings, CopyState};
use super::client::transport::{Request as SyncReq, Response as SyncRes, Transport, Unreachable};
use super::client::view::{self, ViewHandle};
use super::client::{self, Paths};
use super::error::{SyncError, SyncResult};
use super::protocol::{Epoch, Hello, PROTOCOL_HEADER, ProtocolRange, SignInRequest};
use crate::api::handlers::{ApiError, ApiResult, blocking, to_json};
use crate::api::{App, AppKind};
use crate::error::{Error, Result, invalid};
use crate::features::lan::client::{fetch_hello, parse_response};
use crate::features::lan::identity::unb64;
use crate::features::lan::join_routes::parse_host_port;
use crate::features::lan::pin::{CaPin, PinnedVerifier};
use crate::features::moves::teams::{self, Team};
use crate::features::server::auth::{self as srv_auth, Found};
use crate::features::server::{self, crypto, limiter, store as sstore};

// ---------------------------------------------------------------------------
// 1. Authority credentials hook (server + desktop host)

pub struct ServerCredentials {
    rt: Arc<server::Runtime>,
    svc: Option<Arc<crate::service::Service>>,
}

impl ServerCredentials {
    pub fn new(rt: Arc<server::Runtime>, svc: Option<Arc<crate::service::Service>>) -> Arc<Self> {
        Arc::new(Self { rt, svc })
    }
}

impl Credentials for ServerCredentials {
    fn check(
        &self,
        c: &Connection,
        form: &SignInRequest,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
    ) -> SyncResult<String> {
        // 1. A browser/window with a valid full session cookie may authorize
        //    this device without re-typing the password (SYNC.md 6.6).
        if let Some(tok) = srv_auth::cookie_token(&self.rt.cfg, headers)
            && let Ok(Found::Full(principal, _)) = srv_auth::lookup(c, &tok, Utc::now())
        {
            return Ok(principal.user_id);
        }

        // 2. Otherwise check email + password (+ TOTP/recovery if enabled)
        //    behind the server's rate limiter and Argon2 hash cap.
        let email = form.email.trim().to_ascii_lowercase();
        if email.is_empty() || form.password.is_empty() {
            return Err(SyncError::new(
                StatusCode::UNAUTHORIZED,
                "bad_credentials",
                "Enter your email address and password.",
            ));
        }

        let now = Utc::now().timestamp();
        let addr_k = limiter::address_key(peer);
        let acct_k = limiter::account_key(&email);
        {
            let mut l = self.rt.limiter();
            if let Err(wait) = l.begin(&[(&addr_k, limiter::PER_ADDRESS), (&acct_k, limiter::PER_ACCOUNT)], now) {
                return Err(SyncError::new(StatusCode::TOO_MANY_REQUESTS, "rate_limited", limiter::wait_message(wait)));
            }
        }

        let Some(acct) = sstore::account_by_email(c, &email)? else {
            // Run dummy Argon2 check under hash cap to prevent timing oracle.
            let _guard = self.rt.hashing.clone().try_acquire_owned().map_err(|_| {
                SyncError::new(StatusCode::SERVICE_UNAVAILABLE, "busy", "Too many sign-ins at once; try again.")
            })?;
            let _ = crypto::verify_password(&form.password, crypto::dummy_hash());
            let mut l = self.rt.limiter();
            l.fail(&addr_k, now);
            l.fail(&acct_k, now);
            return Err(SyncError::new(
                StatusCode::UNAUTHORIZED,
                "bad_credentials",
                "That email or password didn't match.",
            ));
        };

        let Some(pw_hash) = acct.password_hash.as_deref() else {
            let _guard = self.rt.hashing.clone().try_acquire_owned().map_err(|_| {
                SyncError::new(StatusCode::SERVICE_UNAVAILABLE, "busy", "Too many sign-ins at once; try again.")
            })?;
            let _ = crypto::verify_password(&form.password, crypto::dummy_hash());
            let mut l = self.rt.limiter();
            l.fail(&addr_k, now);
            l.fail(&acct_k, now);
            return Err(SyncError::new(
                StatusCode::UNAUTHORIZED,
                "bad_credentials",
                "That email or password didn't match.",
            ));
        };

        let pw_ok = {
            let _guard = self.rt.hashing.clone().try_acquire_owned().map_err(|_| {
                SyncError::new(StatusCode::SERVICE_UNAVAILABLE, "busy", "Too many sign-ins at once; try again.")
            })?;
            crypto::verify_password(&form.password, pw_hash)
        };
        if !pw_ok {
            let mut l = self.rt.limiter();
            l.fail(&addr_k, now);
            l.fail(&acct_k, now);
            return Err(SyncError::new(
                StatusCode::UNAUTHORIZED,
                "bad_credentials",
                "That email or password didn't match.",
            ));
        }

        // Check two-factor authentication if enabled on this account, and
        // consume the matched TOTP step or recovery code so neither can be replayed.
        let tf = sstore::two_factor(c, &acct.id)?;
        if let Some(sealed) = tf.secret.as_deref() {
            let Some(raw_code) = form.code.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return Err(SyncError::new(
                    StatusCode::UNAUTHORIZED,
                    "two_factor_required",
                    "Enter your 6-digit authenticator code (or a recovery code).",
                ));
            };
            let secret_bytes = server::secrets::open(&self.rt.secrets(), sealed)
                .map_err(|_| SyncError::unavailable("Could not verify two-factor secret."))?;
            if let Some(step) = crypto::totp_check(&secret_bytes, raw_code, now, tf.last_step) {
                if let Some(svc) = &self.svc {
                    let uid = acct.id.clone();
                    let _ = svc.store().write(|tx| {
                        tx.execute(
                            "UPDATE credential SET totp_last_step = ?1 WHERE user_id = ?2",
                            rusqlite::params![step, uid],
                        )?;
                        Ok(())
                    });
                }
            } else {
                let code_hash = crypto::recovery_hash(raw_code);
                let rec_idx = tf.recovery.iter().position(|h| crypto::same(h, &code_hash));
                let Some(idx) = rec_idx else {
                    let mut l = self.rt.limiter();
                    l.fail(&addr_k, now);
                    l.fail(&acct_k, now);
                    return Err(SyncError::new(
                        StatusCode::UNAUTHORIZED,
                        "bad_code",
                        "That two-factor code didn't match.",
                    ));
                };
                if let Some(svc) = &self.svc {
                    let mut remaining = tf.recovery.clone();
                    remaining.remove(idx);
                    let json_codes = serde_json::to_string(&remaining).unwrap_or_else(|_| "[]".into());
                    let uid = acct.id.clone();
                    let _ = svc.store().write(|tx| {
                        tx.execute(
                            "UPDATE credential SET recovery_codes = ?1 WHERE user_id = ?2",
                            rusqlite::params![json_codes, uid],
                        )?;
                        Ok(())
                    });
                }
            }
        }

        let mut l = self.rt.limiter();
        l.clear(&addr_k);
        l.clear(&acct_k);
        Ok(acct.id)
    }
}

/// Installs [`ServerCredentials`] and S2 authority hooks on an authority `App`
/// (team server or LAN host).
pub fn install_authority(app: &App) {
    if let Some(rt) = server::runtime(app) {
        authority::settings(app).set_credentials(ServerCredentials::new(rt, app.service()));
    }
    crate::features::sync_s2::wiring::install_authority(app);
}

// ---------------------------------------------------------------------------
// 2. HTTPS / Pinned LAN Transport

const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_SYNC_BODY: usize = 32 << 20;

/// Real network transport for a joined team:
/// - LAN teams (`ca_pin: Some`): pinned strictly to the team's CA via L1's
///   `PinnedVerifier` and verified signed hello (`fetch_hello`).
/// - Public HTTPS servers (`ca_pin: None`): webpki public roots.
/// - Loopback `http://127.0.0.1:<port>` (dev/tests): plain HTTP on loopback only.
pub struct HttpsTransport {
    origin: String,
    host: String,
    port: u16,
    https: bool,
    ca_pin: Option<CaPin>,
    expected_key: Option<[u8; 32]>,
    expected_instance_id: Option<String>,
    rt: tokio::runtime::Handle,
}

impl HttpsTransport {
    pub fn for_team(team: &Team, rt: tokio::runtime::Handle) -> Result<Self> {
        let u = url::Url::parse(&team.origin).map_err(|_| invalid("Bad team origin"))?;
        let https = match u.scheme() {
            "https" => true,
            "http" => {
                let h = u.host_str().unwrap_or("");
                if !matches!(h, "127.0.0.1" | "localhost" | "[::1]") {
                    return Err(invalid("Plain HTTP is allowed only on loopback"));
                }
                false
            }
            _ => return Err(invalid("Team origin must be https://")),
        };
        let host = u
            .host_str()
            .ok_or_else(|| invalid("Team origin has no host"))?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let port = u.port_or_known_default().ok_or_else(|| invalid("Team origin has no port"))?;
        let ca_pin = team.ca_pin.as_deref().map(CaPin::from_b64url).transpose()?;
        let expected_key = team.instance_key_b64.as_deref().and_then(|k| unb64::<32>(k, "instance key").ok());
        Ok(Self {
            origin: team.origin.clone(),
            host,
            port,
            https,
            ca_pin,
            expected_key,
            expected_instance_id: team.instance_id.clone(),
            rt,
        })
    }

    fn resolve(&self) -> std::result::Result<SocketAddr, Unreachable> {
        if let Ok(ip) = self.host.parse::<IpAddr>() {
            return Ok(SocketAddr::new(ip, self.port));
        }
        (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|e| Unreachable(format!("DNS lookup failed for {}: {e}", self.host)))?
            .next()
            .ok_or_else(|| Unreachable(format!("No address for {}", self.host)))
    }

    fn tls_config(&self) -> std::result::Result<Arc<rustls::ClientConfig>, Unreachable> {
        if let Some(pin) = self.ca_pin {
            let v = Arc::new(PinnedVerifier::new(pin));
            return Ok(Arc::new(v.client_config()));
        }
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let cfg = rustls::ClientConfig::builder_with_provider(crate::features::lan::pin::provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| Unreachable(format!("TLS config: {e}")))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Arc::new(cfg))
    }

    fn host_header(&self) -> String {
        let default_port = if self.https { 443 } else { 80 };
        if self.port == default_port {
            if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() }
        } else if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn raw_http(&self, req: &SyncReq) -> std::result::Result<SyncRes, Unreachable> {
        self.raw_http_with(req, "application/json", &[]).map(|(res, _)| res)
    }

    /// One MCP message to the team's `/mcp` (Streamable HTTP): it must
    /// accept both JSON and an event stream, and carry the session the
    /// server gave at `initialize`. For `teambrew mcp --team`.
    pub fn post_mcp(
        &self,
        body: Vec<u8>,
        token: Option<&str>,
        session: Option<&str>,
    ) -> std::result::Result<McpReply, Unreachable> {
        let req = SyncReq::post("/mcp", token, super::protocol::PROTOCOL, body);
        let extra: Vec<(&str, &str)> = session.map(|s| vec![("Mcp-Session-Id", s)]).unwrap_or_default();
        let (res, head) = self.raw_http_with(&req, "application/json, text/event-stream", &extra)?;
        let header = |name: &str| {
            head.split("\r\n").skip(1).find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
            })
        };
        let event_stream = header("content-type").is_some_and(|c| c.starts_with("text/event-stream"));
        let body = if event_stream { sse_data(&res.body) } else { res.body };
        Ok(McpReply { status: res.status, session: header("mcp-session-id"), body })
    }

    fn raw_http_with(
        &self,
        req: &SyncReq,
        accept: &str,
        extra: &[(&str, &str)],
    ) -> std::result::Result<(SyncRes, String), Unreachable> {
        let has_ctl = |s: &str| s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0);
        if has_ctl(&req.path)
            || req.token.as_deref().is_some_and(has_ctl)
            || extra.iter().any(|(k, v)| has_ctl(k) || has_ctl(v))
        {
            return Err(Unreachable("Invalid control characters in sync request".into()));
        }
        let mut extra_lines = String::new();
        for (k, v) in extra {
            extra_lines.push_str(&format!("{k}: {v}\r\n"));
        }
        let accept = accept.to_string();
        let sock = self.resolve()?;
        let host_hdr = self.host_header();
        let host = self.host.clone();
        let https = self.https;
        let tls_cfg = if https { Some(self.tls_config()?) } else { None };
        let method = req.method;
        let path = req.path.clone();
        let token = req.token.clone();
        let proto = req.protocol;
        let body = req.body.clone();

        self.rt.block_on(async move {
            let fut = async {
                let mut raw = format!(
                    "{method} {path} HTTP/1.1\r\nHost: {host_hdr}\r\nAccept: {accept}\r\n{PROTOCOL_HEADER}: {proto}\r\nConnection: close\r\n{extra_lines}"
                );
                if let Some(t) = &token {
                    raw.push_str(&format!("Authorization: Bearer {t}\r\n"));
                }
                if let Some(b) = &body {
                    raw.push_str("Content-Type: application/json\r\n");
                    raw.push_str(&format!("Content-Length: {}\r\n", b.len()));
                }
                raw.push_str("\r\n");

                let tcp = TcpStream::connect(sock).await.map_err(|e| Unreachable(e.to_string()))?;
                let mut buf = Vec::new();
                if let Some(cfg) = tls_cfg {
                    let sni = ServerName::try_from(host.clone())
                        .map_err(|_| Unreachable(format!("Bad TLS server name: {host}")))?;
                    let mut tls = TlsConnector::from(cfg)
                        .connect(sni, tcp)
                        .await
                        .map_err(|e| Unreachable(format!("TLS handshake failed: {e}")))?;
                    tls.write_all(raw.as_bytes()).await.map_err(|e| Unreachable(e.to_string()))?;
                    if let Some(b) = &body {
                        tls.write_all(b).await.map_err(|e| Unreachable(e.to_string()))?;
                    }
                    tls.flush().await.map_err(|e| Unreachable(e.to_string()))?;
                    (&mut tls)
                        .take(MAX_SYNC_BODY as u64)
                        .read_to_end(&mut buf)
                        .await
                        .map_err(|e| Unreachable(e.to_string()))?;
                } else {
                    let mut tcp = tcp;
                    tcp.write_all(raw.as_bytes()).await.map_err(|e| Unreachable(e.to_string()))?;
                    if let Some(b) = &body {
                        tcp.write_all(b).await.map_err(|e| Unreachable(e.to_string()))?;
                    }
                    tcp.flush().await.map_err(|e| Unreachable(e.to_string()))?;
                    (&mut tcp)
                        .take(MAX_SYNC_BODY as u64)
                        .read_to_end(&mut buf)
                        .await
                        .map_err(|e| Unreachable(e.to_string()))?;
                }
                let (status, out) = parse_response(&buf).map_err(|e| Unreachable(e.to_string()))?;
                let head_end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                Ok((SyncRes { status, body: out }, head))
            };
            tokio::time::timeout(HTTP_TIMEOUT, fut)
                .await
                .map_err(|_| Unreachable(format!("{sock} did not answer in time")))?
        })
    }
}

/// What `/mcp` answered: its status, the session id it gave, and the
/// JSON-RPC body (from an event stream, its data lines).
#[derive(Clone, Debug)]
pub struct McpReply {
    pub status: u16,
    pub session: Option<String>,
    pub body: Vec<u8>,
}

/// The JSON messages in a `text/event-stream` body, one per line.
fn sse_data(body: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(body);
    let mut out = String::new();
    for event in text.split("\n\n") {
        let data: Vec<&str> = event.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim_start).collect();
        if !data.is_empty() && !data.iter().all(|d| d.is_empty()) {
            out.push_str(&data.join("\n"));
            out.push('\n');
        }
    }
    out.into_bytes()
}

impl Transport for HttpsTransport {
    fn hello(&self) -> std::result::Result<Hello, Unreachable> {
        let sock = self.resolve()?;
        if let Some(pin) = self.ca_pin {
            let host = self.host.clone();
            let expected_key = self.expected_key;
            let expected_id = self.expected_instance_id.clone();
            let (ans, verified) = self
                .rt
                .block_on(
                    async move { fetch_hello(sock, &host, pin, expected_key.as_ref(), expected_id.as_deref()).await },
                )
                .map_err(|e| Unreachable(e.to_string()))?;
            return Ok(Hello {
                instance_id: verified.instance_id,
                epoch: Epoch { counter: verified.epoch.counter as i64, nonce: verified.epoch.nonce },
                public_url: ans.hello.public_url,
                moved_to: None,
                app_version: crate::ops::upgrade::VERSION.to_string(),
                sync_protocols: ProtocolRange::served(),
            });
        }
        // Public HTTPS or loopback HTTP server: read `/api/instance`.
        let res = self.raw_http(&SyncReq::get("/api/instance", None, super::protocol::PROTOCOL))?;
        if res.status != 200 {
            return Err(Unreachable(format!("{} answered {} on /api/instance", self.origin, res.status)));
        }
        let v: Value = serde_json::from_slice(&res.body).map_err(|e| Unreachable(e.to_string()))?;
        let instance_id = v["instance_id"]
            .as_str()
            .ok_or_else(|| Unreachable("Missing instance_id in /api/instance".into()))?
            .to_string();
        if let Some(expected) = &self.expected_instance_id
            && expected != &instance_id
        {
            return Err(Unreachable(format!("{} answered with a different workspace id ({instance_id})", self.origin)));
        }
        let counter = v["epoch"]["counter"].as_i64().or_else(|| v["epoch_counter"].as_i64()).unwrap_or(0);
        let nonce = v["epoch"]["nonce"].as_str().or_else(|| v["epoch_nonce"].as_str()).unwrap_or("").to_string();
        let min = v["sync_protocols"]["min"].as_u64().unwrap_or(1) as u32;
        let max = v["sync_protocols"]["max"].as_u64().unwrap_or(super::protocol::PROTOCOL as u64) as u32;
        let app_version = v["app_version"]
            .as_str()
            .or_else(|| v["version"].as_str())
            .unwrap_or(crate::ops::upgrade::VERSION)
            .to_string();
        Ok(Hello {
            instance_id,
            epoch: Epoch { counter, nonce },
            public_url: v["public_url"].as_str().map(str::to_string),
            moved_to: v["moved_to"].as_str().map(str::to_string),
            app_version,
            sync_protocols: ProtocolRange { min, max },
        })
    }

    fn send(&self, req: SyncReq) -> std::result::Result<SyncRes, Unreachable> {
        self.raw_http(&req)
    }

    fn kept_on(&self) -> String {
        self.origin.trim_start_matches("https://").trim_start_matches("http://").to_string()
    }
}

// ---------------------------------------------------------------------------
// 3. Desktop Local Sync Manager & `/api/sync/local/...` routes

struct RunningWorker {
    worker: Arc<Mutex<TeamWorker>>,
    stop: Arc<AtomicBool>,
    nudge: std::sync::mpsc::Sender<()>,
}

#[derive(Default)]
pub struct LocalManager {
    workers: Mutex<HashMap<String, RunningWorker>>,
    views: Mutex<HashMap<String, Arc<ViewHandle>>>,
    copies: Mutex<HashMap<String, Arc<crate::features::sync_s2::client::TeamCopy>>>,
}

struct WorkerPull {
    nudge: std::sync::mpsc::Sender<()>,
}

impl crate::features::sync_s2::client::ConfirmedCopy for WorkerPull {
    fn pull(&self) -> std::result::Result<bool, crate::features::sync_s2::client::CallError> {
        let _ = self.nudge.send(());
        Ok(true)
    }
}

impl LocalManager {
    pub fn stop_all(&self) {
        let mut g = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        for (_, rw) in g.drain() {
            rw.stop.store(true, Ordering::SeqCst);
            let _ = rw.nudge.send(());
        }
        let mut vg = self.views.lock().unwrap_or_else(|e| e.into_inner());
        for (_, vh) in vg.drain() {
            vh.task.abort();
        }
    }

    fn ensure_s2_copy(
        &self,
        app: &Arc<App>,
        team: &Team,
        iid: &str,
        storage: TokenStorage,
        rt_handle: tokio::runtime::Handle,
    ) -> Option<Arc<crate::features::sync_s2::client::TeamCopy>> {
        {
            let cg = self.copies.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = cg.get(iid) {
                return Some(c.clone());
            }
        }
        let paths_s1 = Paths::new(&app.dir, iid).ok()?;
        let cfg = CopySettings::load(&paths_s1).ok().flatten()?;
        if !paths_s1.replica().exists() {
            return None;
        }
        let user_id = cfg.user_id.clone()?;
        let device_id = cfg.device_id.clone()?;
        let level = cfg.level.map(|l| l.as_str()).unwrap_or("read_only").to_string();
        let transport: Arc<dyn Transport> = Arc::new(HttpsTransport::for_team(team, rt_handle).ok()?);
        let secrets = keyring::store_for(&app.dir, storage).ok()?;
        let push_tr =
            Arc::new(crate::features::sync_s2::wiring::HttpPushTransport::new(iid.to_string(), transport, secrets));
        let nudge = {
            let g = self.workers.lock().unwrap_or_else(|e| e.into_inner());
            g.get(&team.id).map(|rw| rw.nudge.clone())?
        };
        let confirmed = Arc::new(WorkerPull { nudge });
        let dev =
            crate::features::sync_s2::hooks::DeviceIdentity { device_id, user_id, name: "This computer".into(), level };
        let paths_s2 = crate::features::sync_s2::client::Paths::new(&app.dir, iid).ok()?;
        let copy = Arc::new(
            crate::features::sync_s2::client::TeamCopy::open(
                paths_s2,
                &team.name,
                dev,
                confirmed,
                push_tr,
                crate::features::sync_s2::wiring::real_hooks(),
            )
            .ok()?,
        );
        self.copies.lock().unwrap_or_else(|e| e.into_inner()).insert(iid.to_string(), copy.clone());
        if let Some(rw) = self.workers.lock().unwrap_or_else(|e| e.into_inner()).get(&team.id)
            && let Ok(mut w) = rw.worker.lock()
        {
            w.set_s2(copy.clone());
        }
        Some(copy)
    }

    fn open_or_get_worker(
        &self,
        app: &Arc<App>,
        team: &Team,
        storage: TokenStorage,
        rt_handle: tokio::runtime::Handle,
    ) -> Result<Arc<Mutex<TeamWorker>>> {
        let mut g = self.workers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rw) = g.get(&team.id) {
            return Ok(rw.worker.clone());
        }
        let transport = Arc::new(HttpsTransport::for_team(team, rt_handle)?);
        let iid = match &team.instance_id {
            Some(id) => id.clone(),
            None => transport.hello().map_err(|e| Error::Refused(e.0))?.instance_id,
        };
        let secrets = keyring::store_for(&app.dir, storage)?;
        let mut w = TeamWorker::open(&app.dir, &iid, transport, secrets)?;
        let emit_notify: super::client::engine::Notify = Arc::new(|st| {
            crate::api::desktop::emit(super::client::engine::status_message(st));
        });
        w.set_notify(emit_notify);
        let worker = Arc::new(Mutex::new(w));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        // Background periodic sync thread (low-overhead sequential loop).
        let w_bg = worker.clone();
        let stop_bg = stop.clone();
        std::thread::spawn(move || {
            loop {
                if stop_bg.load(Ordering::SeqCst) {
                    break;
                }
                let _ = rx.recv_timeout(Duration::from_secs(30));
                if stop_bg.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(mut guard) = w_bg.lock() {
                    let _ = guard.step();
                }
            }
        });
        g.insert(team.id.clone(), RunningWorker { worker: worker.clone(), stop, nudge: tx });
        Ok(worker)
    }
}

/// Runs S1 desktop startup housekeeping (`client::tidy`) and resumes any
/// previously enabled offline copy workers.
pub fn start_desktop(app: &Arc<App>) {
    let dir = app.dir.clone();
    let app2 = app.clone();
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let _ = client::tidy(&dir);
        let Ok(list) = teams::list(&dir) else { return };
        for t in list {
            let Some(iid) = t.instance_id.as_deref() else { continue };
            let Ok(paths) = Paths::new(&dir, iid) else { continue };
            if let Ok(Some(cfg)) = CopySettings::load(&paths)
                && cfg.choice != Choice::Off
            {
                let _ = app2.slices.sync_s1.local.open_or_get_worker(&app2, &t, cfg.token_storage, handle.clone());
            }
        }
    });
}

fn require_desktop(app: &App) -> Result<(), ApiError> {
    if app.kind != AppKind::Desktop {
        return Err(ApiError(Error::NotFound("route")));
    }
    Ok(())
}

pub fn local_routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/sync/local/teams/{id}/status", get(local_status))
        .route("/api/sync/local/teams/{id}/enable", post(local_enable))
        .route("/api/sync/local/teams/{id}/off", post(local_turn_off))
        .route("/api/sync/local/teams/{id}/view", post(local_start_view))
        .route("/api/sync/local/teams/{id}/export-lost", get(local_export_lost))
        .route("/api/sync/local/move-and-sync", post(local_move_and_sync))
        .route("/api/sync/local/link-server", post(local_link_server))
}

async fn local_status(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    require_desktop(&app)?;
    let dir = app.dir.clone();
    let team = blocking(move || teams::get(&dir, &id)).await?;
    let dir2 = app.dir.clone();
    let st = blocking(move || {
        if let Some(iid) = team.instance_id.as_deref()
            && let Ok(paths) = Paths::new(&dir2, iid)
            && let Ok(Some(cfg)) = CopySettings::load(&paths)
        {
            return Ok(json!({
                "team_id": team.id,
                "team": team.name,
                "instance_id": cfg.instance_id,
                "choice": cfg.choice,
                "level": cfg.level,
                "state": cfg.state,
                "reachable": cfg.reachable.unwrap_or(false),
                "as_of": cfg.last_contact_at,
                "message": cfg.message,
                "why_not": cfg.why_not,
                "lost": cfg.lost,
                "archives": cfg.archives,
                "token_storage": cfg.token_storage,
            }));
        }
        Ok(json!({
            "team_id": team.id,
            "team": team.name,
            "instance_id": team.instance_id,
            "choice": Choice::Off,
            "level": Value::Null,
            "state": CopyState::Off,
            "reachable": team.reachable.unwrap_or(false),
            "as_of": Value::Null,
            "message": Value::Null,
            "why_not": Value::Null,
            "lost": Value::Null,
            "archives": [],
            "token_storage": TokenStorage::Keyring,
        }))
    })
    .await?;
    Ok(Json(st))
}

#[derive(Deserialize)]
struct EnableBody {
    email: String,
    password: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    choice: Option<Choice>,
    #[serde(default)]
    token_storage: Option<TokenStorage>,
}

async fn local_enable(State(app): State<Arc<App>>, Path(id): Path<String>, Json(b): Json<EnableBody>) -> ApiResult {
    require_desktop(&app)?;
    let dir = app.dir.clone();
    let team = blocking(move || teams::get(&dir, &id)).await?;
    let storage = b.token_storage.unwrap_or(TokenStorage::File);
    let choice = b.choice.unwrap_or(Choice::ReadOnly);
    let device_name = b.device_name.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| {
        #[cfg(windows)]
        let raw = std::env::var("COMPUTERNAME").ok();
        #[cfg(not(windows))]
        let raw = std::fs::read_to_string("/etc/hostname").ok();
        raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "This computer".into())
    });
    let form =
        SignInForm { email: b.email, password: b.password, code: b.code, device_name, choice, token_storage: storage };
    let app2 = app.clone();
    let handle = tokio::runtime::Handle::current();
    let status: TeamStatus = blocking(move || {
        let w = app2.slices.sync_s1.local.open_or_get_worker(&app2, &team, storage, handle)?;
        let mut guard = w.lock().unwrap_or_else(|e| e.into_inner());
        let st = guard.sign_in(&form).map_err(|e| match e {
            SignInError::Unreachable(m) => Error::Refused(m),
            SignInError::Refused(body) => Error::Refused(body.error),
            SignInError::Local(err) => err,
        })?;
        // Run one immediate pull/snapshot step so the copy is ready right away.
        let st = if st.state == CopyState::Building { guard.step() } else { st };
        Ok(st)
    })
    .await?;
    to_json(status)
}

async fn local_turn_off(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    require_desktop(&app)?;
    let dir = app.dir.clone();
    let team = blocking(move || teams::get(&dir, &id)).await?;
    let app2 = app.clone();
    let handle = tokio::runtime::Handle::current();
    let st = blocking(move || {
        let storage = team
            .instance_id
            .as_deref()
            .and_then(|iid| Paths::new(&app2.dir, iid).ok())
            .and_then(|p| CopySettings::load(&p).ok().flatten())
            .map(|s| s.token_storage)
            .unwrap_or(TokenStorage::File);
        if let Ok(w) = app2.slices.sync_s1.local.open_or_get_worker(&app2, &team, storage, handle) {
            let mut guard = w.lock().unwrap_or_else(|e| e.into_inner());
            let st = guard.turn_off();
            return Ok(st);
        }
        Ok(TeamStatus {
            team_id: team.id,
            team: team.name,
            instance_id: team.instance_id.unwrap_or_default(),
            choice: Choice::Off,
            level: None,
            state: CopyState::Off,
            reachable: false,
            as_of: None,
            message: None,
            why_not: None,
            lost: None,
            pending: 0,
            held: 0,
            failed: 0,
        })
    })
    .await?;
    to_json(st)
}

async fn local_start_view(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    require_desktop(&app)?;
    let dir = app.dir.clone();
    let team = blocking(move || teams::get(&dir, &id)).await?;
    let iid = team
        .instance_id
        .clone()
        .ok_or_else(|| ApiError(Error::Refused("No offline copy is set up for this team yet.".into())))?;
    {
        let vg = app.slices.sync_s1.local.views.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(vh) = vg.get(&iid) {
            return Ok(Json(json!({
                "team_id": team.id,
                "instance_id": iid,
                "port": vh.port,
                "url": format!("http://127.0.0.1:{}/", vh.port),
            })));
        }
    }
    let storage = Paths::new(&app.dir, &iid)
        .ok()
        .and_then(|p| CopySettings::load(&p).ok().flatten())
        .map(|s| s.token_storage)
        .unwrap_or(TokenStorage::File);
    let app2 = app.clone();
    let team_c = team.clone();
    let iid_c = iid.clone();
    let handle = tokio::runtime::Handle::current();
    let s2_copy = tokio::task::spawn_blocking(move || {
        let _ = app2.slices.sync_s1.local.open_or_get_worker(&app2, &team_c, storage, handle.clone());
        app2.slices.sync_s1.local.ensure_s2_copy(&app2, &team_c, &iid_c, storage, handle)
    })
    .await
    .ok()
    .flatten();
    let vh = Arc::new(view::start_view_with_copy(app.lock.clone(), &iid, s2_copy).await?);
    let port = vh.port;
    let secret = vh.secret.clone();
    app.slices.sync_s1.local.views.lock().unwrap_or_else(|e| e.into_inner()).insert(iid.clone(), vh);
    // Tell Electron about the copy view's port and per-view secret.
    crate::api::desktop::emit(json!({
        "event": "sync.view",
        "team_id": team.id,
        "instance_id": iid,
        "port": port,
        "url": format!("http://127.0.0.1:{port}/"),
        "secret": secret,
    }));
    Ok(Json(json!({
        "team_id": team.id,
        "instance_id": iid,
        "port": port,
        "url": format!("http://127.0.0.1:{port}/"),
    })))
}

async fn local_export_lost(State(app): State<Arc<App>>, Path(id): Path<String>) -> Result<Response, ApiError> {
    require_desktop(&app)?;
    let dir = app.dir.clone();
    let team = blocking(move || teams::get(&dir, &id)).await?;
    let iid = team
        .instance_id
        .ok_or_else(|| ApiError(Error::Refused("No offline copy archive exists for this team.".into())))?;
    let dir2 = app.dir.clone();
    let bytes = blocking(move || {
        let paths = Paths::new(&dir2, &iid)?;
        let cfg =
            CopySettings::load(&paths)?.ok_or_else(|| Error::Refused("No offline copy settings found.".into()))?;
        let arch = cfg.archives.last().ok_or_else(|| Error::Refused("No archived offline copy to export.".into()))?;
        let full = dir2.join(&arch.file);
        let report = super::client::archive::export_lost(&full, &paths.replica(), &team.name)?;
        Ok(serde_json::to_vec_pretty(&report)?)
    })
    .await?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json".to_string()),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"teambrew-what-server-lost.json\"".to_string()),
        ],
        Body::from(bytes),
    )
        .into_response())
}

#[derive(Deserialize)]
struct MoveAndSyncBody {
    /// One-time import link from a fresh team server (`https://<host>/setup-import#token=...`).
    import_link: String,
    #[serde(default)]
    name: Option<String>,
}

/// "Move and keep a synced copy" (2.4): exports the desktop workspace, uploads
/// it to the fresh server via the one-time import link, locks this copy
/// read-only, and adds the server to `teams.json`.
async fn local_move_and_sync(State(app): State<Arc<App>>, Json(b): Json<MoveAndSyncBody>) -> ApiResult {
    require_desktop(&app)?;
    let link = b.import_link.trim().to_string();
    let (before, frag) = link
        .split_once('#')
        .ok_or_else(|| ApiError(invalid("Paste the full one-time import link including #token=...")))?;
    let token = frag
        .split('&')
        .find_map(|kv| kv.strip_prefix("token="))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(invalid("The import link is missing #token=...")))?
        .to_string();
    let (_, _, origin) = parse_host_port(before)?;

    let svc = crate::api::handlers::service(&app)?;
    let dir = app.dir.clone();
    let tar_bytes = blocking(move || {
        let rep = crate::ops::backup::backup(&dir, None)?;
        Ok(std::fs::read(&rep.path)?)
    })
    .await?;
    let tmp_team = Team {
        id: "move-upload".into(),
        name: b.name.clone().unwrap_or_else(|| origin.clone()),
        origin: origin.clone(),
        url: format!("{origin}/"),
        added_at: crate::clock::now(),
        opened_at: None,
        ca_pin: None,
        ca_fingerprint: None,
        instance_id: None,
        instance_key_b64: None,
        alt_addresses: Vec::new(),
        local_name: None,
        reachable: None,
        last_reachable_at: None,
        moved_to: None,
    };
    let handle = tokio::runtime::Handle::current();
    let origin_c = origin.clone();
    blocking(move || {
        let tr = HttpsTransport::for_team(&tmp_team, handle)?;
        let res = tr
            .send(SyncReq {
                method: "POST",
                path: "/api/sync/v1/import-upload".into(),
                token: Some(token),
                protocol: super::protocol::PROTOCOL,
                body: Some(tar_bytes),
            })
            .map_err(|e| Error::Refused(format!("Could not upload to {origin_c}: {}", e.0)))?;
        if res.status != 200 {
            let msg = String::from_utf8_lossy(&res.body);
            return Err(Error::Refused(format!("The server refused the upload ({}): {msg}", res.status)));
        }
        Ok(())
    })
    .await?;

    // Lock the local copy read-only only AFTER the server accepted the upload.
    let origin2 = origin.clone();
    blocking(move || {
        let actor = crate::service::Actor { user_id: None, via: crate::service::Via::App, agent: None };
        svc.command(&actor, None, |w| crate::features::moves::service::lock(w, Some(&origin2)))?;
        Ok(())
    })
    .await?;

    let dir2 = app.dir.clone();
    let team = blocking(move || teams::add(&dir2, &origin, b.name.as_deref())).await?;
    to_json(json!({ "ok": true, "team": team }))
}

#[derive(Deserialize)]
struct LinkServerBody {
    address: String,
    email: String,
    password: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    token_storage: Option<TokenStorage>,
}

/// "Link this computer to the server" (2.6): for a locked desktop workspace
/// that was moved to a server, adds the team and starts a read-only offline copy.
async fn local_link_server(State(app): State<Arc<App>>, Json(b): Json<LinkServerBody>) -> ApiResult {
    require_desktop(&app)?;
    let dir = app.dir.clone();
    let addr = b.address.clone();
    let team = blocking(move || teams::add(&dir, &addr, None)).await?;
    let team_id = team.id.clone();
    let enable = EnableBody {
        email: b.email,
        password: b.password,
        code: b.code,
        device_name: b.device_name,
        choice: Some(Choice::ReadOnly),
        token_storage: b.token_storage,
    };
    local_enable(State(app), Path(team_id), Json(enable)).await
}
