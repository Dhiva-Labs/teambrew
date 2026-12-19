//! The two-listener desktop host runtime (`crewline serve --hosted`, and
//! `crewline serve --desktop` when `<data>/hosted/` is active; plan 2.1, 2.7,
//! section 10).
//!
//! Listener 1 (localhost desktop): `http://127.0.0.1:<port>`, guarded by the
//! per-launch secret on stdin, acting as the workspace owner.
//! Listener 2 (LAN HTTPS): bound only to private addresses on approved
//! networks via [`LanRunner`], with built-in TLS, sign-in, rate limits, the
//! Argon2 hash cap, idle timeout, total-connection cap, `/mcp` (http tokens
//! only), and refusing `stdio` tokens in any bearer spelling.

use std::io::{BufRead, Read};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::Utc;
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::Mutex;

use super::backup::{BackupTrigger, run_host_backup};
use super::host::{RetiredNotice, SETTING_RETIRED_NOTICE, hosted_dir};
use super::identity::{Epoch, InstanceKey, unb64};
use super::listener::{DEFAULT_HASH_CAP, LanHooks, LanLimits, PeerAddr, RequestGate, TokenChannels};
use super::net::{NetSource, SystemNet};
use super::runner::{LanRunner, RunnerConfig, SharingStatus};
use super::service as lan_svc;
use super::tls::{CaOptions, TlsManager};
use super::{InstanceInfo, LanState};
use crate::api::desktop::emit;
use crate::api::{self, App, AppKind, Mode};
use crate::config::{self, Storage};
use crate::db::{self, Store, migrate};
use crate::error::{Error, Result};
use crate::features::ai::tokens;
use crate::features::server::config::{Input, ServerConfig};
use crate::features::server::{
    Runtime as ServerRuntime, limiter, secrets as ssecrets, serve as sserve, store as sstore,
};
use crate::ops::{self, DataLock, RunInfo, db_path, upgrade};
use crate::service::Service;

/// Options for `crewline serve --hosted`.
pub struct HostedOptions {
    pub data_dir: PathBuf,
    pub port: Option<u16>,
    pub lan_port: Option<u16>,
    pub allow_network_fs: bool,
}

/// Checks bearer tokens on the LAN listener against the database: refuses
/// any `stdio` token (D9) regardless of bearer header spelling.
pub struct DbTokenChannels {
    svc: Arc<Service>,
}

impl DbTokenChannels {
    pub fn new(svc: Arc<Service>) -> Arc<Self> {
        Arc::new(Self { svc })
    }
}

impl TokenChannels for DbTokenChannels {
    fn is_stdio(&self, bearer_token: &str) -> bool {
        if !tokens::well_formed(bearer_token) {
            return false;
        }
        let hash = tokens::hash(bearer_token);
        self.svc
            .store()
            .read(|c| {
                let ch: Option<String> = c
                    .query_row("SELECT channel FROM api_token WHERE token_hash = ?1", [&hash], |r| r.get(0))
                    .optional()?;
                Ok(ch.as_deref() == Some("stdio"))
            })
            .unwrap_or(false)
    }
}

/// Per-request rate limit gate on the LAN listener (for open unauthenticated
/// endpoints like `/api/lan/fence` and sign-in flood protection).
pub struct LanRequestGate {
    server_rt: Arc<ServerRuntime>,
}

impl LanRequestGate {
    pub fn new(server_rt: Arc<ServerRuntime>) -> Arc<Self> {
        Arc::new(Self { server_rt })
    }
}

impl RequestGate for LanRequestGate {
    fn check(&self, parts: &Parts, peer: SocketAddr) -> Option<Response> {
        let path = parts.uri.path();
        let ip = Some(peer.ip());
        let now = Utc::now().timestamp();
        // Fence endpoint is open (verified cryptographically); rate-limit per peer IP.
        if parts.method == Method::POST && path == "/api/lan/fence" {
            let key = format!("fence:{}", peer.ip());
            let mut l = self.server_rt.limiter();
            if let Err(wait) = l.begin(&[(&key, limiter::LINKS_PER_ADDRESS)], now) {
                return Some((StatusCode::TOO_MANY_REQUESTS, limiter::wait_message(wait)).into_response());
            }
            return None;
        }
        // Pre-check address ban on sign-in / invite / reset endpoints before reading bodies.
        if parts.method == Method::POST && matches!(path, "/api/auth/signin" | "/api/auth/two-factor") {
            let key = limiter::address_key(ip);
            if let Some(wait) = self.server_rt.limiter().wait(&key, limiter::PER_ADDRESS, now) {
                return Some((StatusCode::TOO_MANY_REQUESTS, limiter::wait_message(wait)).into_response());
            }
        }
        None
    }
}

