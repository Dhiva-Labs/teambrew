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
use crewline_core::features::lan::tls::{CaOptions, TlsManager};
use crewline_core::ops::DataLock;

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
        Cmd::Init { lan, ip, port, dir } => {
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
            println!("Team CA SHA-256:     {}", rep.ca_sha256);
            println!("Instance ID:         {}", rep.instance_id);
            println!();
            println!("Next steps:");
            println!(
                "  1. Create the owner: crewline admin create-owner --email you@example.com --password-stdin --data-dir {}",
                rep.data_dir.display()
            );
            println!(
                "     (or restore a sealed host archive: crewline restore <archive> --data-dir {})",
                rep.data_dir.display()
            );
            println!("  2. Start the server: crewline serve --data-dir {}", rep.data_dir.display());
            println!("  3. Reserve a static DHCP lease for {} on your router.", rep.ip);
            Ok(ExitCode::SUCCESS)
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
