//! The `teambrew` program. The desktop window starts `teambrew serve
//! --desktop`; the other commands work on a data folder directly.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use teambrew_core::api::desktop;
use teambrew_core::ops::{self, DataLock, backup, doctor, restore};
use teambrew_core::{config, health};

mod slices;

#[derive(Parser)]
#[command(name = "teambrew", version, about = "Teambrew: a team project planner. Pre-release (M0).")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args, Clone)]
struct DataDir {
    /// The data folder. Default: ~/.local/share/teambrew
    #[arg(long, env = "TEAMBREW_DATA_DIR")]
    data_dir: Option<PathBuf>,
}

impl DataDir {
    fn resolve(&self) -> anyhow::Result<PathBuf> {
        Ok(match &self.data_dir {
            Some(d) => d.clone(),
            None => config::default_data_dir()?,
        })
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the app. The desktop window starts it with --desktop (or --hosted).
    Serve {
        /// Run for the desktop window: loopback only, launch secret on stdin.
        #[arg(long)]
        desktop: bool,
        /// Run as a desktop host: loopback window listener + LAN HTTPS listener.
        #[arg(long)]
        hosted: bool,
        #[command(flatten)]
        dir: DataDir,
        /// Listen on this port (default: the last one, else any free port).
        #[arg(long)]
        port: Option<u16>,
        /// LAN HTTPS listener port for --hosted (default: stored port or 47300).
        #[arg(long)]
        lan_port: Option<u16>,
        /// Open a workspace on a network drive anyway (WAL mode may corrupt it).
        #[arg(long = "i-understand-network-fs")]
        network_fs: bool,
        /// Team server options (without --desktop or --hosted).
        #[command(flatten)]
        server: slices::server::ServeArgs,
    },
    /// Write a backup archive (a checked database copy and a manifest).
    Backup {
        #[command(flatten)]
        dir: DataDir,
        /// Write the archive here instead of the backups folder.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Restore a backup archive or snapshot. The app must be closed.
    Restore {
        /// A backup archive (.tar) or snapshot (.db).
        file: Option<PathBuf>,
        /// Restore the newest snapshot taken before an upgrade.
        #[arg(long, conflicts_with = "file")]
        pre_upgrade: bool,
        /// Do not ask for confirmation.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        dir: DataDir,
        /// Team server options.
        #[command(flatten)]
        server: slices::server::RestoreArgs,
    },
    /// Check an install, running or not.
    Doctor {
        #[command(flatten)]
        dir: DataDir,
        #[arg(long)]
        json: bool,
    },
    /// Exit 0 when the running app answers /healthz.
    Healthcheck {
        /// The address to check (default: the running desktop app's).
        #[arg(long)]
        url: Option<String>,
        #[command(flatten)]
        dir: DataDir,
    },

    // Each slice's subcommands live in slices/<slice>.rs.
    #[command(flatten)]
    Server(slices::server::Cmd),

    #[command(flatten)]
    Moves(slices::moves::Cmd),

    #[command(flatten)]
    Team(slices::team::Cmd),

    #[command(flatten)]
    Schedule(slices::schedule::Cmd),

    #[command(flatten)]
    Calendar(slices::calendar::Cmd),

    #[command(flatten)]
    Ai(slices::ai::Cmd),

    #[command(flatten)]
    MergeImport(slices::merge_import::Cmd),

    // Release and operations: migrate --check, update-check, reminders.
    #[command(flatten)]
    ReleaseOps(slices::release_ops::Cmd),

    #[command(flatten)]
    Lan(slices::lan::Cmd),
}

fn main() -> ExitCode {
    // Old CREWLINE_* variables still work (before any thread starts).
    teambrew_core::config::adopt_legacy_env();
    // Everything Teambrew writes is readable only by this user.
    teambrew_core::platform::private_umask();
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("teambrew: {e}");
            ExitCode::from(1)
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    match cli.cmd {
        Cmd::Serve { desktop: is_desktop, hosted: is_hosted, dir, port, lan_port, network_fs, server } => {
            if is_hosted {
                let data_dir = dir.resolve()?;
                let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
                let opts = teambrew_core::features::lan::hosted::HostedOptions {
                    data_dir,
                    port,
                    lan_port,
                    allow_network_fs: network_fs,
                };
                return match rt.block_on(teambrew_core::features::lan::hosted::run(opts)) {
                    Ok(()) => Ok(ExitCode::SUCCESS),
                    Err(e) => {
                        desktop::emit(serde_json::json!({ "event": "error", "message": e.to_string() }));
                        eprintln!("teambrew: {e}");
                        Ok(ExitCode::from(2))
                    }
                };
            }
            if !is_desktop {
                // A team server (the server slice).
                return slices::server::serve(dir.resolve()?, port, network_fs, server);
            }
            let data_dir = dir.resolve()?;
            let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
            match rt.block_on(desktop::run(desktop::Options { data_dir, port, allow_network_fs: network_fs })) {
                Ok(()) => Ok(ExitCode::SUCCESS),
                Err(e) => {
                    desktop::emit(serde_json::json!({ "event": "error", "message": e.to_string() }));
                    eprintln!("teambrew: {e}");
                    Ok(ExitCode::from(2))
                }
            }
        }
        Cmd::Backup { dir, out } => {
            let d = dir.resolve()?;
            slices::release_ops::refuse_foreign(&d)?;
            let r = backup::backup(&d, out.as_deref())?;
            println!(
                "Backup written: {} ({} KB, schema {}, {} events)",
                r.path.display(),
                r.bytes / 1024,
                r.manifest.file.schema,
                r.manifest.file.events
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Restore { file, pre_upgrade, yes, dir, server } => {
            let d = dir.resolve()?;
            if slices::server::is_server_restore(&d, file.as_deref()) {
                return slices::server::restore(&d, file, pre_upgrade, yes, server);
            }
            let lock = DataLock::try_acquire(&d)?;
            let source = match (file, pre_upgrade) {
                (Some(f), false) => restore::Source::File(f),
                (None, true) => restore::Source::PreUpgrade,
                _ => anyhow::bail!("name a backup file, or pass --pre-upgrade"),
            };
            let prepared = restore::prepare(&d, source)?;
            println!("{}", prepared.summary());
            if !yes {
                print!("Restore it? Type yes to continue: ");
                std::io::stdout().flush()?;
                let mut answer = String::new();
                std::io::stdin().lock().read_line(&mut answer)?;
                if answer.trim() != "yes" {
                    prepared.discard();
                    println!("Nothing was changed.");
                    return Ok(ExitCode::from(1));
                }
            }
            let r = restore::commit(&lock, prepared)?;
            println!("Restored from {} (schema {}).", r.restored_from.display(), r.schema);
            if let Some(k) = r.previous_kept_as {
                println!("The workspace it replaced is kept as {}.", k.display());
            }
            println!("Open the app to finish: it upgrades the file if needed.");
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Doctor { dir, json } => {
            let d = dir.resolve()?;
            let checks = doctor::run(&d);
            let failed = checks.iter().any(|c| c.level == doctor::Level::Fail);
            if json {
                println!("{}", serde_json::to_string_pretty(&checks)?);
            } else {
                for c in &checks {
                    let tag = match c.level {
                        doctor::Level::Ok => "ok  ",
                        doctor::Level::Warn => "WARN",
                        doctor::Level::Fail => "FAIL",
                    };
                    println!("{tag}  {:<17} {}", c.name, c.detail);
                }
            }
            Ok(if failed { ExitCode::from(1) } else { ExitCode::SUCCESS })
        }
        Cmd::Healthcheck { url, dir } => {
            let base = match url {
                Some(u) => u,
                None => {
                    let d = dir.resolve()?;
                    let info = ops::read_run_info(&d).ok_or_else(|| anyhow::anyhow!("Teambrew is not running here"))?;
                    format!("http://127.0.0.1:{}", info.port)
                }
            };
            match health::get_healthz(&base) {
                Ok(()) => {
                    println!("ok");
                    Ok(ExitCode::SUCCESS)
                }
                Err(e) => {
                    eprintln!("teambrew: {base}/healthz: {e}");
                    Ok(ExitCode::from(1))
                }
            }
        }

        Cmd::Server(c) => slices::server::run(c),

        Cmd::Moves(c) => slices::moves::run(c),

        Cmd::Team(c) => slices::team::run(c),

        Cmd::Schedule(c) => slices::schedule::run(c),

        Cmd::Calendar(c) => slices::calendar::run(c),

        Cmd::Ai(c) => slices::ai::run(c),

        Cmd::MergeImport(c) => slices::merge_import::run(c),

        Cmd::ReleaseOps(c) => slices::release_ops::run(c),

        Cmd::Lan(c) => slices::lan::run(c),
    }
}
