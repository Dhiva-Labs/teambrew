//! `crewline serve` without `--desktop`: a team server (plan, 9.2 to 9.4).
//!
//! - It refuses to start without a public address, and plain http except on
//!   loopback or with `CREWLINE_ALLOW_INSECURE_HTTP`.
//! - It refuses a data folder on a network drive.
//! - With no owner yet it is in setup mode: it writes a one-time setup token
//!   to `<data>/setup-token` and logs the setup link, unless an unattended
//!   owner is given (`CREWLINE_OWNER_EMAIL` and a password file).
//! - It runs the backup scheduler and the reminders, digest and update check
//!   (`release_ops::wiring`), and stops on SIGTERM or Ctrl-C.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::middleware;
use tokio::net::TcpListener;

use super::config::ServerConfig;
use super::{Runtime, crypto, guard, open, secrets, service, store};
use crate::api::{self, App, AppKind, Mode};
use crate::config::{self, Storage};
use crate::error::{Error, Result};
use crate::ops::{self, DataLock, RunInfo, upgrade};
use crate::service::{Actor, Service, Via};

pub const SETUP_TOKEN_FILE: &str = "setup-token";

pub struct Options {
    pub data_dir: PathBuf,
    pub config: ServerConfig,
    pub allow_network_fs: bool,
    /// Unattended owner creation (plan, 9.3 step 8).
    pub owner_email: Option<String>,
    pub owner_name: Option<String>,
    pub owner_password_file: Option<PathBuf>,
}

/// Every route behind the server guard. OAuth routes are merged only when
/// the server runs an OAuth engine (public https only, D9).
pub fn router(app: Arc<App>) -> Router {
    let mut r = api::routes();
    if let Some(engine) = crate::features::oauth::engine(&app) {
        r = r.merge(super::oauth::routes(app.clone(), engine));
    }
    r.layer(middleware::from_fn_with_state(app.clone(), guard::check))
        .with_state(app)
        .method_not_allowed_fallback(|| async { (axum::http::StatusCode::METHOD_NOT_ALLOWED, "Method not allowed") })
        .layer(axum::extract::DefaultBodyLimit::max(1 << 20))
}

/// Opens the data folder as a team server and builds the app, without
/// listening: `run` serves it, and the tests call its router directly.
pub fn open_app(dir: &Path, cfg: ServerConfig, allow_network_fs: bool) -> Result<Arc<App>> {
    open_app_inner(dir, cfg, allow_network_fs, None)
}

/// [`open_app`] with a test [`FetchPolicy`] for the OAuth CIMD fetcher.
#[cfg(feature = "oauth-test-override")]
pub fn open_app_with_oauth_fetch(
    dir: &Path,
    cfg: ServerConfig,
    allow_network_fs: bool,
    fetch: crate::features::oauth::FetchPolicy,
) -> Result<Arc<App>> {
    open_app_inner(dir, cfg, allow_network_fs, Some(fetch))
}