/// Builds the default [`LanHooks`] for a desktop host (with optional custom limits for tests).
pub fn build_lan_hooks(svc: Arc<Service>, server_rt: Arc<ServerRuntime>, limits: LanLimits) -> LanHooks {
    LanHooks {
        gate: Some(LanRequestGate::new(server_rt.clone())),
        tokens: Some(DbTokenChannels::new(svc)),
        hash_cap: server_rt.hashing.clone(),
        limits,
    }
}

/// Opens `<data>/hosted/crewline.db` for a desktop host (`mode = 'server'`,
/// `hosted_by = 'desktop_app'`), migrating with a snapshot first if needed.
pub fn open_desktop_host(lock: &DataLock) -> Result<Store> {
    let dir = lock.dir();
    let path = db_path(dir);
    if !path.exists() {
        return Err(Error::Refused(format!(
            "{} holds no hosted workspace. Turn on \"Share on my network\" in the app first.",
            dir.display()
        )));
    }
    let mut conn = db::connect(&path)?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    config::tighten_file(&path)?;
    match migrate::plan(&conn)? {
        migrate::Plan::Newer { file, .. } => return Err(migrate::newer(file)),
        migrate::Plan::Empty => return Err(Error::Refused("the hosted database has no schema".into())),
        migrate::Plan::Upgrade { from, to } => {
            upgrade::snapshot_before_upgrade(dir, &conn, from, to)?;
            migrate::apply(&mut conn, to)?;
            eprintln!("crewline: upgraded hosted workspace from schema {from} to {to}");
        }
        migrate::Plan::UpToDate => {}
    }
    upgrade::check_open_file(&conn, "server")?;
    let hosted_by: Option<String> = conn.query_row("SELECT hosted_by FROM instance LIMIT 1", [], |r| r.get(0))?;
    if hosted_by.as_deref() != Some("desktop_app") {
        return Err(Error::Refused(format!(
            "This server file has hosted_by={:?}; `serve --hosted` opens only desktop host workspaces.",
            hosted_by
        )));
    }
    drop(conn);
    let store = Store::open(&path)?;
    store.set_synchronous_full()?;
    Ok(store)
}

/// Live runtime held on `app.slices.lan` while a desktop host is running.
pub struct HostRuntime {
    pub desktop_dir: PathBuf,
    pub hosted_dir: PathBuf,
    pub tls: Arc<TlsManager>,
    pub lan_app: Arc<App>,
    pub runner: Mutex<Option<LanRunner>>,
    pub net_source: Arc<dyn NetSource>,
    pub lan_hooks: LanHooks,
    pub port: u16,
    pub test_bind: Option<IpAddr>,
    pub emit_stdout: bool,
}

impl HostRuntime {
    pub async fn status(&self) -> SharingStatus {
        let g = self.runner.lock().await;
        match g.as_ref() {
            Some(r) => r.status().borrow().clone(),
            None => SharingStatus::Stopped,
        }
    }

    pub async fn snapshot(&self) -> super::net::NetworkSnapshot {
        let g = self.runner.lock().await;
        match g.as_ref() {
            Some(r) => r.snapshot(),
            None => self.net_source.snapshot().unwrap_or_default(),
        }
    }

    pub async fn pause(&self) {
        if let Some(r) = self.runner.lock().await.as_ref() {
            r.pause().await;
        }
    }

    pub async fn resume(&self) {
        if let Some(r) = self.runner.lock().await.as_ref() {
            r.resume().await;
        }
    }

    pub async fn approve_network(&self, net: super::net::ApprovedNetwork) {
        if let Some(r) = self.runner.lock().await.as_ref() {
            r.approve(net).await;
        }
    }

    pub async fn remove_approved_network(&self, ip: Ipv4Addr, mac: String) {
        if let Some(r) = self.runner.lock().await.as_ref() {
            r.remove_approved(ip, mac).await;
        }
    }

