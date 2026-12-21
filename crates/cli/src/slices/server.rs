//! The `crewline` subcommands of the server slice (docs/dev/SLICES.md). Owned by
//! that slice; main.rs flattens them into the command list.
//!
//! - `crewline serve` (without --desktop): the team server; its options are
//!   [`ServeArgs`], flattened into main.rs's `serve`
//! - `crewline setup-link`: a new setup link, with the DNS and certificate checks
//! - `crewline admin ...`: the owner's way back in, from the shell
//! - `crewline restore` on a server data folder: [`restore`], with
//!   [`RestoreArgs`] flattened into main.rs's `restore`

use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use chrono::{Duration, Utc};
use clap::{Args, Subcommand};
use crewline_core::db::{Store, migrate};
use crewline_core::features::server::config::{Input, ServerConfig};
use crewline_core::features::server::{auth, crypto, restore as srestore, serve as sserve, service, setup_link, store};
use crewline_core::ops::{self, DataLock};
use crewline_core::service::{Actor, SERVER_ADMIN, Service, Via};

/// `crewline serve`'s team-server options. Each can come from the
/// environment (plan, 9.4: the environment wins over files).
#[derive(Args, Clone, Debug, Default)]
pub struct ServeArgs {
    /// The public address people open, e.g. https://plan.example.com (required).
    #[arg(long, env = "CREWLINE_PUBLIC_URL")]
    pub public_url: Option<String>,
    /// Where the server listens. Default: 127.0.0.1:8080.
    #[arg(long, env = "CREWLINE_BIND")]
    pub bind: Option<String>,
    /// Proxies whose X-Forwarded-For is believed: addresses or ranges, comma-separated.
    #[arg(long, env = "CREWLINE_TRUSTED_PROXIES")]
    pub trusted_proxies: Option<String>,
    /// Allow a plain-http public address beyond this machine (a LAN you trust).
    #[arg(long, env = "CREWLINE_ALLOW_INSECURE_HTTP")]
    pub allow_insecure_http: bool,
    /// Create the owner at start with this email (unattended installs).
    #[arg(long, env = "CREWLINE_OWNER_EMAIL")]
    pub owner_email: Option<String>,
    /// The unattended owner's name (default: from the email).
    #[arg(long, env = "CREWLINE_OWNER_NAME")]
    pub owner_name: Option<String>,
    /// A file holding the unattended owner's password (a Docker secret).
    #[arg(long, env = "CREWLINE_OWNER_PASSWORD_FILE")]
    pub owner_password_file: Option<PathBuf>,
    /// The hour (UTC) of the nightly backup. Default: 3.
    #[arg(long, env = "CREWLINE_BACKUP_HOUR")]
    pub backup_hour: Option<u32>,
}

/// `crewline restore`'s team-server options.
#[derive(Args, Clone, Debug, Default)]
pub struct RestoreArgs {
    /// Raise the epoch above this too: the highest any window has seen.
    #[arg(long)]
    pub epoch_above: Option<i64>,
    /// End every session after the restore (D19).
    #[arg(long)]
    pub sign_out_everyone: bool,
    /// Revoke every API token and calendar link after the restore (D19).
    #[arg(long)]
    pub revoke_tokens: bool,
}

#[derive(Args, Clone, Debug)]
pub struct DataDirArg {
    /// The data folder. Default: ~/.local/share/crewline
    #[arg(long, env = "CREWLINE_DATA_DIR")]
    pub data_dir: Option<PathBuf>,
}

impl DataDirArg {
    fn resolve(&self) -> anyhow::Result<PathBuf> {
        Ok(match &self.data_dir {
            Some(d) => d.clone(),
            None => crewline_core::config::default_data_dir()?,
        })
    }
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Print a new one-time setup link for a team server, and check that its address works.
    SetupLink {
        #[command(flatten)]
        dir: DataDirArg,
        /// The public address (default: CREWLINE_PUBLIC_URL, or the one the server last served).
        #[arg(long, env = "CREWLINE_PUBLIC_URL")]
        public_url: Option<String>,
        /// Skip the DNS and HTTPS checks.
        #[arg(long)]
        no_check: bool,
        /// An office LAN box: print a new admin key and setup string instead
        /// (the default on a box made with `crewline init --lan`).
        #[arg(long)]
        lan: bool,
    },
    /// Team server administration from the shell.
    Admin {
        #[command(subcommand)]
        cmd: AdminCmd,
    },
}

