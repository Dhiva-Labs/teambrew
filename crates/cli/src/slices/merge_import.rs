//! The `crewline` subcommands for M7 project export and merge import:
//!
//! - `crewline export-projects <KEY>... --out FILE`
//! - `crewline import-projects FILE [--yes]`

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Subcommand;
use crewline_core::db::{self, Store, migrate};
use crewline_core::features::merge_import::bundle;
use crewline_core::features::merge_import::service::export::{ExportRequest, export_projects};
use crewline_core::features::merge_import::service::{self, ImportChoices};
use crewline_core::ops;
use crewline_core::service::{Actor, SERVER_ADMIN, Service, Via, query};

#[derive(Subcommand)]
pub enum Cmd {
    /// Export chosen projects (with their full history) into a project bundle.
    ExportProjects {
        /// Project keys or ids to export.
        #[arg(required = true)]
        projects: Vec<String>,
        /// Where to write the project bundle (.tar).
        #[arg(long)]
        out: PathBuf,
        #[command(flatten)]
        dir: crate::DataDir,
    },
    /// Merge-import a project bundle into an existing workspace or server.
    ImportProjects {
        /// The project bundle file from `crewline export-projects` or the UI.
        file: PathBuf,
        /// Do not ask for confirmation (and leave people without email as placeholders).
        #[arg(long)]
        yes: bool,
        /// Override a project's key as `<ID_OR_KEY>=<NEW_KEY>`. May be repeated.
        #[arg(long = "key")]
        keys: Vec<String>,
        /// Give an email for someone without one as `<ID_OR_NAME>=<EMAIL>`. May be repeated.
        #[arg(long = "email")]
        emails: Vec<String>,
        /// Leave people who still have no email as people without sign-in.
        #[arg(long)]
        confirm_placeholders: bool,
        #[command(flatten)]
        dir: crate::DataDir,
    },
}

fn open_ready(d: &std::path::Path) -> anyhow::Result<PathBuf> {
    let path = ops::db_path(d);
    if !path.exists() {
        anyhow::bail!("there is no workspace in {}", d.display());
    }
    let conn = db::connect(&path)?;
    match migrate::plan(&conn)? {
        migrate::Plan::UpToDate => {}
        migrate::Plan::Newer { file, .. } => return Err(migrate::newer(file).into()),
        _ => anyhow::bail!("open Crewline once first so it upgrades this workspace"),
    }
    Ok(path)
}

fn parse_kv(raw: &str, flag: &str) -> anyhow::Result<(String, String)> {
    let (k, v) = raw.split_once('=').ok_or_else(|| anyhow::anyhow!("--{flag} expects KEY=VALUE, got {raw:?}"))?;
    Ok((k.trim().to_string(), v.trim().to_string()))
}