    pub async fn set_share_options(&self, opts: super::net::ShareOptions) {
        if let Some(r) = self.runner.lock().await.as_ref() {
            r.set_share_options(opts).await;
        }
    }

    pub async fn switch_to_retired(&self, notice: RetiredNotice) {
        self.lan_app.slices.lan.set_retired(Some(notice.clone()));
        let r = retired_router(self.lan_app.clone());
        let reason = notice.reason.clone();
        if let Some(runner) = self.runner.lock().await.as_ref() {
            runner.retire(r, reason).await;
        }
    }

    pub async fn stop_sharing_now(&self) {
        let taken = self.runner.lock().await.take();
        if let Some(r) = taken {
            r.stop().await;
        }
        self.lan_app.slices.lan.set_allowlist(None);
        if self.emit_stdout {
            emit(json!({ "event": "sharing", "active": false, "status": "stopped" }));
        }
    }

    /// Starts (or restarts) the LAN runner from the current DB state.
    pub async fn start_runner(&self) -> Result<()> {
        let svc = self.lan_app.service().ok_or_else(|| Error::Refused("the hosted workspace is not open".into()))?;
        let (lan_inst, lock, retired) = svc.store().read(|c| {
            let l = lan_svc::load(c)?;
            let lk = crate::features::moves::lock_state(c)?;
            let ret: Option<RetiredNotice> =
                sstore::setting(c, SETTING_RETIRED_NOTICE)?.and_then(|v| serde_json::from_value(v).ok());
            Ok((l, lk, ret))
        })?;

        if lock.as_ref().is_some_and(|l| l.reason == "superseded") {
            return Ok(());
        }

        let is_retired = lock.as_ref().is_some_and(|l| l.reason == "moved" || l.reason == "made_local");
        let (router, owner_paused, retired_reason) = if is_retired {
            let notice = retired.unwrap_or(RetiredNotice {
                reason: lock.as_ref().map(|l| l.reason.clone()).unwrap_or_else(|| "moved".into()),
                moved_to: lock.as_ref().and_then(|l| l.moved_to.clone()),
                notice: None,
                at: crate::clock::now(),
            });
            self.lan_app.slices.lan.set_retired(Some(notice.clone()));
            (retired_router(self.lan_app.clone()), false, Some(notice.reason))
        } else {
            self.lan_app.slices.lan.set_retired(None);
            let paused =
                lan_inst.sharing == lan_svc::Sharing::Paused && lan_inst.paused_by == Some(lan_svc::PausedBy::Owner);
            (sserve::router(self.lan_app.clone()), paused, None)
        };

        let cfg = RunnerConfig {
            port: lan_inst.port.unwrap_or(self.port),
            share: lan_inst.share,
            approved: lan_inst.approved_networks,
            local_name: super::tls::local_hostname(),
            extra_hosts: vec![],
            poll: Duration::from_secs(if self.test_bind.is_some() { 1 } else { 2 }),
            test_bind: self.test_bind,
        };
        let runner = LanRunner::spawn(
            cfg,
            self.tls.clone(),
            router,
            self.lan_hooks.clone(),
            self.net_source.clone(),
            owner_paused,
        );
        if let Some(reason) = retired_reason {
            runner.retire(retired_router(self.lan_app.clone()), reason).await;
        }
        self.lan_app.slices.lan.set_allowlist(Some(runner.host_allowlist()));
        self.lan_app.slices.lan.set_lan_port(Some(self.port));

        // Watch status changes: emit stdout events for Electron shell & record last reachable.
        let mut rx = runner.status();
        let emit_stdout = self.emit_stdout;
        let svc_w = svc.clone();
        tokio::spawn(async move {
            loop {
                let status = rx.borrow().clone();
                let (active, label) = match &status {
                    SharingStatus::Sharing { .. } => (true, "sharing"),
                    SharingStatus::Retired { .. } => (true, "retired"),
                    SharingStatus::PausedOwner => (false, "paused_owner"),
                    SharingStatus::PausedNetwork { .. } => (false, "paused_network"),
                    SharingStatus::PausedPublicNetwork { .. } => (false, "paused_public"),
                    SharingStatus::Starting => (false, "starting"),
                    SharingStatus::Failed { .. } => (false, "failed"),
                    SharingStatus::Stopped => (false, "stopped"),
                };
                if matches!(status, SharingStatus::Sharing { .. }) {
                    let s2 = svc_w.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = s2
                            .store()
                            .write(|tx| sstore::set_setting(tx, "lan_last_reachable", &json!(crate::clock::now())));
                    })
                    .await;
                }
                if emit_stdout {
                    emit(json!({ "event": "sharing", "active": active, "status": label }));
                }
                if matches!(status, SharingStatus::Stopped) || rx.changed().await.is_err() {
                    break;
                }
            }
        });

        let mut g = self.runner.lock().await;
        if let Some(old) = g.replace(runner) {
            old.stop().await;
        }
        drop(g);

        // Background duplicate-host detector (L2, 2.7): checks mDNS adverts for
        // our instance_id every 60s while sharing. Only a verified higher epoch
        // signed by our own instance key stops sharing.
        if let Some(id_state) = self.lan_app.slices.lan.identity() {
            let own_pin = self.tls.ca_pin();
            let own_key = id_state.key.public_key();
            let hdir = self.hosted_dir.clone();
            let svc_dup = svc.clone();
            let lan_app_dup = self.lan_app.clone();
            let own_port = self.port;
            let mut status_rx = self.runner.lock().await.as_ref().map(|r| r.status());
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    let Some(rx) = status_rx.as_mut() else { break };
                    let (addrs, active) = match rx.borrow().clone() {
                        SharingStatus::Sharing { addrs, .. } => {
                            (addrs.into_iter().map(|s| s.ip()).collect::<Vec<_>>(), true)
                        }
                        SharingStatus::Stopped => break,
                        _ => (Vec::new(), false),
                    };
                    if !active {
                        continue;
                    }
                    let Ok(adverts) = tokio::task::spawn_blocking(|| {
                        super::discovery::browse(Duration::from_secs(2), &[]).unwrap_or_default()
                    })
                    .await
                    else {
                        continue;
                    };
                    let Ok((iid, ep, ws_name)) = svc_dup.store().read(|c| {
                        let iid: String = c.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))?;
                        let ep = sstore::epoch(c)?;
                        let ws: String = c
                            .query_row("SELECT name FROM workspace LIMIT 1", [], |r| r.get(0))
                            .unwrap_or_else(|_| "Crewline".into());
                        Ok((iid, Epoch { counter: ep.counter.max(0) as u64, nonce: ep.nonce }, ws))
                    }) else {
                        continue;
                    };
                    for adv in &adverts {
                        if let Some(outcome) = super::join_routes::check_duplicate_advert(
                            &hdir, &svc_dup, &iid, &own_key, &ep, &addrs, own_port, own_pin, &ws_name, adv,
                        )
                        .await
                        {
                            match outcome {
                                super::discovery::DuplicateOutcome::StopSharing { .. } => {
                                    if let Some(rt) = lan_app_dup.slices.lan.host() {
                                        rt.pause().await;
                                    }
                                    lan_app_dup.slices.lan.add_warning(
                                        "duplicate_host",
                                        &format!(
                                            "This computer's copy of {ws_name} was replaced by a newer host on the network; sharing stopped."
                                        ),
                                    );
                                    return;
                                }
                                super::discovery::DuplicateOutcome::TwoClaims { address } => {
                                    lan_app_dup.slices.lan.add_warning(
                                        "duplicate_host",
                                        &format!("Two computers claim {ws_name} (also at {address}); choose one host."),
                                    );
                                }
                                super::discovery::DuplicateOutcome::Warn { address, .. } => {
                                    lan_app_dup.slices.lan.add_warning(
                                        "duplicate_host",
                                        &format!("Another device on this network claims to be {ws_name} at {address}."),
                                    );
                                }
                                super::discovery::DuplicateOutcome::OlderCopy { .. } => {}
                            }
                        }
                    }
                }
            });
        }
        Ok(())
    }
}

