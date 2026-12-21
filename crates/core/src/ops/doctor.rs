//! `teambrew doctor`: checks an install, running or not, and says what to
//! do about each problem.

use std::path::Path;

use serde::Serialize;

use super::{DataLock, backup, db_path, file_info, read_run_info};
use crate::config::Storage;
use crate::db::{self, migrate};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub level: Level,
    pub detail: String,
}

fn check(name: &'static str, level: Level, detail: impl Into<String>) -> Check {
    Check { name, level, detail: detail.into() }
}

pub fn run(dir: &Path) -> Vec<Check> {
    let mut out = Vec::new();
    match std::fs::metadata(dir) {
        Err(e) => {
            out.push(check("data folder", Level::Fail, format!("{}: {e}", dir.display())));
            return out;
        }
        Ok(m) => {
            if let Some(owner) = crate::platform::foreign_owner(&m) {
                out.push(check("data folder", Level::Fail, format!("{} belongs to uid {owner}", dir.display())));
            } else {
                match crate::platform::mode_of(&m) {
                    Some(mode) if mode & 0o077 != 0 => out.push(check(
                        "data folder",
                        Level::Fail,
                        format!("{} is {mode:o}; it should be 700", dir.display()),
                    )),
                    Some(_) => out.push(check("data folder", Level::Ok, format!("{} (700, yours)", dir.display()))),
                    None => out.push(check(
                        "data folder",
                        Level::Ok,
                        format!("{} (permissions not checked on this system)", dir.display()),
                    )),
                }
            }
        }
    }

    let storage = Storage::inspect(dir);
    let fs_name = storage.fs_type.clone().unwrap_or_else(|| "unknown".into());
    out.push(if storage.network {
        check("filesystem", Level::Fail, format!("{fs_name}: a network drive; WAL mode does not work there"))
    } else {
        check("filesystem", Level::Ok, fs_name)
    });
    if let Some(w) = storage.sync_warning() {
        out.push(check("sync folder", Level::Warn, w));
    }
    if let Some(free) = super::free_bytes(dir) {
        let mb = free / 1_048_576;
        out.push(check("free space", if mb < 200 { Level::Warn } else { Level::Ok }, format!("{mb} MB free")));
    }

    let path = db_path(dir);
    if !path.exists() {
        out.push(check("workspace file", Level::Warn, "no workspace yet; start the app to create one"));
        return out;
    }
    match std::fs::metadata(&path) {
        Ok(m) => match crate::platform::mode_of(&m) {
            Some(mode) if mode & 0o077 != 0 => out.push(check(
                "file permissions",
                Level::Fail,
                format!("{} is {mode:o}; it should be 600", path.display()),
            )),
            Some(_) => out.push(check("file permissions", Level::Ok, "600")),
            None => out.push(check("file permissions", Level::Ok, "not checked on this system")),
        },
        Err(e) => out.push(check("file permissions", Level::Fail, e.to_string())),
    }
    match db::connect_untrusted(&path) {
        Err(e) => out.push(check("database", Level::Fail, e.to_string())),
        Ok(conn) => {
            match db::integrity_ok(&conn, false) {
                Ok(true) => out.push(check("integrity", Level::Ok, "integrity_check: ok")),
                Ok(false) => out.push(check("integrity", Level::Fail, "integrity_check failed; restore a backup")),
                Err(e) => out.push(check("integrity", Level::Fail, e.to_string())),
            }
            match file_info(&conn) {
                Ok(info) => {
                    let schema_level = if info.schema > migrate::LATEST {
                        Level::Fail
                    } else if info.schema < migrate::LATEST {
                        Level::Warn
                    } else {
                        Level::Ok
                    };
                    let detail = match schema_level {
                        Level::Fail => format!(
                            "schema {} is newer than this build ({}); run `teambrew restore --pre-upgrade` or install the newer build",
                            info.schema,
                            migrate::LATEST
                        ),
                        Level::Warn => format!(
                            "schema {}; the app upgrades it to {} on its next start",
                            info.schema,
                            migrate::LATEST
                        ),
                        Level::Ok => format!("schema {}", info.schema),
                    };
                    out.push(check("schema version", schema_level, detail));
                    if info.schema <= migrate::LATEST {
                        match migrate::check_schema(&conn) {
                            Ok(()) => out.push(check("schema", Level::Ok, "matches the expected schema")),
                            Err(e) => out.push(check("schema", Level::Fail, e.to_string())),
                        }
                    }
                    match migrate::check_log_triggers(&conn) {
                        Ok(()) => out.push(check(
                            "activity log",
                            Level::Ok,
                            format!("append-only; {} events, head seq {}", info.events, info.head_seq),
                        )),
                        Err(e) => out.push(check("activity log", Level::Fail, e.to_string())),
                    }
                    out.push(match info.mode.as_deref() {
                        Some("desktop") => check("mode", Level::Ok, "desktop"),
                        Some("server") => check("mode", Level::Ok, "server (a team server)"),
                        Some(m) => check("mode", Level::Fail, format!("{m}; the desktop app opens only desktop files")),
                        None => check("mode", Level::Fail, "no instance record"),
                    });
                }
                Err(e) => out.push(check("schema version", Level::Fail, e.to_string())),
            }
        }
    }

    match backup::last_backup(dir) {
        Some(p) => out.push(check("last backup", Level::Ok, p.display().to_string())),
        None => out.push(check("last backup", Level::Warn, "none yet; run `teambrew backup`")),
    }
    // Backup age, rollback, upgrade room, the update check and the scheduler
    // (plan, 9.5 and 9.6).
    out.extend(crate::features::release_ops::doctor::checks(dir));

    if DataLock::held_elsewhere(dir) {
        match read_run_info(dir) {
            Some(info) => match crate::health::get_healthz(&format!("http://127.0.0.1:{}", info.port)) {
                Ok(()) => out.push(check("running", Level::Ok, format!("pid {} on 127.0.0.1:{}", info.pid, info.port))),
                Err(e) => out.push(check("running", Level::Fail, format!("pid {} does not answer: {e}", info.pid))),
            },
            None => out.push(check("running", Level::Warn, "the data folder is locked but no serve.json was found")),
        }
    } else {
        out.push(check("running", Level::Ok, "not running"));
    }
    // A team server's own checks (the server slice).
    out.extend(crate::features::server::checks::doctor(dir));
    out
}
