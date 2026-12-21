//! The parts of `crewline doctor` that plan 9.5 and 9.6 still asked for:
//! the backup's age (the admin page's 48-hour rule), whether the backups
//! folder is usable, how to roll back an upgrade (`restore --pre-upgrade`),
//! room for the next upgrade, the update check, and the scheduler's last
//! runs. `ops::doctor::run` appends these.
//!
//! Not here, because they belong to other slices: each config value and
//! where it came from, real client addresses behind a proxy, the
//! certificate type (server slice); the LAN listener, CA fingerprint and
//! firewall (L1).

use std::path::Path;

use chrono::{DateTime, Utc};

use super::{data, desktop, update};
use crate::db::migrate;
use crate::ops::doctor::{Check, Level};
use crate::ops::{db_path, file_info, free_bytes, list_snapshots};

/// No backup for longer than this is a warning (plan, 9.6: the red banner
/// after 48 hours).
pub const BACKUP_WARN_HOURS: i64 = 48;

fn check(name: &'static str, level: Level, detail: impl Into<String>) -> Check {
    Check { name, level, detail: detail.into() }
}

fn ago(then: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let h = (now - then).num_hours();
    match h {
        h if h < 1 => "less than an hour ago".into(),
        1 => "1 hour ago".into(),
        h if h < 48 => format!("{h} hours ago"),
        h => format!("{} days ago", h / 24),
    }
}

pub fn checks(dir: &Path) -> Vec<Check> {
    checks_at(dir, Utc::now())
}

