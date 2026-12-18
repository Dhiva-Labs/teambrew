//! The built-in scheduler and its first job, the nightly `crewline backup`
//! (plan, 9.6 and M1), and the admin page's 48-hour banner. No cron jobs or
//! scripts: the server runs it itself.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;

use super::store;
use crate::api::App;
use crate::ops::{backup, stamp_to_iso};

/// The banner shows when the newest backup is older than this.
pub const BANNER_HOURS: i64 = 48;

/// When the newest backup in `backups/` was written, from its name.
pub fn last_backup_time(dir: &Path) -> Option<DateTime<Utc>> {
    let p = backup::last_backup(dir)?;
    let name = p.file_name()?.to_string_lossy().to_string();
    let stamp = name.strip_prefix("crewline-backup-")?.strip_suffix(".tar")?;
    super::auth::parse_iso(&stamp_to_iso(stamp))
}

/// Is the nightly backup due? When the newest backup is older than the
/// latest backup hour (today's once it has come, else yesterday's): once a
/// day at that hour, at once when a night was missed (the server was down
/// at that hour), and never moved by a backup taken in the day (the first
/// one at setup, or "Back up now").
pub fn due(now: DateTime<Utc>, last: Option<DateTime<Utc>>, hour: u32) -> bool {
    let Some(last) = last else { return true };
    let Some(today) = now.date_naive().and_hms_opt(hour.min(23), 0, 0).map(|t| t.and_utc()) else {
        return false;
    };
    let latest = if now >= today { today } else { today - chrono::Duration::days(1) };
    last < latest
}

/// The red banner: no backup in 48 hours.
pub fn banner(now: DateTime<Utc>, last: Option<DateTime<Utc>>) -> bool {
    last.is_none_or(|l| now - l > chrono::Duration::hours(BANNER_HOURS))
}

#[derive(Clone, Debug, Serialize)]
pub struct Status {
    pub last_at: Option<String>,
    pub banner: bool,
    pub last_error: Option<String>,
    pub last_error_at: Option<String>,
    pub hour_utc: u32,
    pub folder: String,
}

pub fn status(app: &App, now: DateTime<Utc>) -> Status {
    let last = last_backup_time(&app.dir);
    let err = app.service().and_then(|s| s.store().read(|c| store::setting(c, "backup_error")).ok().flatten());
    Status {
        last_at: last.map(super::auth::iso),
        banner: banner(now, last),
        last_error: err.as_ref().and_then(|e| e["error"].as_str().map(str::to_string)),
        last_error_at: err.as_ref().and_then(|e| e["at"].as_str().map(str::to_string)),
        hour_utc: super::runtime(app).map(|r| r.cfg.backup_hour).unwrap_or(3),
        folder: app.dir.join("backups").display().to_string(),
    }
}

/// Runs one backup now and records a failure for the admin page.
pub fn run_once(app: &App) -> crate::Result<backup::BackupReport> {
    let res = backup::backup(&app.dir, None);
    if let Some(svc) = app.service() {
        let _ = svc.store().write(|tx| {
            match &res {
                Ok(_) => store::delete_setting(tx, "backup_error")?,
                Err(e) => store::set_setting(
                    tx,
                    "backup_error",
                    &json!({ "at": crate::clock::now(), "error": e.to_string() }),
                )?,
            }
            Ok(())
        });
    }
    match &res {
        Ok(r) => eprintln!("crewline: backup written: {}", r.path.display()),
        Err(e) => eprintln!("crewline: the backup failed: {e}"),
    }
    res
}

/// The scheduler: checks every ten minutes, so a missed night is caught up
/// soon after the server comes back.
pub async fn scheduler(app: Arc<App>) {
    let hour = super::runtime(&app).map(|r| r.cfg.backup_hour).unwrap_or(3);
    loop {
        let last = last_backup_time(&app.dir);
        if due(Utc::now(), last, hour) && store_ready(&app) {
            let a = app.clone();
            let _ = tokio::task::spawn_blocking(move || run_once(&a)).await;
        }
        // Housekeeping rides along: expired sessions and old receipts.
        if let Some(svc) = app.service() {
            let _ = tokio::task::spawn_blocking(move || {
                let cutoff = crate::clock::now();
                let idle = super::auth::iso(Utc::now() - chrono::Duration::days(super::auth::IDLE_DAYS));
                let _ = svc.store().write(|tx| {
                    tx.execute(
                        "DELETE FROM session WHERE expires_at <= ?1 OR (stage = 'full' AND last_seen_at <= ?2)",
                        [&cutoff, &idle],
                    )?;
                    Ok(())
                });
                let _ = svc.prune_receipts();
            })
            .await;
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}

/// No backups before there is anything to keep.
fn store_ready(app: &App) -> bool {
    app.service().is_some_and(|s| s.store().read(store::owner_ready).unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn nightly_and_caught_up() {
        let at = |d, h| Utc.with_ymd_and_hms(2026, 12, d, h, 5, 0).unwrap();
        assert!(due(at(18, 12), None, 3));
        assert!(!due(at(18, 12), Some(at(18, 3)), 3));
        assert!(due(at(19, 3), Some(at(18, 3)), 3));
        assert!(!due(at(19, 2), Some(at(18, 3)), 3));
        // The server was down at 03:00: caught up as soon as it is back.
        assert!(due(at(19, 6), Some(at(18, 3)), 3));
        // A backup in the day (the first at setup, or "Back up now") doesn't
        // move the nightly one off its hour.
        assert!(!due(at(19, 2), Some(at(18, 14)), 3));
        assert!(due(at(19, 3), Some(at(18, 14)), 3));
        assert!(!due(at(19, 16), Some(at(19, 3)), 3));
        assert!(!due(at(19, 23), Some(at(19, 3)), 3));
        assert!(due(at(20, 3), Some(at(19, 3)), 3));
        // Hour 0: just after midnight.
        assert!(due(at(19, 0), Some(at(18, 12)), 0));
        assert!(!due(at(18, 23), Some(at(18, 12)), 0));
    }

    #[test]
    fn the_banner_shows_after_48_hours() {
        let now = Utc.with_ymd_and_hms(2026, 12, 18, 12, 0, 0).unwrap();
        assert!(banner(now, None));
        assert!(!banner(now, Some(now - chrono::Duration::hours(47))));
        assert!(banner(now, Some(now - chrono::Duration::hours(49))));
    }
}