fn open_app_inner(
    dir: &Path,
    cfg: ServerConfig,
    allow_network_fs: bool,
    oauth_fetch: Option<crate::features::oauth::FetchPolicy>,
) -> Result<Arc<App>> {
    config::prepare_data_dir(dir)?;
    let storage = Storage::inspect(dir);
    storage.refuse_network(dir, allow_network_fs)?;
    let lock = Arc::new(DataLock::try_acquire(dir)?);
    let store = open::open_server(&lock)?;
    let svc = Arc::new(Service::new(Arc::new(store)));
    if let Err(e) = svc.prune_receipts() {
        eprintln!("crewline: could not prune op receipts: {e}");
    }
    let secrets = secrets::load_or_create(dir)?;
    let port = cfg.bind.port();
    let public_url = cfg.public_url.clone();
    let oauth_cfg = cfg.clone();
    let app =
        Arc::new(App::new(Mode::Normal(svc.clone()), port, String::new(), lock, storage).with_kind(AppKind::Server));
    app.slices.server.install(Runtime::new(cfg, secrets));
    // Install the Ed25519 instance identity (and built-in TLS when present,
    // e.g. on an `init --lan` box) so `GET /api/instance` answers with a
    // signed hello bound to public_url (D17).
    if let Ok(key) = crate::features::lan::identity::InstanceKey::load_or_create(dir) {
        let tls = crate::features::lan::tls::TlsManager::exists(dir)
            .then(|| crate::features::lan::tls::TlsManager::open(dir).ok())
            .flatten()
            .map(Arc::new);
        if let Ok((iid, ep)) = svc.store().read(|c| {
            let id: String = c.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))?;
            let e = store::epoch(c)?;
            Ok((id, crate::features::lan::identity::Epoch { counter: e.counter.max(0) as u64, nonce: e.nonce }))
        }) {
            let lan_st = Arc::new(crate::features::lan::LanState {
                key,
                info: std::sync::RwLock::new(crate::features::lan::InstanceInfo {
                    instance_id: iid,
                    epoch: ep,
                    public_url: Some(public_url.clone()),
                }),
                tls,
            });
            app.slices.lan.install_identity(lan_st);
        }
    }
    // /mcp's allowed Host and Origin, and the links in tool results.
    crate::features::ai::set_public_url(&app, &public_url);
    // OAuth 2.1 for /mcp (M6): installed only on a public https server.
    match oauth_fetch {
        Some(fetch) => {
            super::oauth::install_with_fetch(&app, &oauth_cfg, fetch);
        }
        None => {
            super::oauth::install(&app, &oauth_cfg);
        }
    }
    // S1 & S2 offline copies/edits: wire server credentials and real hooks.
    crate::features::sync_s1::wiring::install_authority(&app);
    if let Some(revoke) = finish_restore(&svc, dir)? {
        // A restore raised the epoch: Google links re-read their fences.
        crate::features::calendar::after_restore(&app)?;
        if revoke {
            // `--revoke-tokens`: Google links end too, without holding up
            // the start (Disconnect talks to Google).
            let a2 = app.clone();
            std::thread::spawn(move || {
                let system = Actor { user_id: None, via: Via::Cli, agent: None };
                if let Err(e) = crate::features::calendar::disconnect_all(&a2, &system, "revoked") {
                    eprintln!("crewline: could not disconnect Google links: {e}");
                }
            });
        }
    }
    svc.store().write(|tx| store::set_setting(tx, "public_url", &serde_json::json!(public_url)))?;
    Ok(app)
}

/// After `crewline restore --sign-out-everyone` or `--revoke-tokens`: ends
/// every session, or every API token and calendar link, logged. Some (with
/// whether tokens were revoked) when a restore was pending.
fn finish_restore(svc: &Service, dir: &Path) -> Result<Option<bool>> {
    let Some(p) = open::take_pending(dir) else { return Ok(None) };
    eprintln!("crewline: restored from a backup taken at {}; the epoch is now {}", p.backup_time, p.epoch);
    let system = Actor { user_id: None, via: Via::Cli, agent: None };
    if p.sign_out_everyone {
        let n = svc.command(&system, None, service::sign_out_everyone)?;
        eprintln!("crewline: signed everyone out ({n} sessions)");
    }
    if p.revoke_tokens {
        let (t, f) = svc.command(&system, None, service::revoke_tokens_and_feeds)?;
        eprintln!("crewline: revoked every API token ({t}) and calendar subscribe link ({f})");
    }
    Ok(Some(p.revoke_tokens))
}

/// In setup mode, imports a workspace `crewline import` staged while this
/// server held the data folder (the moves slice's staged file), so setup
/// then goes on to the owner's sign-in. Logs what it did; true when it
/// imported one.
pub fn import_staged(app: &App) -> bool {
    match crate::features::moves::take_staged_import(&app.lock) {
        Ok(Some(r)) => {
            eprintln!(
                "crewline: imported the staged workspace \"{}\" ({} events); setup goes on with its owner",
                r.workspace_name, r.events
            );
            true
        }
        Ok(None) => false,
        Err(e) => {
            eprintln!("crewline: could not import the staged workspace: {e}");
            false
        }
    }
}

/// The setup token, made once and kept in `<data>/setup-token` until the
/// owner exists (so a restart keeps the printed link working).
pub fn setup_token(dir: &Path, fresh: bool) -> Result<String> {
    let p = dir.join(SETUP_TOKEN_FILE);
    if !fresh
        && let Ok(t) = std::fs::read_to_string(&p)
        && crypto::token_shape_ok(t.trim())
    {
        return Ok(t.trim().to_string());
    }
    let t = crypto::new_token();
    let tmp = dir.join(format!("{SETUP_TOKEN_FILE}.tmp"));
    std::fs::write(&tmp, &t)?;
    config::tighten_file(&tmp)?;
    std::fs::rename(&tmp, &p)?;
    Ok(t)
}