pub fn checks_at(dir: &Path, now: DateTime<Utc>) -> Vec<Check> {
    let mut out = Vec::new();

    // Backups: the folder, then the age of the newest.
    let folder = dir.join("backups");
    match std::fs::metadata(&folder) {
        Err(_) => out.push(check("backups folder", Level::Warn, format!("{} does not exist yet", folder.display()))),
        Ok(m) => {
            let probe = folder.join(".doctor-write-test");
            let writable = std::fs::write(&probe, b"").is_ok();
            let _ = std::fs::remove_file(&probe);
            let mode = crate::platform::mode_of(&m);
            let uid = crate::platform::uid_of(&m);
            // Whoever owns the data folder should own its backups (run as
            // root, doctor's data folder check already says it isn't yours).
            let owner =
                std::fs::metadata(dir).ok().and_then(|d| crate::platform::uid_of(&d)).or_else(crate::platform::euid);
            out.push(if !writable {
                check("backups folder", Level::Fail, format!("{} is not writable", folder.display()))
            } else if let (Some(mode), Some(uid), Some(owner)) = (mode, uid, owner)
                && (uid != owner || mode & 0o077 != 0)
            {
                check(
                    "backups folder",
                    Level::Fail,
                    format!(
                        "{} is {mode:o}, uid {uid}; backups hold the whole plan, so it should be 700 and belong to the \
                         data folder's owner (uid {owner})",
                        folder.display(),
                    ),
                )
            } else if mode.is_none() {
                check("backups folder", Level::Ok, "writable (permissions not checked on this system)")
            } else {
                check("backups folder", Level::Ok, "writable, 700")
            });
        }
    }
    if let Some(last) = desktop::last_backup_time(dir) {
        let hours = (now - last).num_hours();
        out.push(if hours > BACKUP_WARN_HOURS {
            check(
                "backup age",
                Level::Warn,
                format!("the newest backup is from {}; run `crewline backup`, or open the app", ago(last, now)),
            )
        } else {
            check("backup age", Level::Ok, format!("the newest backup is from {}", ago(last, now)))
        });
    }

    let path = db_path(dir);
    if !path.exists() {
        return out;
    }
    let Ok(conn) = data::open_quietly(&path) else { return out };
    let Ok(info) = file_info(&conn) else { return out };

    // Rolling back an upgrade (plan, 9.5: "`crewline restore --pre-upgrade`
    // rolls one back").
    let snaps: Vec<_> = list_snapshots(dir).into_iter().filter(|s| s.kind == "pre-upgrade").collect();
    let usable = snaps.iter().find(|s| s.info.schema >= 1 && s.info.schema <= migrate::LATEST);
    out.push(match (usable, info.schema > migrate::LATEST) {
        (Some(s), newer) => check(
            "rollback",
            if newer { Level::Fail } else { Level::Ok },
            format!(
                "`crewline restore --pre-upgrade` restores {} (schema {}, taken {}); the app must be closed",
                s.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                s.info.schema,
                s.taken_at
            ),
        ),
        (None, true) => check(
            "rollback",
            Level::Fail,
            "no snapshot this build can open; install the newer Crewline, or restore a backup with `crewline restore <file>`",
        ),
        (None, false) => check("rollback", Level::Ok, "no pre-upgrade snapshot yet; every upgrade writes one first (3 kept)"),
    });

    // Room for the next upgrade's snapshot.
    if info.schema >= 1 && info.schema < migrate::LATEST {
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let need = size * 2 + 64 * 1024 * 1024;
        out.push(match free_bytes(dir) {
            Some(free) if free < need => check(
                "upgrade space",
                Level::Fail,
                format!(
                    "the next start upgrades schema {} to {} and needs {} MB for its snapshot; {} MB are free",
                    info.schema,
                    migrate::LATEST,
                    need / 1_048_576,
                    free / 1_048_576
                ),
            ),
            _ => check(
                "upgrade space",
                Level::Ok,
                format!(
                    "enough room to upgrade schema {} to {}; rehearse it with `crewline migrate --check`",
                    info.schema,
                    migrate::LATEST
                ),
            ),
        });
    }

    if !data::has_tables(&conn) {
        return out;
    }

    // The update check.
    let policy = update::Policy::from_build();
    if let Ok(st) = update::status(&conn, &policy) {
        out.push(match (&st.reason, st.enabled, &st.update) {
            (Some(why), _, _) => check("update check", Level::Ok, why.clone()),
            (None, false, _) => check("update check", Level::Ok, "off; turn it on with `crewline update-check --on`"),
            (None, true, Some(u)) => check(
                "update check",
                Level::Warn,
                format!(
                    "Crewline {} is out (this is {}){}{}",
                    u.version,
                    st.running,
                    if u.security { "; it fixes a security problem" } else { "" },
                    u.notes_url.as_ref().map(|n| format!(": {n}")).unwrap_or_default()
                ),
            ),
            (None, true, None) => match (&st.last_error, &st.last_checked_at) {
                (Some(e), _) => check("update check", Level::Warn, format!("on; the last check failed: {e}")),
                (None, Some(at)) => check("update check", Level::Ok, format!("on; up to date when checked at {at}")),
                (None, None) => check("update check", Level::Ok, "on; not checked yet"),
            },
        });
    }

    // A daily backup that failed, until one succeeds.
    if let Ok(Some(v)) = data::setting(&conn, desktop::FAILED_KEY) {
        out.push(check(
            "daily backup",
            Level::Warn,
            format!(
                "the backup at {} failed: {}; it is tried again {} hours later, or run `crewline backup`",
                v["at"].as_str().unwrap_or("?"),
                v["error"].as_str().unwrap_or("?"),
                desktop::BACKUP_RETRY.num_hours()
            ),
        ));
    }

    // The scheduler's jobs.
    let mut runs = Vec::new();
    for job in ["desktop_backup", "reminders", "digest", "update_check"] {
        if let Ok(Some(v)) = data::setting(&conn, &format!("job.{job}")) {
            let at = v["last_run_at"].as_str().unwrap_or("never");
            match v["last_error"].as_str() {
                Some(e) => {
                    out.push(check("scheduler", Level::Warn, format!("the {job} job failed at {at}: {e}")));
                }
                None => runs.push(format!("{job} {at}")),
            }
        }
    }
    if !runs.is_empty() {
        out.push(check("scheduler", Level::Ok, format!("last runs: {}", runs.join(", "))));
    }
    out
}
