//! The `crewline` subcommands of release and operations: `migrate --check`,
//! `update-check` and `reminders`. main.rs flattens them into the list.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use crewline_core::config;
use crewline_core::db::{self, Store, migrate};
use crewline_core::features::release_ops::{jobs, migrate_check, release_key, reminders, update};

#[derive(clap::Args, Clone)]
pub struct Dir {
    /// The data folder. Default: ~/.local/share/crewline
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
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Rehearse an upgrade on a copy: what this build's next start would do
    /// to the workspace, without touching it.
    Migrate {
        /// Rehearse only (the app itself migrates at its next start).
        #[arg(long)]
        check: bool,
        #[command(flatten)]
        dir: Dir,
        #[arg(long)]
        json: bool,
    },
    /// The daily update check: show it, switch it, or run it now.
    UpdateCheck {
        /// Turn the check on.
        #[arg(long, conflicts_with = "off")]
        on: bool,
        /// Turn the check off.
        #[arg(long)]
        off: bool,
        /// Check now.
        #[arg(long)]
        now: bool,
        /// Verify a release file (crewline-release.json) instead, with this
        /// build's release key or --public-key.
        #[arg(long, value_name = "FILE", conflicts_with_all = ["on", "off", "now"])]
        verify_file: Option<PathBuf>,
        /// The release key's public half, 64 hex characters (with --verify-file).
        #[arg(long, requires = "verify_file")]
        public_key: Option<String>,
        #[command(flatten)]
        dir: Dir,
        #[arg(long)]
        json: bool,
    },
    /// Show what the reminders and the digest would send now, per person.
    Reminders {
        #[command(flatten)]
        dir: Dir,
        #[arg(long)]
        json: bool,
    },
}

/// Refuses a data folder that belongs to another user, as `serve` does,
/// without creating or changing anything. A command run as root (a plain
/// `sudo crewline ...`) would otherwise leave root-owned files the service
/// can't read: an archive, or the database's `-wal` and `-shm`. A folder
/// that does not exist is left to the command to report.
pub fn refuse_foreign(dir: &Path) -> anyhow::Result<()> {
    let Ok(meta) = std::fs::metadata(dir) else { return Ok(()) };
    let me = unsafe { libc::geteuid() };
    if meta.uid() != me {
        anyhow::bail!(
            "{} belongs to another user (uid {}); run this as that user, for example \
             `sudo -u crewline crewline ... --data-dir {}`",
            dir.display(),
            meta.uid(),
            dir.display()
        );
    }
    Ok(())
}

/// Opens the workspace for a command that writes only this module's tables:
/// it must be at this build's schema (only the app migrates).
fn open_current(dir: &Path) -> anyhow::Result<Store> {
    refuse_foreign(dir)?;
    let path = dir.join(db::DB_FILE);
    if !path.exists() {
        anyhow::bail!("no workspace in {}", dir.display());
    }
    let c = db::connect_untrusted(&path)?;
    let v = migrate::user_version(&c)?;
    drop(c);
    if v < migrate::LATEST {
        anyhow::bail!("the workspace is at schema {v}; open the app once to finish its upgrade");
    }
    if v > migrate::LATEST {
        anyhow::bail!("{}", migrate::newer(v));
    }
    Ok(Store::open(&path)?)
}

pub fn run(cmd: Cmd) -> anyhow::Result<ExitCode> {
    match cmd {
        Cmd::Migrate { check, dir, json } => {
            if !check {
                anyhow::bail!(
                    "only `crewline migrate --check` exists: the app upgrades the workspace at its next start"
                );
            }
            let d = dir.resolve()?;
            refuse_foreign(&d)?;
            let r = migrate_check::rehearse(&d)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!(
                    "{}: schema {}, {} events, mode {}",
                    r.file.display(),
                    r.from,
                    r.events,
                    r.mode.as_deref().unwrap_or("?")
                );
                for s in &r.steps {
                    println!("  step {:>2} {}{}", s.version, s.name, if s.empty { " (no changes)" } else { "" });
                }
                if let Some(e) = &r.error {
                    println!("Problem: {e}");
                }
                for a in &r.advice {
                    println!("{a}");
                }
            }
            Ok(if r.verdict.goes_through() { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        Cmd::UpdateCheck { on, off, now, verify_file, public_key, dir, json } => {
            if let Some(file) = verify_file {
                let key = match public_key.as_deref() {
                    Some(h) => release_key::key_from_hex(h)
                        .ok_or_else(|| anyhow::anyhow!("--public-key must be 64 hex characters"))?,
                    None => release_key::public_key()
                        .ok_or_else(|| anyhow::anyhow!("this build has no release key; pass --public-key"))?,
                };
                let r = update::verify(&std::fs::read(&file)?, &key)?;
                println!("Good signature: Crewline {}{}", r.version, if r.security { " (security fix)" } else { "" });
                return Ok(ExitCode::SUCCESS);
            }
            let store = open_current(&dir.resolve()?)?;
            let policy = update::Policy::from_build();
            let at = chrono::Utc::now();
            if on || off {
                update::set_enabled(&store, &policy, on, at)?;
            }
            if now {
                match update::check_now(&store, &policy, &update::HttpsFetcher, &update::update_url(), at) {
                    Ok((update::Verdict::Available, r)) => println!("Crewline {} is out.", r.version),
                    Ok(_) => println!("Up to date."),
                    Err(e) => {
                        eprintln!("crewline: the update check failed: {e}");
                        return Ok(ExitCode::from(1));
                    }
                }
            }
            let st = store.read(|c| update::status(c, &policy))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&st)?);
            } else {
                match &st.reason {
                    Some(why) => println!("{why}"),
                    None => {
                        println!(
                            "The update check is {}{}.",
                            if st.enabled { "on" } else { "off" },
                            if st.set_by_environment { " (set by CREWLINE_UPDATE_CHECK)" } else { "" }
                        );
                        println!("{}", st.what_it_does);
                        if let Some(at) = &st.last_checked_at {
                            println!("Last checked: {at}");
                        }
                        if let Some(e) = &st.last_error {
                            println!("Last error: {e}");
                        }
                        if let Some(u) = &st.update {
                            println!("Crewline {} is out (this is {}).", u.version, st.running);
                        }
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Reminders { dir, json } => {
            let store = open_current(&dir.resolve()?)?;
            let desktop = store.read(|c| Ok(crewline_core::ops::file_info(c)?.mode.as_deref() == Some("desktop")))?;
            let hooks = jobs::Hooks { unassigned_to_owner: desktop, ..Default::default() };
            let plans = store.read(|c| reminders::plan(c, chrono::Utc::now(), &hooks))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&plans)?);
            } else if plans.is_empty() {
                println!("Nothing is due for anyone.");
            } else {
                for p in &plans {
                    println!(
                        "{} ({}, slot {} 08:00){}",
                        p.person.name,
                        p.person.timezone,
                        p.day,
                        if p.digest { ", digest by email" } else { "" }
                    );
                    for t in &p.overdue {
                        println!("  overdue       {} {} (due {})", t.key, t.title, t.due);
                    }
                    for t in &p.due_tomorrow {
                        println!("  due tomorrow  {} {}", t.key, t.title);
                    }
                }
                println!("Already-sent reminders are not sent again; the scheduler sends the rest.");
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}
