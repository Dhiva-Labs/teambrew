//! The `crewline` subcommands of the moves slice (docs/dev/SLICES.md). Owned by
//! that slice; main.rs flattens them into the command list.
//!
//! - `crewline export --bundle`: "Move to a server" from a shell. Writes the
//!   workspace file for the server and locks this desktop copy.
//! - `crewline import <file>`: imports a desktop workspace into a fresh
//!   server's data folder, only while it has no workspace (plan, 9.3).

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Subcommand;
use crewline_core::db::{self, Store, migrate};
use crewline_core::features::moves::{self, bundle};
use crewline_core::ops::{self, DataLock, upgrade};
use crewline_core::service::{Actor, Service, Via, query};

#[derive(Subcommand)]
pub enum Cmd {
    /// Write a workspace file: `--bundle` for a team server ("Move to a
    /// server"), or `--to-desktop` to export a hosted/server workspace as a
    /// standalone desktop file (credentials stripped, history kept).
    Export {
        /// Write a workspace bundle, for `crewline import` or the server's setup page.
        #[arg(long, conflicts_with = "to_desktop")]
        bundle: bool,
        /// Export a hosted or server workspace to a standalone desktop archive (credentials stripped).
        #[arg(long, conflicts_with = "bundle")]
        to_desktop: bool,
        /// Where to write it (default: exports/ in the data folder).
        #[arg(long)]
        out: Option<PathBuf>,
        /// The server's address, if it exists yet; named in the lock message here (--bundle only).
        #[arg(long)]
        moved_to: Option<String>,
        #[command(flatten)]
        dir: crate::DataDir,
    },
    /// Import a desktop workspace into this server's data folder. Only into
    /// a fresh server: refused once it has a workspace.
    Import {
        /// The file from "Move to a server" (a desktop backup archive, or the
        /// database of a desktop that is not running, works too).
        file: PathBuf,
        #[command(flatten)]
        dir: crate::DataDir,
    },
}

pub fn run(cmd: Cmd) -> anyhow::Result<ExitCode> {
    match cmd {
        Cmd::Export { bundle: is_bundle, to_desktop, out, moved_to, dir } => {
            if !is_bundle && !to_desktop {
                anyhow::bail!("pass either --bundle (for a team server) or --to-desktop (for a local desktop file)");
            }
            let d = dir.resolve()?;
            if to_desktop {
                let r = crewline_core::features::lan::host::export_to_desktop_archive(
                    &d,
                    out.as_deref(),
                    false,
                    true,
                    "crewline-desktop-",
                )?;
                println!(
                    "Wrote desktop workspace archive {} ({} KB, {} events; credentials stripped, history kept).",
                    r.path.display(),
                    r.bytes.div_ceil(1024),
                    r.events
                );
                println!(
                    "Open it on any desktop with Settings > Where this workspace lives > Replace with a backup or exported workspace."
                );
                return Ok(ExitCode::SUCCESS);
            }
            let path = ops::db_path(&d);
            if !path.exists() {
                anyhow::bail!("there is no workspace in {}", d.display());
            }
            {
                let conn = db::connect(&path)?;
                match migrate::plan(&conn)? {
                    migrate::Plan::UpToDate => {}
                    migrate::Plan::Newer { file, .. } => return Err(migrate::newer(file).into()),
                    _ => anyhow::bail!("open the Crewline app once first, so it upgrades this workspace"),
                }
                upgrade::check_open_file(&conn, "desktop")?;
            }
            let svc = Service::new(Arc::new(Store::open(&path)?));
            let owner = svc.store().read(query::owner)?;
            let actor = Actor { user_id: owner.map(|o| o.id), via: Via::Cli, agent: None };
            let r = bundle::export_bundle(&svc, &actor, &d, out.as_deref(), moved_to.as_deref())?;
            println!("Wrote {} ({} KB, {} events).", r.path.display(), r.bytes.div_ceil(1024), r.events);
            let to = moves::moved_to_name(r.moved_to.as_deref());
            if r.locked_now {
                println!("This workspace is now read-only here: it moved to {to}.");
            } else {
                println!("This workspace was already locked (moved to {to}); the file was written again.");
            }
            println!("On the server, choose \"Import a desktop workspace\" in setup, or run: crewline import <file>");
            println!("If the move fails, Settings > Where this workspace lives > \"Unlock and keep editing here\".");
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Import { file, dir } => {
            let d = dir.resolve()?;
            if dir.data_dir.is_none() && !ops::db_path(&d).exists() {
                // The default folder is the desktop app's own: never make it a server's.
                anyhow::bail!(
                    "{} is the desktop app's data folder and holds no server workspace; \
                     give the server's data folder with --data-dir",
                    d.display()
                );
            }
            crewline_core::config::prepare_data_dir(&d)?;
            match DataLock::try_acquire(&d) {
                Ok(lock) => {
                    let r = moves::import_desktop_as(&lock, &file, &moves::cli_actor())?;
                    println!(
                        "Imported \"{}\": {}, {}, {} and {}, each marked as imported.",
                        r.workspace_name,
                        count(r.people, "person", "people"),
                        count(r.projects, "project", "projects"),
                        count(r.tasks, "task", "tasks"),
                        count(r.events, "event", "events"),
                    );
                    if !r.source_moved {
                        println!(
                            "Note: this file was not written by \"Move to a server\", so the desktop copy is not \
                             locked. Changes made there from now on do not reach this server."
                        );
                    }
                    if let Some(name) = r.owner_name {
                        println!("{name} is the owner. Open the setup link to set their email and password.");
                    }
                    if !r.people_without_sign_in.is_empty() {
                        println!(
                            "{} without sign-in become pending invites; none are sent until you choose to.",
                            count(r.people_without_sign_in.len(), "person", "people")
                        );
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Err(crewline_core::Error::Refused(_)) => {
                    // Someone holds the folder: stage only for a running server.
                    let mode = db::connect_untrusted(&ops::db_path(&d))
                        .and_then(|c| ops::file_info(&c))
                        .ok()
                        .and_then(|i| i.mode);
                    if mode.as_deref() != Some("server") {
                        anyhow::bail!(
                            "{} is in use and holds no server workspace; import into a server's data folder",
                            d.display()
                        );
                    }
                    let staged = moves::stage_import(&d, &file)?;
                    println!(
                        "The server is running with this data folder. The file passed its checks and is staged as {}; \
                         the server imports it while setup is still open.",
                        staged.display()
                    );
                    Ok(ExitCode::SUCCESS)
                }
                Err(e) => Err(e.into()),
            }
        }
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