/// Pair of apps sharing one hosted workspace (localhost desktop + LAN server).
pub struct HostedPair {
    pub local_app: Arc<App>,
    pub lan_app: Arc<App>,
    pub host_rt: Arc<HostRuntime>,
    pub hosted_lock: Arc<DataLock>,
}

/// Builds the paired localhost + LAN `App`s for a desktop host without
/// binding the localhost TCP port yet (used by both [`run`] and tests).
#[allow(clippy::too_many_arguments)]
pub fn open_hosted_pair(
    desktop_dir: &Path,
    local_port: u16,
    secret: String,
    desktop_lock: Arc<DataLock>,
    storage: Storage,
    net_source: Arc<dyn NetSource>,
    limits: LanLimits,
    test_bind: Option<IpAddr>,
    emit_stdout: bool,
) -> Result<HostedPair> {
    let hdir = hosted_dir(desktop_dir);
    config::prepare_data_dir(&hdir)?;
    let hosted_lock = Arc::new(DataLock::try_acquire(&hdir)?);
    let store = open_desktop_host(&hosted_lock)?;
    let svc = Arc::new(Service::new(Arc::new(store)));
    if let Err(e) = svc.prune_receipts() {
        eprintln!("crewline: could not prune op receipts: {e}");
    }
    let secrets = ssecrets::load_or_create(&hdir)?;
    let tls = Arc::new(TlsManager::open_or_create(&hdir, &CaOptions::default())?);
    let key = InstanceKey::load_or_create(&hdir)?;

    let (instance_id, epoch, lan_port) = svc.store().read(|c| {
        let id: String = c.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))?;
        let ep = sstore::epoch(c)?;
        let lp = lan_svc::load(c)?.port.unwrap_or(super::DEFAULT_PORT);
        Ok((id, Epoch { counter: ep.counter.max(0) as u64, nonce: ep.nonce }, lp))
    })?;

    let lan_state = Arc::new(LanState {
        key,
        info: std::sync::RwLock::new(InstanceInfo { instance_id, epoch, public_url: None }),
        tls: Some(tls.clone()),
    });

    // ServerRuntime with the desktop host's Argon2 hash cap (DEFAULT_HASH_CAP = 2).
    let srv_cfg = ServerConfig::from_input(&Input {
        public_url: Some(&format!("https://127.0.0.1:{lan_port}")),
        bind: Some(&format!("127.0.0.1:{lan_port}")),
        trusted_proxies: None,
        allow_insecure_http: false,
        backup_hour: None,
    })?;
    let server_rt = Arc::new(ServerRuntime::new_with_hash_cap(srv_cfg, secrets, DEFAULT_HASH_CAP));
    let lan_hooks = build_lan_hooks(svc.clone(), server_rt.clone(), limits);

    // Localhost desktop app & LAN server app share the exact same Service,
    // live broadcast channel, ServerRuntime, and LanState.
    let local_app = Arc::new(App::new(Mode::Normal(svc.clone()), local_port, secret, desktop_lock, storage.clone()));
    let mut lan_inner = App::new(Mode::Normal(svc.clone()), lan_port, String::new(), hosted_lock.clone(), storage)
        .with_kind(AppKind::Server);
    lan_inner.live = local_app.live.clone();
    let lan_app = Arc::new(lan_inner);

    local_app.slices.server.install_arc(server_rt.clone());
    lan_app.slices.server.install_arc(server_rt.clone());
    crate::features::sync_s1::wiring::install_authority(&lan_app);
    local_app.slices.lan.install_identity(lan_state.clone());
    lan_app.slices.lan.install_identity(lan_state.clone());
    local_app.slices.lan.set_lan_port(Some(lan_port));
    lan_app.slices.lan.set_lan_port(Some(lan_port));

    let host_rt = Arc::new(HostRuntime {
        desktop_dir: desktop_dir.to_path_buf(),
        hosted_dir: hdir,
        tls,
        lan_app: lan_app.clone(),
        runner: Mutex::new(None),
        net_source,
        lan_hooks,
        port: lan_port,
        test_bind,
        emit_stdout,
    });
    local_app.slices.lan.install_host(host_rt.clone());
    lan_app.slices.lan.install_host(host_rt.clone());

    Ok(HostedPair { local_app, lan_app, host_rt, hosted_lock })
}

