//! `crewline tls ...`: the built-in TLS of a desktop host or LAN box (D16,
//! plan 2.7). On a desktop host the keys are in `<data>/hosted/`; pass
//! that folder as `--data-dir`.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use crewline_core::config;
use crewline_core::features::lan::host::{hosted_dir, init_lan_box};
use crewline_core::features::lan::identity::{InstanceKey, b64};
use crewline_core::features::lan::join::ClaimLink;
use crewline_core::features::lan::tls::{CaOptions, TlsManager};
use crewline_core::features::server::{setup_key, store};
use crewline_core::ops::{self, DataLock};

#[derive(clap::Args, Clone)]
pub struct Dir {
    /// The data folder that holds the LAN keys (a desktop host: <data>/hosted).
    #[arg(long, env = "CREWLINE_DATA_DIR")]
    data_dir: Option<PathBuf>,
}

impl Dir {
    fn resolve(&self) -> anyhow::Result<PathBuf> {
        Ok(match &self.data_dir {
            Some(d) => d.clone(),
            None => config::default_data_dir()?,
        })
    }

    /// Resolves the folder containing `lan/` keys: uses `<dir>/hosted` when
    /// `<dir>` is a desktop host's outer data folder.
    fn resolve_lan(&self) -> anyhow::Result<PathBuf> {
        let d = self.resolve()?;
        if TlsManager::exists(&d) {
            return Ok(d);
        }
        let h = hosted_dir(&d);
        if TlsManager::exists(&h) {
            return Ok(h);
        }
        Ok(d)
    }
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Initialise a Crewline install (for an always-on LAN box, pass --lan).
    Init {
        /// Set up an always-on LAN box with built-in TLS and an IP public address.
        #[arg(long)]
        lan: bool,
        /// Private IP address to bind and put in the public URL (default: auto-detected).
        #[arg(long)]
        ip: Option<IpAddr>,
        /// HTTPS port for the LAN box (default: 47300, fallback 47301..47309).
        #[arg(long)]
        port: Option<u16>,
        /// Start serving right after (same as running `crewline serve`).
        #[arg(long)]
        start: bool,
        #[command(flatten)]
        dir: Dir,
    },
    /// A new one-time admin key for an office LAN box that has no owner yet.
    /// The old key stops working at once.
    AdminKey {
        #[command(flatten)]
        dir: Dir,
    },
    /// The team CA of a desktop host or LAN box: show, export, rotate.
    Tls {
        #[command(subcommand)]
        cmd: TlsCmd,
    },
}