pub fn run(cmd: Cmd) -> anyhow::Result<ExitCode> {
    match cmd {
        Cmd::ExportProjects { projects, out, dir } => {
            let d = dir.resolve()?;
            let path = open_ready(&d)?;
            let conn = db::connect(&path)?;
            let mode: Option<String> = ops::file_info(&conn)?.mode;
            let exported_by = if mode.as_deref() == Some("desktop") {
                query::owner(&conn)?.map(|o| o.id)
            } else {
                None
            };
            let report = export_projects(&conn, &ExportRequest { projects, exported_by }, &out)?;
            println!(
                "Exported {} project(s) ({} events, {} KB) to {}.",
                report.manifest.projects.len(),
                report.manifest.events,
                report.bytes.div_ceil(1024),
                report.path.display()
            );
            for p in &report.manifest.projects {
                println!("  {}  {} ({} tasks)", p.key, p.name, p.tasks);
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::ImportProjects { file, yes, keys, emails, confirm_placeholders, dir } => {
            let d = dir.resolve()?;
            let path = open_ready(&d)?;
            let bundle = bundle::open(&file, &d)?;
            let mut key_map = BTreeMap::new();
            for raw in &keys {
                let (k, v) = parse_kv(raw, "key")?;
                let pid = bundle
                    .projects
                    .iter()
                    .find(|p| p.id == k || p.text("key").is_some_and(|pk| pk.eq_ignore_ascii_case(&k)))
                    .map(|p| p.id.clone())
                    .unwrap_or(k);
                key_map.insert(pid, v);
            }
            let mut email_map = BTreeMap::new();
            for raw in &emails {
                let (k, v) = parse_kv(raw, "email")?;
                let uid = bundle
                    .people
                    .iter()
                    .find(|p| p.id == k || p.text("name").is_some_and(|n| n.eq_ignore_ascii_case(&k)))
                    .map(|p| p.id.clone())
                    .unwrap_or(k);
                email_map.insert(uid, v);
            }
            let mut choices = ImportChoices {
                keys: key_map,
                emails: email_map,
                confirm_placeholders: confirm_placeholders || yes,
            };
            let svc = Service::new(Arc::new(Store::open(&path)?));
            let preview = svc.store().read(|c| service::preview(c, &bundle, &choices))?;
            println!("Bundle from \"{}\" ({}, exported {}):", preview.source_workspace, preview.source_mode, preview.exported_at);
            for p in &preview.projects {
                if p.renamed {
                    println!("  project {} -> {}  {}", p.original_key, p.key, p.name);
                } else if p.repeat {
                    println!("  project {}  {} (repeat import)", p.key, p.name);
                } else {
                    println!("  project {}  {}", p.key, p.name);
                }
            }
            println!(
                "  {} events ({} dropped), {} labels merged, {} holidays merged ({} new)",
                preview.events,
                preview.events_dropped,
                preview.labels_merged,
                preview.holidays_merged,
                preview.holidays_new
            );
            if !preview.people_without_email.is_empty() {
                let names: Vec<&str> = preview.people_without_email.iter().map(|p| p.name.as_str()).collect();
                println!("  people without email (kept as placeholders unless --email is given): {}", names.join(", "));
            }
            if !preview.email_matches.is_empty() {
                for m in &preview.email_matches {
                    println!(
                        "  email match waiting for confirmation: \"{}\" ({}) -> {}",
                        m.name, m.email, m.member_name
                    );
                }
            }
            if !yes {
                print!("Import these projects? Type yes to continue: ");
                std::io::stdout().flush()?;
                let mut answer = String::new();
                std::io::stdin().lock().read_line(&mut answer)?;
                if answer.trim() != "yes" {
                    println!("Nothing was changed.");
                    return Ok(ExitCode::from(1));
                }
                choices.confirm_placeholders = true;
            }
            let (mode, owner_id) =
                svc.store().read(|c| Ok((ops::file_info(c)?.mode, query::owner(c)?.map(|o| o.id))))?;
            let actor = if mode.as_deref() == Some("server") {
                Actor { user_id: Some(SERVER_ADMIN.into()), via: Via::Cli, agent: None }
            } else {
                Actor { user_id: owner_id, via: Via::Cli, agent: None }
            };
            let report = svc.command(&actor, None, |w| service::import(w, &bundle, &choices))?;
            if report.nothing_new {
                println!("Nothing new to import: everything in this bundle is already here.");
                return Ok(ExitCode::SUCCESS);
            }
            println!(
                "Imported {} project(s), {} events (batch {}).",
                report.projects.len(),
                report.events_imported,
                report.import_batch_id.as_deref().unwrap_or("-")
            );
            let pending: Vec<&str> =
                report.people.iter().filter(|p| p.status == "pending").map(|p| p.name.as_str()).collect();
            if !pending.is_empty() {
                println!("Waiting for member confirmation: {}.", pending.join(", "));
            }
            if !report.conflicts.is_empty() {
                println!("Kept {} local change(s) on repeat import.", report.conflicts.len());
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}
