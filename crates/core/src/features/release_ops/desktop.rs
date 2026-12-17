//! The desktop scheduler (plan, M5; section 14's "Scheduler" row): while the
//! app is open, with catch-up on launch.
//!
//! - A daily backup at launch (plan, 9.6: "Just this computer: daily at
//!   launch"), keeping 14. At most one a day: `crewline backup` keeps the
//!   newest 14 files, so one per launch would push out two weeks of history
//!   on a day the app is opened often. An app left open past midnight writes
//!   the next day's on its next tick.
//! - Reminders, the digest (when email is set up, on a desktop host) and the
//!   update check, as on a server.
//!
//! Wiring (hook for the integration wave, in `api/desktop.rs::run` after the
//! `App` is made): `features::release_ops::desktop::spawn(app.clone(),
//! hooks)`, with the team slice's notifier in `hooks`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;

use super::jobs::{Cx, Hooks, Job, JobReport, Ran, Scheduler};
use super::when;
use crate::api::App;
use crate::db::Store;
use crate::error::Result;
use crate::ops::{backup, stamp_to_iso};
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

/// The daily backup of a workspace kept on this computer.
pub struct DesktopBackupJob;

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
        let r = backup::backup(cx.dir, None)?;
        Ok(JobReport::note(1, r.path.display().to_string()))
    }
}

/// The desktop's jobs: the daily backup first, then the reminders, the
/// digest and the update check.
pub fn scheduler(mut hooks: Hooks) -> Scheduler {
    hooks.unassigned_to_owner = true;
    Scheduler::new(hooks)
        .with(DesktopBackupJob)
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