pub fn read_setup_token(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(SETUP_TOKEN_FILE)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub fn remove_setup_token(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(SETUP_TOKEN_FILE));
}

pub fn setup_link(cfg: &ServerConfig, token: &str) -> String {
    cfg.link(&format!("/setup-server#token={token}"))
}

/// A password from a file (a Docker secret): the first line, as is.
pub fn read_password_file(path: &Path) -> Result<String> {
    let s = std::fs::read_to_string(path)
        .map_err(|e| Error::Refused(format!("could not read the password file {}: {e}", path.display())))?;
    Ok(s.lines().next().unwrap_or("").to_string())
}

/// Creates the owner without the setup page (unattended installs and
/// `crewline admin create-owner`). Ignored once an owner exists.
pub fn create_owner_unattended(
    svc: &Service,
    dir: &Path,
    email: &str,
    name: Option<&str>,
    password: &str,
) -> Result<bool> {
    if svc.store().read(store::owner_ready)? {
        return Ok(false);
    }
    let hash = crypto::hash_password(password)?;
    let name = name
        .map(str::to_string)
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| email.split('@').next().unwrap_or("Owner").to_string());
    let input =
        service::OwnerInput { name, email: email.to_string(), password_hash: hash, timezone: None, session: None };
    let system = Actor { user_id: None, via: Via::Cli, agent: None };
    svc.command(&system, None, |w| service::create_owner(w, &input).map(|o| o.user_id))?;
    remove_setup_token(dir);
    Ok(true)
}