#[derive(Subcommand)]
pub enum AdminCmd {
    /// Create the owner without the setup page. Ignored once an owner exists.
    CreateOwner {
        #[arg(long)]
        email: String,
        #[arg(long)]
        name: Option<String>,
        /// Read the password from stdin (one line).
        #[arg(long, conflicts_with = "password_file")]
        password_stdin: bool,
        /// Read the password from this file (its first line).
        #[arg(long)]
        password_file: Option<PathBuf>,
        #[command(flatten)]
        dir: DataDirArg,
    },
    /// Print a one-time password reset link for anyone, the owner included.
    #[command(visible_alias = "reset-link")]
    ResetPassword {
        email: String,
        /// The link also clears two-factor sign-in.
        #[arg(long)]
        clear_two_factor: bool,
        #[arg(long, env = "CREWLINE_PUBLIC_URL")]
        public_url: Option<String>,
        #[command(flatten)]
        dir: DataDirArg,
    },
    /// Clear someone's authenticator; they set it up again after signing in.
    #[command(name = "reset-2fa")]
    Reset2fa {
        email: String,
        #[command(flatten)]
        dir: DataDirArg,
    },
    /// Disable someone: their sessions end at once.
    DisableUser {
        email: String,
        #[command(flatten)]
        dir: DataDirArg,
    },
    /// Let a disabled person sign in again.
    EnableUser {
        email: String,
        #[command(flatten)]
        dir: DataDirArg,
    },
    /// List the people on this server.
    ListUsers {
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        dir: DataDirArg,
    },
    /// End every session now.
    SignOutEveryone {
        #[command(flatten)]
        dir: DataDirArg,
    },
    /// Change this server or LAN box's public URL (plan 2.6, 9.6).
    SetPublicUrl {
        /// New public URL, e.g. https://plan.example.com or https://192.168.1.20:47300
        url: String,
        #[command(flatten)]
        dir: DataDirArg,
    },
    /// List devices with offline copies on this server (S1).
    ListDevices {
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        dir: DataDirArg,
    },
    /// Revoke one device's offline-copy access (S1).
    RevokeDevice {
        /// Device ID from `crewline admin list-devices`.
        id: String,
        #[command(flatten)]
        dir: DataDirArg,
    },
}

/// `crewline serve` without --desktop.
pub fn serve(data_dir: PathBuf, port: Option<u16>, allow_network_fs: bool, a: ServeArgs) -> anyhow::Result<ExitCode> {
    // If `--public-url` was omitted, check whether `init --lan` (or a prior
    // `set-public-url`) stored one in `server_setting`.
    let stored_url = if a.public_url.is_none() && ops::db_path(&data_dir).is_file() {
        crewline_core::db::connect_untrusted(&ops::db_path(&data_dir))
            .ok()
            .and_then(|c| store::setting(&c, "public_url").ok().flatten())
            .and_then(|v| v.as_str().map(str::to_string))
    } else {
        None
    };
    let pub_url = a.public_url.as_deref().or(stored_url.as_deref());
    let bind = a.bind.clone().or(port.map(|p| format!("127.0.0.1:{p}")));
    let cfg = match ServerConfig::from_input(&Input {
        public_url: pub_url,
        bind: bind.as_deref(),
        trusted_proxies: a.trusted_proxies.as_deref(),
        allow_insecure_http: a.allow_insecure_http,
        backup_hour: a.backup_hour,
    }) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("crewline: {e}");
            return Ok(ExitCode::from(2));
        }
    };
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let opts = sserve::Options {
        data_dir,
        config: cfg,
        allow_network_fs,
        owner_email: a.owner_email,
        owner_name: a.owner_name,
        owner_password_file: a.owner_password_file,
    };
    match rt.block_on(sserve::run(opts)) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(e) => {
            eprintln!("crewline: {e}");
            Ok(ExitCode::from(2))
        }
    }
}

