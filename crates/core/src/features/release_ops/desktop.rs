//! The desktop scheduler (plan, M5; section 14's "Scheduler" row): while the
//! app is open, with catch-up on launch.
//!
//! - A daily backup at launch (plan, 9.6: "Just this computer: daily at
//!   launch"), keeping 14. At most one a day: `crewline backup` keeps the
//!   newest 14 files, so one per launch would push out two weeks of history
//!   on a day the app is opened often. An app left open past midnight writes
//!   the next day's on its next tick. Unattended, it is careful with the
//!   disk: it starts only with room for its copy and its archive plus 64 MB
//!   (the upgrade snapshot's rule), a failed one is tried again
//!   [`BACKUP_RETRY`] later rather than every tick, and what an interrupted
//!   one left in `backups/` is removed.
//! - Reminders, the digest (when email is set up, on a desktop host) and the
//!   update check, as on a server.
//!
//! Wiring (hook for the integration wave, in `api/desktop.rs::run` after the
//! `App` is made): `features::release_ops::desktop::spawn(app.clone(),
//! hooks)`, with the team slice's notifier in `hooks`.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde_json::json;

use super::jobs::{Cx, Hooks, Job, JobReport, Ran, Scheduler};
use super::{data, when};
use crate::api::App;
use crate::db::{self, Store};
use crate::error::{Error, Result};
use crate::ops::{backup, db_path, stamp_to_iso};
use crate::service::query;

/// How often the desktop scheduler ticks while the app is open.
pub const TICK: Duration = Duration::from_secs(300);

/// When the newest backup in `backups/` was written, from its name.
pub fn last_backup_time(dir: &Path) -> Option<DateTime<Utc>> {
    let p = backup::last_backup(dir)?;
    let name = p.file_name()?.to_string_lossy().to_string();
    let stamp = name.strip_prefix("crewline-backup-")?.strip_suffix(".tar")?;
    when::parse_iso(&stamp_to_iso(stamp))
}

/// Is a backup due? None yet, or none from today in `tz`.
pub fn backup_due(last: Option<DateTime<Utc>>, now: DateTime<Utc>, tz: Tz) -> bool {
    match last {
        None => true,
        Some(l) => l.with_timezone(&tz).date_naive() < now.with_timezone(&tz).date_naive(),
    }
}

/// After a failed backup, the next try waits this long.
pub const BACKUP_RETRY: chrono::Duration = chrono::Duration::hours(3);
/// What an interrupted backup left behind is removed once it is this old: a
/// `crewline backup` running right now is still writing to its files.
pub const LEFTOVER_AGE: Duration = Duration::from_secs(6 * 3600);
/// The last failed backup, `{"at": ..., "error": ...}`, until one succeeds.
/// `doctor` shows it.
pub const FAILED_KEY: &str = "desktop_backup.failed";

/// Room for a backup: the database copy and the archive, at about the file's
/// size each, plus 64 MB to spare, as the upgrade snapshot asks.
pub fn backup_space_needed(file_bytes: u64) -> u64 {
    file_bytes * 2 + 64 * 1024 * 1024
}

/// The workspace file and its `-wal`, in bytes.
fn workspace_bytes(dir: &Path) -> u64 {
    std::fs::metadata(db_path(dir)).map(|m| m.len()).unwrap_or(0)
        + std::fs::metadata(dir.join(format!("{}-wal", db::DB_FILE))).map(|m| m.len()).unwrap_or(0)
}