pub async fn run(opts: Options) -> Result<()> {
    let dir = opts.data_dir.clone();
    let cfg = opts.config.clone();
    let d2 = dir.clone();
    let c2 = cfg.clone();
    let app = tokio::task::spawn_blocking(move || open_app(&d2, c2, opts.allow_network_fs))
        .await
        .map_err(|e| Error::Refused(e.to_string()))??;
    let svc = app.service().ok_or_else(|| Error::Refused("the workspace is not open".into()))?;

    // Unattended owner creation, then setup mode if there is still no owner.
    if let (Some(email), Some(pwfile)) = (&opts.owner_email, &opts.owner_password_file) {
        let pw = read_password_file(pwfile)?;
        if create_owner_unattended(&svc, &dir, email, opts.owner_name.as_deref(), &pw)? {
            eprintln!(
                "crewline: created the owner {email} from CREWLINE_OWNER_EMAIL; sign in at {}/signin",
                cfg.public_url
            );
        }
    }
    if !svc.store().read(store::setup_state)?.owner_ready {
        let a2 = app.clone();
        let _ = tokio::task::spawn_blocking(move || import_staged(&a2)).await;
    }
    let state = svc.store().read(store::setup_state)?;
    let lan_box = svc.store().read(|c| Ok(crate::features::lan::host::is_lan_box(c))).unwrap_or(false);
    if !state.owner_ready && lan_box {
        // An office LAN box: the admin key, kept only as a hash. One made
        // by `init --lan` was printed there; a missing or expired one is
        // made again here, once, and printed.
        match super::setup_key::live(&dir) {
            Some(until) => {
                eprintln!("crewline: waiting for the owner. Paste the admin key `crewline init --lan` printed into");
                eprintln!(
                    "crewline:   the desktop app: Join a team, then \"I'm setting up this server\" (valid until {until})."
                );
                eprintln!("crewline: Lost it? Run `crewline admin-key` on this machine for a new one.");
            }
            None => {
                let k = super::setup_key::issue(&dir)?;
                let tls = crate::features::lan::tls::TlsManager::open(&dir).ok();
                let link = crate::features::lan::join::ClaimLink {
                    host: cfg.host.trim_start_matches('[').trim_end_matches(']').to_string(),
                    port: url::Url::parse(&cfg.public_url).ok().and_then(|u| u.port_or_known_default()).unwrap_or(443),
                    key: k.key.clone(),
                    ca: tls.as_ref().map(|t| t.ca_pin()),
                    instance_id: None,
                };
                eprintln!("crewline: waiting for the owner. A new one-time admin key (valid until {}):", k.expires_at);
                eprintln!("crewline:   {}", k.key);
                eprintln!(
                    "crewline: setup string for the desktop app (Join a team, then \"I'm setting up this server\"):"
                );
                eprintln!("crewline:   {}", link.to_url());
            }
        }
    } else if !state.owner_ready {
        let token = setup_token(&dir, false)?;
        eprintln!("crewline: this server is not set up yet. Open the setup link to create the owner:");
        eprintln!("crewline:   {}", setup_link(&cfg, &token));
        eprintln!(
            "crewline: (it is also in {}; `crewline setup-link` prints a new one)",
            dir.join(SETUP_TOKEN_FILE).display()
        );
    } else if state.completed_at.is_none() {
        eprintln!("crewline: the owner exists; sign in at {}/signin to finish setup", cfg.public_url);
    }
    if cfg.insecure() {
        eprintln!(
            "crewline: WARNING: plain http on {}: passwords and cookies cross the network unencrypted",
            cfg.public_url
        );
    }

    // On an `init --lan` box (built-in TLS, no Caddy), serve HTTPS directly
    // through LanListener using the box's per-instance CA and leaf.
    if lan_box
        && let Some(lan_st) = app.slices.lan.identity()
        && let Some(tls) = lan_st.tls.clone()
    {
        let bind_addr =
            svc.store().read(|c| Ok(crate::features::lan::host::lan_box_bind(c, cfg.bind))).unwrap_or(cfg.bind);
        let mut names = vec![cfg.host.trim_start_matches('[').trim_end_matches(']').to_string()];
        if let Some(local) = crate::features::lan::tls::local_hostname() {
            names.push(local);
        }
        tls.ensure_leaf(&names)?;
        let hosts = crate::features::lan::listener::HostAllowlist::new(names);
        app.slices.lan.set_allowlist(Some(hosts.clone()));
        app.slices.lan.set_lan_port(Some(bind_addr.port()));
        let rt = super::runtime(&app).expect("server runtime");
        let hooks = crate::features::lan::hosted::build_lan_hooks(
            svc.clone(),
            rt,
            crate::features::lan::listener::LanLimits::default(),
        );
        let lan_listener = crate::features::lan::listener::LanListener::start(
            &[bind_addr],
            true,
            tls.server_config(),
            router(app.clone()),
            hooks,
            hosts,
        )
        .await?;
        let port = lan_listener.local_addrs().first().map(|a| a.port()).unwrap_or(bind_addr.port());
        ops::write_run_info(
            &dir,
            &RunInfo {
                pid: std::process::id(),
                port,
                started_at: crate::clock::now(),
                version: upgrade::VERSION.into(),
            },
        )?;
        eprintln!(
            "crewline: LAN box {} listening (TLS) on {} for {} (CA {})",
            upgrade::VERSION,
            bind_addr,
            cfg.public_url,
            tls.ca_pin().display()
        );
        tokio::spawn(super::backups::scheduler(app.clone()));
        crate::features::calendar::start(&app);
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = async { if let Some(t) = term.as_mut() { t.recv().await; } else { std::future::pending::<()>().await } } => {},
        }
        eprintln!("crewline: stopping");
        lan_listener.stop().await;
        ops::remove_run_info(&opts.data_dir);
        return Ok(());
    }

    let listener = TcpListener::bind(cfg.bind)
        .await
        .map_err(|e| Error::Refused(format!("could not listen on {}: {e}", cfg.bind)))?;
    let port = listener.local_addr()?.port();
    ops::write_run_info(
        &dir,
        &RunInfo { pid: std::process::id(), port, started_at: crate::clock::now(), version: upgrade::VERSION.into() },
    )?;
    eprintln!("crewline: team server {} listening on {} for {}", upgrade::VERSION, cfg.bind, cfg.public_url);

    tokio::spawn(super::backups::scheduler(app.clone()));
    // Reminders, the email digest and the update check (release_ops).
    crate::features::release_ops::wiring::start_server(&app);
    // The Google Calendar pusher (calendar slice) runs while the server does.
    crate::features::calendar::start(&app);

    let exit_dir = dir.clone();
    let shutdown = async move {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = async { if let Some(t) = term.as_mut() { t.recv().await; } else { std::future::pending::<()>().await } } => {},
        }
        eprintln!("crewline: stopping");
        let d = exit_dir.clone();
        // Open live streams would hold a graceful shutdown forever.
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            ops::remove_run_info(&d);
            std::process::exit(0);
        });
    };
    axum::serve(listener, router(app).into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown)
        .await?;
    ops::remove_run_info(&opts.data_dir);
    Ok(())
}