/// The workspace for a shell command: the server's existing file, opened
/// as it is. Admin commands never create, migrate or restore a file (plan,
/// 9.5): only the server does, at its start. Under the lock when the server
/// is stopped, or alongside the running server. Works on both standalone
/// servers and desktop hosts (`<data>/hosted/`).
struct Opened {
    dir: PathBuf,
    svc: Service,
    _lock: Option<DataLock>,
}

fn open_dir(dir: &Path) -> anyhow::Result<Opened> {
    let resolved = if ops::db_path(dir).is_file() {
        dir.to_path_buf()
    } else if ops::db_path(&crewline_core::features::lan::host::hosted_dir(dir)).is_file() {
        crewline_core::features::lan::host::hosted_dir(dir)
    } else {
        anyhow::bail!(
            "{} holds no team server or desktop host workspace. Pass the data folder with --data-dir \
             (or CREWLINE_DATA_DIR); a new server starts with `crewline serve`.",
            dir.display()
        );
    };
    let path = ops::db_path(&resolved);
    crewline_core::config::prepare_data_dir(&resolved)?;
    let lock = DataLock::try_acquire(&resolved).ok();
    let conn = crewline_core::db::connect_untrusted(&path)?;
    match migrate::plan(&conn)? {
        migrate::Plan::UpToDate => {}
        migrate::Plan::Newer { file, .. } => anyhow::bail!("{}", migrate::newer(file)),
        migrate::Plan::Empty | migrate::Plan::Upgrade { .. } => anyhow::bail!(
            "{} has not been upgraded for this version yet. Start the server once (it upgrades the file, \
             with a snapshot first), then run this again.",
            path.display()
        ),
    }
    crewline_core::ops::upgrade::check_open_file(&conn, "server")?;
    drop(conn);
    let store = Store::open(&path)?;
    store.set_synchronous_full()?;
    Ok(Opened { dir: resolved, svc: Service::new(Arc::new(store)), _lock: lock })
}

fn public_url(svc: &Service, given: Option<String>) -> anyhow::Result<ServerConfig> {
    let url = match given.filter(|s| !s.trim().is_empty()) {
        Some(u) => u,
        None => svc
            .store()
            .read(|c| store::setting(c, "public_url"))?
            .and_then(|v| v.as_str().map(str::to_string))
            .ok_or_else(|| {
                anyhow::anyhow!("pass --public-url (or set CREWLINE_PUBLIC_URL): the server has not run yet")
            })?,
    };
    Ok(ServerConfig::from_input(&Input {
        public_url: Some(&url),
        bind: None,
        trusted_proxies: None,
        // Printing a link never weakens anything; the server itself checks.
        allow_insecure_http: true,
        backup_hour: None,
    })?)
}

fn shell_admin() -> Actor {
    Actor { user_id: Some(SERVER_ADMIN.into()), via: Via::Cli, agent: None }
}

fn user_id_by_email(svc: &Service, email: &str) -> anyhow::Result<store::Account> {
    let e = email.to_string();
    svc.store()
        .read(move |c| store::account_by_email(c, &e))?
        .ok_or_else(|| anyhow::anyhow!("nobody here signs in with {email}"))
}