// ---------------------------------------------------------------------------
// Retired LAN listener router (plan 2.6: "Telling teammates")

#[derive(Deserialize)]
struct NonceQuery {
    nonce: Option<String>,
}

async fn retired_instance(
    State(app): State<Arc<App>>,
    Query(q): Query<NonceQuery>,
    req: axum::extract::Request,
) -> Response {
    if let Some(ConnectInfo(p)) = req.extensions().get::<ConnectInfo<PeerAddr>>() {
        app.slices.lan.note_told(&p.0.ip().to_string());
    }
    let Some(lan_st) = app.slices.lan.identity() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "Unavailable").into_response();
    };
    let nonce = match q.nonce.as_deref() {
        Some(n) => match unb64::<32>(n, "nonce") {
            Ok(n) => n,
            Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        },
        None => super::identity::new_nonce(),
    };
    let ans = lan_st.answer(&nonce);
    let mut v = serde_json::to_value(&ans).unwrap_or_default();
    v["retired"] = json!(true);
    if let Some(ret) = app.slices.lan.retired() {
        v["retired_reason"] = json!(ret.reason);
        if let Some(to) = &ret.moved_to {
            v["moved_to"] = json!(to);
        }
        if let Some(notice) = &ret.notice {
            v["moved_to_notice"] = serde_json::to_value(notice).unwrap_or_default();
        }
    }
    Json(v).into_response()
}