/// Removes the files an interrupted backup left in `folder` (the hidden
/// database copy and the unfinished archive) that are older than
/// `older_than`. Returns how many.
pub fn sweep_leftovers(folder: &Path, older_than: SystemTime) -> usize {
    let Ok(entries) = std::fs::read_dir(folder) else { return 0 };
    let mut n = 0;
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let ours = (name.starts_with(".crewline-backup-") && name.ends_with(".db.tmp"))
            || (name.starts_with("crewline-backup-") && name.ends_with(".tar.tmp"));
        let Ok(m) = e.metadata() else { continue };
        if ours && m.is_file() && m.modified().is_ok_and(|t| t < older_than) && std::fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

/// The daily backup of a workspace kept on this computer.
pub struct DesktopBackupJob {
    /// Free bytes beside the workspace ([`crate::ops::free_bytes`]; tests
    /// pass their own).
    pub free_bytes: fn(&Path) -> Option<u64>,
}

impl Default for DesktopBackupJob {
    fn default() -> DesktopBackupJob {
        DesktopBackupJob { free_bytes: crate::ops::free_bytes }
    }
}

impl DesktopBackupJob {
    fn attempt(&self, dir: &Path) -> Result<backup::BackupReport> {
        let need = backup_space_needed(workspace_bytes(dir));
        if let Some(free) = (self.free_bytes)(dir)
            && free < need
        {
            return Err(Error::Refused(format!(
                "Not enough free space for today's backup: {} MB free, {} MB needed. Free some space; it is \
                 tried again later.",
                free / 1_048_576,
                need.div_ceil(1_048_576)
            )));
        }
        backup::backup(dir, None)
    }
}

impl Job for DesktopBackupJob {
    fn name(&self) -> &'static str {
        "desktop_backup"
    }

    fn run(&self, cx: &Cx<'_>) -> Result<JobReport> {
        let ws = cx.store.read(query::workspace)?;
        let Some(ws) = ws else {
            return Ok(JobReport::note(0, "no workspace yet"));
        };
        let tz = when::person_zone(None, Some(&ws.timezone));
        if !backup_due(last_backup_time(cx.dir), cx.now, tz) {
            return Ok(JobReport::note(0, "today's backup is written"));
        }
        let failed = cx.store.read(|c| Ok(if data::has_tables(c) { data::setting(c, FAILED_KEY)? } else { None }))?;
        if let Some(at) = failed.as_ref().and_then(|v| v["at"].as_str()).and_then(when::parse_iso)
            && at <= cx.now
            && cx.now - at < BACKUP_RETRY
        {
            return Ok(JobReport::note(
                0,
                format!(
                    "the backup at {} failed; the next try is after {}",
                    when::iso(at),
                    when::iso(at + BACKUP_RETRY)
                ),
            ));
        }
        if let Some(t) = SystemTime::now().checked_sub(LEFTOVER_AGE) {
            let n = sweep_leftovers(&cx.dir.join("backups"), t);
            if n > 0 {
                eprintln!("crewline: removed {n} files an interrupted backup left in backups/");
            }
        }
        let at = when::iso(cx.now);
        match self.attempt(cx.dir) {
            Ok(r) => {
                cx.store
                    .write(|tx| if data::has_tables(tx) { data::delete_setting(tx, FAILED_KEY) } else { Ok(()) })?;
                Ok(JobReport::note(1, r.path.display().to_string()))
            }
            Err(e) => {
                let v = json!({ "at": at, "error": e.to_string() });
                let _ = cx
                    .store
                    .write(|tx| if data::has_tables(tx) { data::set_setting(tx, FAILED_KEY, &v, &at) } else { Ok(()) });
                Err(e)
            }
        }
    }
}

/// The desktop's jobs: the daily backup first, then the reminders, the
/// digest and the update check.
pub fn scheduler(mut hooks: Hooks) -> Scheduler {
    hooks.unassigned_to_owner = true;
    Scheduler::new(hooks)
        .with(DesktopBackupJob::default())
        .with(super::reminders::ReminderJob)
        .with(super::reminders::DigestJob)
        .with(super::update::UpdateCheckJob::from_build())
}

/// What a launch did, for the log and the window.
#[derive(Debug, serde::Serialize)]
pub struct LaunchReport {
    pub ran: Vec<Ran>,
}

impl LaunchReport {
    pub fn backup_written(&self) -> bool {
        self.ran.iter().any(|r| r.job == "desktop_backup" && r.done > 0)
    }
    pub fn reminders_shown(&self) -> usize {
        self.ran.iter().filter(|r| r.job == "reminders").map(|r| r.done).sum()
    }
}

/// The catch-up at launch: everything the scheduler would have done while
/// the app was closed, once (today's backup, the latest reminder slot).
pub fn on_launch(sched: &Scheduler, store: &Store, dir: &Path, now: DateTime<Utc>) -> LaunchReport {
    LaunchReport { ran: sched.tick(store, dir, now) }
}

/// Runs the desktop scheduler for as long as the app runs: the launch
/// catch-up at once, then a tick every [`TICK`]. A workspace in recovery
/// (a newer file) is left alone.
pub fn spawn(app: Arc<App>, hooks: Hooks) -> tokio::task::JoinHandle<()> {
    let sched = Arc::new(scheduler(hooks));
    tokio::spawn(async move {
        let mut first = true;
        loop {
            if let Some(svc) = app.service() {
                let (s, dir) = (sched.clone(), app.dir.clone());
                let launch = first;
                let _ = tokio::task::spawn_blocking(move || {
                    let r = on_launch(&s, svc.store(), &dir, Utc::now());
                    if launch && (r.backup_written() || r.reminders_shown() > 0) {
                        eprintln!(
                            "crewline: at launch: backup {}, {} reminders",
                            if r.backup_written() { "written" } else { "not due" },
                            r.reminders_shown()
                        );
                    }
                })
                .await;
            }
            first = false;
            tokio::time::sleep(TICK).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn one_backup_a_local_day() {
        let lon = chrono_tz::Europe::London;
        let now = utc("2026-12-18T09:00:00Z");
        assert!(backup_due(None, now, lon));
        assert!(!backup_due(Some(utc("2026-12-18T00:30:00Z")), now, lon));
        assert!(backup_due(Some(utc("2026-12-17T23:59:00Z")), now, lon));
        // In Auckland 2026-12-17T23:59Z is already the 18th.
        let akl = chrono_tz::Pacific::Auckland;
        assert!(!backup_due(Some(utc("2026-12-17T23:59:00Z")), now, akl));
        // Two days closed.
        assert!(backup_due(Some(utc("2026-12-16T08:00:00Z")), now, lon));
        // A clock that went backwards never forces one.
        assert!(!backup_due(Some(utc("2026-12-19T08:00:00Z")), now, lon));
    }
}
