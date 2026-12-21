//! Operations on the workspace file: the program lock, opening with an
//! upgrade (snapshot first), backups, restores and the doctor.

pub mod backup;
pub mod doctor;
pub mod restore;
pub mod upgrade;

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use crate::db::{self, DB_FILE};
use crate::error::{Error, Result};

/// The main program's lock on a data folder. Only its holder migrates or
/// swaps the file (plan, 9.5).
pub struct DataLock {
    _file: File,
    dir: PathBuf,
}

impl DataLock {
    pub fn try_acquire(dir: &Path) -> Result<DataLock> {
        let path = dir.join("crewline.lock");
        let file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(&path)?;
        if !crate::platform::try_lock_exclusive(&file) {
            return Err(Error::Refused("Teambrew is already running with this data folder. Close it first.".into()));
        }
        Ok(DataLock { _file: file, dir: dir.to_path_buf() })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Is the lock held by another process right now?
    pub fn held_elsewhere(dir: &Path) -> bool {
        match DataLock::try_acquire(dir) {
            Ok(_) => false,
            Err(Error::Refused(_)) => true,
            Err(_) => false,
        }
    }
}

/// What a running `serve` writes so `doctor` and `healthcheck` can find it.
/// It holds no secret.
#[derive(Debug, Serialize, Deserialize)]
pub struct RunInfo {
    pub pid: u32,
    pub port: u16,
    pub started_at: String,
    pub version: String,
}

pub fn write_run_info(dir: &Path, info: &RunInfo) -> Result<()> {
    let tmp = dir.join("serve.json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(info)?)?;
    fs::rename(tmp, dir.join("serve.json"))?;
    Ok(())
}

pub fn read_run_info(dir: &Path) -> Option<RunInfo> {
    serde_json::from_slice(&fs::read(dir.join("serve.json")).ok()?).ok()
}

pub fn remove_run_info(dir: &Path) {
    let _ = fs::remove_file(dir.join("serve.json"));
}

/// Facts about a workspace file, read without trusting it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileInfo {
    pub schema: i64,
    pub mode: Option<String>,
    pub instance_id: Option<String>,
    pub head_seq: i64,
    pub events: i64,
}

pub fn file_info(conn: &rusqlite::Connection) -> Result<FileInfo> {
    let schema = db::migrate::user_version(conn)?;
    let inst: Option<(String, String)> = conn
        .query_row("SELECT mode, instance_id FROM instance LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .unwrap_or(None);
    let (head_seq, events): (i64, i64) = conn
        .query_row("SELECT coalesce(max(seq), 0), count(*) FROM activity_event", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap_or((0, 0));
    Ok(FileInfo { schema, mode: inst.as_ref().map(|i| i.0.clone()), instance_id: inst.map(|i| i.1), head_seq, events })
}

/// A snapshot kept in `snapshots/`: before an upgrade or before a restore.
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub path: PathBuf,
    pub kind: String,
    pub taken_at: String,
    pub info: FileInfo,
}

/// Snapshots in the folder, newest first. Unreadable files are skipped.
pub fn list_snapshots(dir: &Path) -> Vec<Snapshot> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir.join("snapshots")) else { return out };
    for e in entries.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        let Some(stem) = name.strip_suffix(".db") else { continue };
        let kind = if stem.starts_with("pre-upgrade-") {
            "pre-upgrade"
        } else if stem.starts_with("pre-restore-") {
            "pre-restore"
        } else {
            continue;
        };
        let taken_at = stem.rsplit('-').next().map(stamp_to_iso).unwrap_or_default();
        let Ok(conn) = db::connect_untrusted(&path) else { continue };
        let Ok(info) = file_info(&conn) else { continue };
        out.push(Snapshot { path, kind: kind.into(), taken_at, info });
    }
    out.sort_by(|a, b| b.taken_at.cmp(&a.taken_at));
    out
}

/// 20261217T143005123Z -> 2026-12-17T14:30:05.123Z
pub fn stamp_to_iso(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() < 16 {
        return s.to_string();
    }
    let ms = if s.len() >= 19 { &s[15..18] } else { "000" };
    format!("{}-{}-{}T{}:{}:{}.{}Z", &s[0..4], &s[4..6], &s[6..8], &s[9..11], &s[11..13], &s[13..15], ms)
}

/// Keeps the newest `keep` files whose names start with `prefix`. An
/// unfinished file (`.tmp`) is not one of them, and is left alone.
pub fn prune(folder: &Path, prefix: &str, keep: usize) -> Result<()> {
    prune_any(folder, &[prefix], keep)
}

/// [`prune`] for files that may start with any of `prefixes` (a name kept
/// from before the rename to Teambrew, and the new one). They are ordered
/// by what follows the prefix: their time stamp.
pub fn prune_any(folder: &Path, prefixes: &[&str], keep: usize) -> Result<()> {
    let mut names: Vec<(String, String)> = fs::read_dir(folder)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| !n.ends_with(".tmp"))
        .filter_map(|n| Some((prefixes.iter().find_map(|p| n.strip_prefix(p))?.to_string(), n)))
        .collect();
    names.sort();
    let n = names.len();
    for (_, old) in names.into_iter().take(n.saturating_sub(keep)) {
        fs::remove_file(folder.join(old))?;
    }
    Ok(())
}

/// Free bytes on the filesystem holding `dir`.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    crate::platform::free_bytes(dir)
}

/// Writes a consistent copy of the open database with VACUUM INTO, and
/// checks it.
pub fn vacuum_into(conn: &rusqlite::Connection, dest: &Path) -> Result<()> {
    if dest.exists() {
        fs::remove_file(dest)?;
    }
    // A failed VACUUM INTO (a full disk) leaves what it wrote so far.
    if let Err(e) = conn.execute("VACUUM INTO ?1", [dest.to_string_lossy()]) {
        let _ = fs::remove_file(dest);
        return Err(e.into());
    }
    crate::config::tighten_file(dest)?;
    let check = db::connect_untrusted(dest)?;
    if !db::integrity_ok(&check, false)? {
        let _ = fs::remove_file(dest);
        return Err(Error::Refused("the snapshot failed its integrity check".into()));
    }
    Ok(())
}

pub fn db_path(dir: &Path) -> PathBuf {
    dir.join(DB_FILE)
}

pub(crate) fn fsync_dir(dir: &Path) {
    if let Ok(f) = File::open(dir) {
        let _ = f.sync_all();
    }
}