async fn retired_healthz() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok", "retired": true }))
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

async fn retired_fallback(State(app): State<Arc<App>>, req: axum::extract::Request) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let ret = app.slices.lan.retired();
    let (headline, detail) = match ret.as_ref().map(|r| (r.reason.as_str(), r.moved_to.as_deref())) {
        Some(("moved", Some(url))) => (
            format!("This team moved to {url}"),
            format!("Open Crewline at {url} and sign in there. No sign-ins or tokens are accepted here."),
        ),
        Some(("moved", None)) => (
            "This team moved to a server".to_string(),
            "Ask your team owner for the new address, or use \"Reach team at a new address\" in the Crewline app."
                .to_string(),
        ),
        _ => (
            "This workspace is no longer shared".to_string(),
            "The owner made this workspace local only. No sign-ins or tokens are accepted here.".to_string(),
        ),
    };
    // Refuse every write, API route, or /mcp with 410 Gone (never accept sign-in or tokens).
    if method != Method::GET || path.starts_with("/api/") || path == "/mcp" || path.starts_with("/feed/") {
        return (StatusCode::GONE, Json(json!({ "error": headline, "detail": detail, "retired": true })))
            .into_response();
    }
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>{}</title>\
         <style>body{{font-family:system-ui,sans-serif;max-width:34rem;margin:4rem auto;padding:0 1.5rem;color:#222;}}\
         h1{{font-size:1.35rem;}}p{{color:#555;line-height:1.5;}}</style></head>\
         <body><h1>{}</h1><p>{}</p></body></html>",
        escape_html(&headline),
        escape_html(&headline),
        escape_html(&detail),
    );
    let mut res = (StatusCode::GONE, Html(html)).into_response();
    res.headers_mut().insert("content-security-policy", HeaderValue::from_static(crate::api::guard::CSP));
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// The retired LAN listener router: answers ONLY `GET /api/instance` (with
/// the signed hello and moved-to / made-local notice), `GET /healthz`, and
/// a static HTML notice page for browsers; refuses all sign-ins and tokens.
pub fn retired_router(app: Arc<App>) -> Router {
    Router::new()
        .route("/api/instance", get(retired_instance))
        .route("/healthz", get(retired_healthz))
        .fallback(retired_fallback)
        .with_state(app)
}

// ---------------------------------------------------------------------------
// Running `crewline serve --hosted`

fn read_secret() -> Result<String> {
    let mut line = String::new();
    std::io::stdin().lock().take(256).read_line(&mut line)?;
    let s = line.trim();
    if s.len() != 64 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::Refused(
            "serve --hosted expects the launch secret (64 hex characters) as the first line of stdin".into(),
        ));
    }
    Ok(s.to_ascii_lowercase())
}

pub async fn run(opts: HostedOptions) -> Result<()> {
    let dir = opts.data_dir.clone();
    config::prepare_data_dir(&dir)?;
    let storage = Storage::inspect(&dir);
    storage.refuse_network(&dir, opts.allow_network_fs)?;
    let desktop_lock = Arc::new(DataLock::try_acquire(&dir)?);
    let secret = tokio::task::spawn_blocking(read_secret).await.map_err(|e| Error::Refused(e.to_string()))??;

    // Bind the localhost desktop listener first so we know its port.
    let last = std::fs::read_to_string(dir.join("last-port")).ok().and_then(|s| s.trim().parse::<u16>().ok());
    let mut listener = None;
    for port in [opts.port, last, Some(0)].into_iter().flatten() {
        if let Ok(l) = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await {
            listener = Some(l);
            break;
        }
        if opts.port == Some(port) {
            return Err(Error::Refused(format!("port {port} on 127.0.0.1 is in use")));
        }
    }
    let listener = listener.ok_or_else(|| Error::Refused("could not listen on 127.0.0.1".into()))?;
    let local_port = listener.local_addr()?.port();
    let _ = std::fs::write(dir.join("last-port"), local_port.to_string());

    if let Some(lp) = opts.lan_port {
        let hdb = db_path(&hosted_dir(&dir));
        if hdb.exists()
            && let Ok(c) = db::connect(&hdb)
        {
            let _ = lan_svc::set_port(&c, lp);
        }
    }

    let d2 = dir.clone();
    let lock2 = desktop_lock.clone();
    let storage2 = storage.clone();
    let pair = tokio::task::spawn_blocking(move || {
        open_hosted_pair(
            &d2,
            local_port,
            secret,
            lock2,
            storage2,
            Arc::new(SystemNet),
            LanLimits::default(),
            None,
            true,
        )
    })
    .await
    .map_err(|e| Error::Refused(e.to_string()))??;

    ops::write_run_info(
        &dir,
        &RunInfo {
            pid: std::process::id(),
            port: local_port,
            started_at: crate::clock::now(),
            version: upgrade::VERSION.into(),
        },
    )?;

    // Start the LAN listener loop, launch backup, periodic 24h backups, and Google pusher.
    pair.host_rt.start_runner().await?;
    crate::features::calendar::start(&pair.lan_app);

    if let Some(svc) = pair.lan_app.service() {
        let hdir = pair.host_rt.hosted_dir.clone();
        let svc_launch = svc.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = run_host_backup(&hdir, &svc_launch, BackupTrigger::Launch) {
                eprintln!("crewline: launch host backup failed: {e}");
            }
        });
        let hdir_daily = pair.host_rt.hosted_dir.clone();
        let svc_daily = svc.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(24 * 60 * 60)).await;
                let hd = hdir_daily.clone();
                let s = svc_daily.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Err(e) = run_host_backup(&hd, &s, BackupTrigger::Daily) {
                        eprintln!("crewline: daily host backup failed: {e}");
                    }
                })
                .await;
            }
        });
    }

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let stdin_stop = stop_tx.clone();
    std::thread::spawn(move || {
        let mut sink = [0u8; 256];
        let mut stdin = std::io::stdin().lock();
        loop {
            match stdin.read(&mut sink) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let _ = stdin_stop.send(true);
    });
    let sig_stop = stop_tx.clone();
    tokio::spawn(async move {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = async { if let Some(t) = term.as_mut() { t.recv().await; } else { std::future::pending::<()>().await } } => {},
        }
        let _ = sig_stop.send(true);
    });

    let sharing_active =
        matches!(pair.host_rt.status().await, SharingStatus::Sharing { .. } | SharingStatus::Retired { .. });
    emit(json!({
        "event": "ready",
        "url": format!("http://127.0.0.1:{local_port}/"),
        "port": local_port,
        "state": "ready",
        "hosted": true,
        "sharing": sharing_active,
    }));

    let host_rt_stop = pair.host_rt.clone();
    let lan_app_stop = pair.lan_app.clone();
    let mut wait = stop_rx.clone();
    let exit_dir = dir.clone();
    let shutdown = async move {
        let _ = wait.wait_for(|stop| *stop).await;
        host_rt_stop.stop_sharing_now().await;
        if let Some(svc) = lan_app_stop.service() {
            let hd = host_rt_stop.hosted_dir.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = run_host_backup(&hd, &svc, BackupTrigger::Stop);
            })
            .await;
        }
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            ops::remove_run_info(&exit_dir);
            std::process::exit(0);
        });
    };

    axum::serve(listener, api::router(pair.local_app)).with_graceful_shutdown(shutdown).await?;
    ops::remove_run_info(&dir);
    drop(pair.hosted_lock);
    drop(desktop_lock);
    Ok(())
}