fn read_password(stdin: bool, file: Option<&Path>) -> anyhow::Result<String> {
    if let Some(f) = file {
        return Ok(sserve::read_password_file(f)?);
    }
    if !stdin {
        anyhow::bail!("give the password with --password-stdin or --password-file, never on the command line");
    }
    let mut line = String::new();
    std::io::stdin().lock().take(1024).read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

pub fn run(cmd: Cmd) -> anyhow::Result<ExitCode> {
    match cmd {
        Cmd::SetupLink { dir, public_url: given, no_check, lan } => {
            let d = dir.resolve()?;
            let is_box = ops::db_path(&d).is_file()
                && crewline_core::db::connect_untrusted(&ops::db_path(&d))
                    .map(|c| crewline_core::features::lan::host::is_lan_box(&c))
                    .unwrap_or(false);
            if lan || is_box {
                return super::lan::admin_key(&d);
            }
            let o = open_dir(&d)?;
            let cfg = public_url(&o.svc, given)?;
            let state = o.svc.store().read(store::setup_state)?;
            if state.owner_ready {
                if state.completed_at.is_some() {
                    println!("Setup is finished: this server has an owner. Sign in at {}/signin", cfg.public_url);
                } else {
                    println!(
                        "The owner exists. Sign in at {}/signin to finish setup (step {} of 4).",
                        cfg.public_url, state.step
                    );
                }
                println!("Lost the owner's password? Run: crewline admin reset-password <email>");
                return Ok(ExitCode::SUCCESS);
            }
            let token = sserve::setup_token(&o.dir, true)?;
            println!(
                "Open this link to set up the server (it works once; the part after # never reaches a proxy's logs):"
            );
            println!();
            println!("  {}", sserve::setup_link(&cfg, &token));
            println!();
            if crewline_core::features::lan::tls::TlsManager::exists(&o.dir)
                && let Ok(m) = crewline_core::features::lan::tls::TlsManager::open(&o.dir)
            {
                let pin = m.ca_pin();
                println!("Team CA fingerprint: {}", pin.display());
                println!("Team CA SHA-256:     {}", pin.to_hex());
                println!();
            }
            if !no_check {
                let r = setup_link::check(&cfg.public_url);
                match &r.addresses {
                    Ok(a) => println!(
                        "DNS:         {} resolves to {}",
                        r.host,
                        a.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", ")
                    ),
                    Err(e) => println!("DNS:         {e}"),
                }
                match &r.reached {
                    Ok(kind) => println!("Certificate: {} (the address answered)", kind.describe()),
                    Err(e) => println!("HTTPS:       {e}"),
                }
                if !r.ok() {
                    println!();
                    println!("{}", setup_link::HINT);
                    return Ok(ExitCode::from(1));
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Admin { cmd } => admin(cmd),
    }
}

fn admin(cmd: AdminCmd) -> anyhow::Result<ExitCode> {
    match cmd {
        AdminCmd::CreateOwner { email, name, password_stdin, password_file, dir } => {
            let d = dir.resolve()?;
            let pw = read_password(password_stdin, password_file.as_deref())?;
            let o = open_dir(&d)?;
            if sserve::create_owner_unattended(&o.svc, &d, &email, name.as_deref(), &pw)? {
                println!("Created the owner {email}. Sign in, then finish setup (workspace, email, checks).");
                Ok(ExitCode::SUCCESS)
            } else {
                eprintln!("crewline: this server already has an owner; nothing was changed");
                Ok(ExitCode::from(1))
            }
        }
        AdminCmd::ResetPassword { email, clear_two_factor, public_url: given, dir } => {
            let d = dir.resolve()?;
            let o = open_dir(&d)?;
            let cfg = public_url(&o.svc, given)?;
            let acct = user_id_by_email(&o.svc, &email)?;
            let token = crypto::new_token();
            let h = crypto::sha256_hex(&token);
            let expires = auth::iso(Utc::now() + Duration::hours(auth::RESET_HOURS));
            let e2 = expires.clone();
            o.svc.command(&shell_admin(), None, move |w| {
                service::create_reset_link(w, &acct.id, &h, clear_two_factor, &e2, Some(SERVER_ADMIN))
            })?;
            println!(
                "A one-time reset link for {email}{}:",
                if clear_two_factor { " (it also clears two-factor sign-in)" } else { "" }
            );
            println!();
            println!("  {}", cfg.link(&format!("/signin#reset={token}")));
            println!();
            println!("It works once and expires at {expires}.");
            Ok(ExitCode::SUCCESS)
        }
        AdminCmd::Reset2fa { email, dir } => {
            let o = open_dir(&dir.resolve()?)?;
            let acct = user_id_by_email(&o.svc, &email)?;
            let was = o.svc.command(&shell_admin(), None, move |w| service::clear_two_factor(w, &acct.id))?;
            println!(
                "{}",
                if was {
                    format!("Two-factor sign-in is cleared for {email}; they set it up again after signing in.")
                } else {
                    format!("{email} had no two-factor sign-in; nothing to clear.")
                }
            );
            Ok(ExitCode::SUCCESS)
        }
        AdminCmd::DisableUser { email, dir } => set_disabled(&dir, &email, true),
        AdminCmd::EnableUser { email, dir } => set_disabled(&dir, &email, false),
        AdminCmd::ListUsers { json, dir } => {
            let o = open_dir(&dir.resolve()?)?;
            let users = o.svc.store().read(store::users)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&users)?);
            } else {
                let mut out = std::io::stdout().lock();
                writeln!(out, "{:<28} {:<32} {:<7} {:<9} {:<4} SESSIONS", "NAME", "EMAIL", "ROLE", "STATE", "2FA")?;
                for u in users {
                    let a = &u.account;
                    let state = if a.disabled {
                        "disabled"
                    } else if a.can_sign_in {
                        "active"
                    } else {
                        "no login"
                    };
                    writeln!(
                        out,
                        "{:<28} {:<32} {:<7} {:<9} {:<4} {}",
                        a.name,
                        a.email.as_deref().unwrap_or("-"),
                        a.role,
                        state,
                        if a.two_factor { "on" } else { "off" },
                        u.sessions
                    )?;
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        AdminCmd::SignOutEveryone { dir } => {
            let o = open_dir(&dir.resolve()?)?;
            let n = o.svc.command(&shell_admin(), None, service::sign_out_everyone)?;
            println!("Signed everyone out ({n} session{}).", if n == 1 { "" } else { "s" });
            Ok(ExitCode::SUCCESS)
        }
        AdminCmd::SetPublicUrl { url, dir } => {
            let o = open_dir(&dir.resolve()?)?;
            let cfg = ServerConfig::from_input(&Input {
                public_url: Some(&url),
                bind: None,
                trusted_proxies: None,
                allow_insecure_http: false,
                backup_hour: None,
            })?;
            let new_url = cfg.public_url.clone();
            let old_url =
                o.svc.store().read(|c| store::setting(c, "public_url"))?.and_then(|v| v.as_str().map(str::to_string));
            let old_u = old_url.clone();
            let new_u = new_url.clone();
            o.svc.command(&shell_admin(), None, move |w| {
                store::set_setting(w.tx, "public_url", &serde_json::json!(new_u))?;
                let iid: String = w.tx.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))?;
                w.event(
                    "instance",
                    &iid,
                    None,
                    "updated",
                    &[crewline_core::service::Change {
                        field: "public_url".into(),
                        old: serde_json::json!(old_u),
                        new: serde_json::json!(new_u),
                    }],
                )?;
                Ok(())
            })?;
            // If switching between a private LAN box IP and a public domain,
            // update lan_box_ip / lan_box and reissue the leaf if still on LAN.
            let host_clean = cfg.host.trim_start_matches('[').trim_end_matches(']');
            if let Ok(ip) = host_clean.parse::<std::net::IpAddr>()
                && crewline_core::features::lan::net::is_private(ip, true)
            {
                let port = cfg
                    .authority
                    .rsplit_once(':')
                    .filter(|(_, p)| !p.contains(']'))
                    .and_then(|(_, p)| p.parse::<u16>().ok())
                    .unwrap_or(crewline_core::features::lan::DEFAULT_PORT);
                o.svc.store().write(|tx| {
                    store::set_setting(tx, "lan_box_ip", &serde_json::json!(ip.to_string()))?;
                    crewline_core::features::lan::service::set_port(tx, port)
                })?;
                if crewline_core::features::lan::tls::TlsManager::exists(&o.dir)
                    && let Ok(tls) = crewline_core::features::lan::tls::TlsManager::open(&o.dir)
                {
                    let mut names = vec![ip.to_string()];
                    if let Some(n) = crewline_core::features::lan::tls::local_hostname() {
                        names.push(n);
                    }
                    let _ = tls.ensure_leaf(&names);
                }
            } else {
                o.svc.store().write(|tx| {
                    store::set_setting(
                        tx,
                        crewline_core::features::lan::host::SETTING_LAN_BOX,
                        &serde_json::json!(false),
                    )
                })?;
            }
            println!("Public address set to {new_url}.");
            println!(
                "Restart the server so the new address takes effect. Teammates' Claude Code connections must be re-added at {new_url}/mcp."
            );
            Ok(ExitCode::SUCCESS)
        }
        AdminCmd::ListDevices { json, dir } => {
            let o = open_dir(&dir.resolve()?)?;
            let list = o.svc.store().read(|c| crewline_core::features::sync_s1::authority::device::list(c, None))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else if list.is_empty() {
                println!("No devices have offline copies.");
            } else {
                for d in &list {
                    let st = if d.revoked_at.is_some() { "revoked" } else { "active" };
                    println!("{}  {}  {}  {}  last seen {}", d.id, d.user.name, d.name, st, d.last_seen_at);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        AdminCmd::RevokeDevice { id, dir } => {
            let o = open_dir(&dir.resolve()?)?;
            let id2 = id.clone();
            let done = o.svc.command(&shell_admin(), None, move |w| {
                crewline_core::features::sync_s1::authority::device::revoke(w, &id2, Some(SERVER_ADMIN), "revoked")
            })?;
            if done {
                println!("Revoked device {id}.");
            } else {
                println!("Device {id} was already revoked or not found.");
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn set_disabled(dir: &DataDirArg, email: &str, disabled: bool) -> anyhow::Result<ExitCode> {
    let o = open_dir(&dir.resolve()?)?;
    let e = email.to_string();
    let acct = o
        .svc
        .store()
        .read(move |c| {
            c.query_row("SELECT id FROM user WHERE lower(email) = lower(?1) AND deleted_at IS NULL", [&e], |r| {
                r.get::<_, String>(0)
            })
            .map_err(Into::into)
        })
        .map_err(|_| anyhow::anyhow!("nobody here has the email {email}"))?;
    let n = o.svc.command(&shell_admin(), None, move |w| service::set_disabled(w, &acct, disabled))?;
    if disabled {
        println!("Disabled {email}; {n} session{} ended.", if n == 1 { "" } else { "s" });
        // The running server's Google pusher ends their Google link at its
        // next run.
        println!("Their API tokens and calendar subscribe links were revoked.");
    } else {
        println!("{email} can sign in again.");
    }
    Ok(ExitCode::SUCCESS)
}

/// Should `crewline restore` take the team-server route?
pub fn is_server_restore(dir: &Path, file: Option<&Path>) -> bool {
    srestore::is_server(dir, file)
}

/// `crewline restore` on a team server (plan, 9.6). The server must be
/// stopped: in compose, `docker compose stop crewline`, then `docker compose
/// run --rm crewline restore ...`, then start it again.
pub fn restore(
    dir: &Path,
    file: Option<PathBuf>,
    pre_upgrade: bool,
    yes: bool,
    a: RestoreArgs,
) -> anyhow::Result<ExitCode> {
    let lock = DataLock::try_acquire(dir).map_err(|_| {
        anyhow::anyhow!(
            "the server is running with this data folder. Stop it first (compose: `docker compose stop crewline`, \
             then `docker compose run --rm crewline restore ...`)"
        )
    })?;
    let source = match (file, pre_upgrade) {
        (Some(f), false) => crewline_core::ops::restore::Source::File(f),
        (None, true) => crewline_core::ops::restore::Source::PreUpgrade,
        _ => anyhow::bail!("name a backup file, or pass --pre-upgrade"),
    };
    let planned = srestore::plan(dir, source, a.epoch_above)?;
    println!("{}", planned.summary());
    println!(
        "Sessions, passwords, two-factor and invites come back as they were in the backup{}.",
        if a.sign_out_everyone { "; then everyone is signed out (--sign-out-everyone)" } else { "" }
    );
    if a.revoke_tokens {
        println!("Every API token and calendar link is revoked when the server starts (--revoke-tokens).");
    }
    if !yes {
        print!("Restore it? Type yes to continue: ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if answer.trim() != "yes" {
            planned.discard();
            println!("Nothing was changed.");
            return Ok(ExitCode::from(1));
        }
    }
    let r = srestore::commit_with(&lock, planned, a.sign_out_everyone, a.revoke_tokens)?;
    println!("Restored from {}.", r.restored_from.display());
    if let Some(k) = r.previous_kept_as {
        println!("The workspace it replaced is kept as {}.", k.display());
    }
    println!("New epoch: {} (counter {}).", r.epoch, r.epoch.counter);
    println!("Start the server: open windows reload, and the admin page shows what came back.");
    Ok(ExitCode::SUCCESS)
}