#[derive(Subcommand)]
pub enum TlsCmd {
    /// Show the CA fingerprint teammates compare when they type an address.
    ShowCa {
        #[command(flatten)]
        dir: Dir,
        #[arg(long)]
        json: bool,
    },
    /// Print the CA certificate (PEM), e.g. for NODE_EXTRA_CA_CERTS.
    ExportCa {
        #[command(flatten)]
        dir: Dir,
        /// Write it to this file instead of standard output.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Make a new CA and leaf. Every teammate must join again.
    RotateCa {
        #[command(flatten)]
        dir: Dir,
        /// Confirm: every existing pin stops working.
        #[arg(long)]
        yes: bool,
    },
    /// Make a new instance key. Teammates' stored keys stop matching.
    RotateInstanceKey {
        #[command(flatten)]
        dir: Dir,
        /// Confirm: teammates must join again.
        #[arg(long)]
        yes: bool,
    },
}

fn open(dir: &Path) -> anyhow::Result<TlsManager> {
    if !TlsManager::exists(dir) {
        anyhow::bail!("{} has no team CA: sharing was never turned on here", dir.display());
    }
    Ok(TlsManager::open(dir)?)
}

pub fn run(cmd: Cmd) -> anyhow::Result<ExitCode> {
    match cmd {
        Cmd::Init { lan, ip, port, start, dir } => {
            if !lan {
                anyhow::bail!("pass --lan to initialise an always-on LAN box");
            }
            let d = dir.resolve()?;
            let rep = init_lan_box(&d, ip, port)?;
            println!("Initialised Crewline LAN box in {}", rep.data_dir.display());
            println!("Public address:      {}", rep.public_url);
            if let Some(n) = &rep.local_name {
                println!("Local mDNS name:     https://{n}:{}", rep.port);
            }
            println!("Team CA fingerprint: {}", rep.ca_fingerprint);
            println!("Instance ID:         {}", rep.instance_id);
            println!();
            if owner_exists(&d) {
                println!("This box already has an owner: sign in at {}/signin.", rep.public_url);
                println!(
                    "Lost the owner's password? Run: crewline admin reset-password <email> --data-dir {}",
                    d.display()
                );
            } else {
                let k = setup_key::issue(&d)?;
                print_admin_key(&d, &rep.ip.to_string(), rep.port, Some(&rep.instance_id), &k)?;
            }
            println!();
            if start {
                println!("Starting the server (Ctrl+C stops it)...");
                return crate::slices::server::serve(d, None, false, Default::default());
            }
            println!("Next steps:");
            println!("  1. Start the server: crewline serve --data-dir {}", d.display());
            println!("     (always on: docs/OFFICE-SERVER.md has a systemd unit)");
            println!("  2. Open the port {} in this machine's firewall, for your office network only.", rep.port);
            println!("  3. Reserve {} for this machine in your router (a DHCP reservation).", rep.ip);
            println!(
                "  4. In the desktop app: Join a team, then \"I'm setting up this server\": paste the setup string."
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::AdminKey { dir } => {
            let d = dir.resolve_lan()?;
            admin_key(&d)
        }
        Cmd::Tls { cmd } => run_tls(cmd),
    }
}

fn run_tls(cmd: TlsCmd) -> anyhow::Result<ExitCode> {
    match cmd {
        TlsCmd::ShowCa { dir, json } => {
            let d = dir.resolve_lan()?;
            let m = open(&d)?;
            let pin = m.ca_pin();
            let key = InstanceKey::load(&d).ok().map(|k| b64(&k.public_key()));
            if json {
                let v = serde_json::json!({
                    "fingerprint": pin.display(),
                    "sha256": pin.to_hex(),
                    "sha256_b64url": pin.to_b64url(),
                    "constrained_to": m.permitted_dns(),
                    "ca_not_after": m.ca_not_after(),
                    "leaf_names": m.leaf_names(),
                    "leaf_not_after": m.leaf_not_after(),
                    "instance_public_key": key,
                });
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!("Team CA fingerprint: {}", pin.display());
                println!("SHA-256 of the CA key: {}", pin.to_hex());
                match m.permitted_dns() {
                    Some(n) => println!("Limited to: {n} and private addresses"),
                    None => println!("Limited to: nothing (no name constraints)"),
                }
                println!("CA valid until: {}", m.ca_not_after());
                let names = m.leaf_names();
                println!(
                    "Certificate names: {}",
                    if names.is_empty() { "(none yet)".to_string() } else { names.join(", ") }
                );
                println!("Certificate valid until: {}", m.leaf_not_after());
                if let Some(k) = key {
                    println!("Instance key: {k}");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        TlsCmd::ExportCa { dir, out } => {
            let m = open(&dir.resolve_lan()?)?;
            match out {
                Some(p) => {
                    std::fs::write(&p, m.ca_pem())?;
                    eprintln!("Wrote {} (fingerprint {})", p.display(), m.ca_pin().display());
                }
                None => print!("{}", m.ca_pem()),
            }
            Ok(ExitCode::SUCCESS)
        }
        TlsCmd::RotateCa { dir, yes } => {
            let d = dir.resolve_lan()?;
            if !yes {
                eprintln!(
                    "This makes a new team CA: every teammate's pin stops working and they join again. Run again with --yes."
                );
                return Ok(ExitCode::from(2));
            }
            let _lock = DataLock::try_acquire(&d)?;
            let names = if TlsManager::exists(&d) { TlsManager::open(&d)?.leaf_names() } else { vec![] };
            let m = TlsManager::create(&d, &CaOptions::default())?;
            if !names.is_empty() {
                m.ensure_leaf(&names)?;
            }
            println!("New team CA fingerprint: {}", m.ca_pin().display());
            Ok(ExitCode::SUCCESS)
        }
        TlsCmd::RotateInstanceKey { dir, yes } => {
            let d = dir.resolve_lan()?;
            if !yes {
                eprintln!(
                    "This makes a new instance key: teammates' apps no longer recognise this host. Run again with --yes."
                );
                return Ok(ExitCode::from(2));
            }
            let _lock = DataLock::try_acquire(&d)?;
            let k = InstanceKey::rotate(&d)?;
            println!("New instance key: {}", b64(&k.public_key()));
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Does the server in `dir` have an owner? (A missing file: no.)
pub fn owner_exists(dir: &Path) -> bool {
    let p = ops::db_path(dir);
    p.is_file()
        && crewline_core::db::connect_untrusted(&p).ok().and_then(|c| store::owner_ready(&c).ok()).unwrap_or(false)
}

fn colon_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(":")
}

/// Prints a freshly made admin key with the setup string and browser link.
pub fn print_admin_key(
    dir: &Path,
    host: &str,
    port: u16,
    instance_id: Option<&str>,
    k: &setup_key::Issued,
) -> anyhow::Result<()> {
    let tls = TlsManager::open(dir)?;
    let link = ClaimLink {
        host: host.to_string(),
        port,
        key: k.key.clone(),
        ca: Some(tls.ca_pin()),
        instance_id: instance_id.map(str::to_string),
    };
    let cert_sha = setup_key::sha256(tls.ca_der().as_ref());
    println!("ADMIN KEY (shown once, works once, valid until {}):", k.expires_at);
    println!();
    println!("  {}", k.key);
    println!();
    println!("Setup string: paste it into the desktop app (Join a team, then \"I'm setting up this server\"):");
    println!();
    println!("  {}", link.to_url());
    println!();
    println!("Or open that same link in a browser on this network. The browser warns about the certificate;");
    println!("continue only if its issuer \"Crewline team CA\" has this SHA-256 certificate fingerprint:");
    println!("  {}", colon_hex(&cert_sha));
    println!();
    println!("Keep the key private: whoever uses it first becomes the owner. Only its hash is stored here;");
    println!("a new one (`crewline admin-key`) replaces it.");
    Ok(())
}

pub fn admin_key(d: &Path) -> anyhow::Result<ExitCode> {
    if !ops::db_path(d).is_file() || !TlsManager::exists(d) {
        anyhow::bail!("{} is not an office LAN box: run `crewline init --lan` first", d.display());
    }
    if owner_exists(d) {
        eprintln!(
            "crewline: this box already has an owner, so there is no admin key to make. Sign in, or run \
             `crewline admin reset-password <email> --data-dir {}`.",
            d.display()
        );
        return Ok(ExitCode::from(1));
    }
    let c = crewline_core::db::connect_untrusted(&ops::db_path(d))?;
    let url = store::setting(&c, "public_url")?.and_then(|v| v.as_str().map(str::to_string));
    let iid: Option<String> = c.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0)).ok();
    drop(c);
    let url = url.ok_or_else(|| anyhow::anyhow!("this box has no public address yet: run `crewline init --lan`"))?;
    let (host, port, _) = crewline_core::features::lan::join_routes::parse_host_port(&url)?;
    let k = setup_key::issue(d)?;
    print_admin_key(d, &host, port, iid.as_deref(), &k)?;
    Ok(ExitCode::SUCCESS)
}
