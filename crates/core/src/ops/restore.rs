//! `crewline restore`: every file from outside is hostile (plan, section 10
//! and 9.6). The checks run in order, the current file is snapshotted, and
//! the swap follows the file-swap rules of section 4.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{DataLock, FileInfo, Snapshot, backup, db_path, file_info, list_snapshots, prune, vacuum_into};
use crate::clock;
use crate::db::{self, migrate};
use crate::error::{Error, Result};

const KEEP_RESTORE_SNAPSHOTS: usize = 3;

pub enum Source {
    /// A `crewline backup` archive, or a snapshot `.db` file.
    File(PathBuf),
    /// The newest pre-upgrade snapshot this build can open.
    PreUpgrade,
}

/// A checked candidate, ready to replace the workspace.
#[derive(Debug, Serialize)]
pub struct Prepared {
    #[serde(skip)]
    scratch: PathBuf,
    #[serde(skip)]
    candidate: PathBuf,
    pub source: PathBuf,
    /// When the backup or snapshot was taken.
    pub taken_at: String,
    pub info: FileInfo,
    pub current: Option<FileInfo>,
    /// Events in the current file after the candidate's head, when both are
    /// the same workspace.
    pub events_lost: Option<i64>,
}

impl Prepared {
    /// The confirmation text (plan, 9.6).
    pub fn summary(&self) -> String {
        let mut s = format!("This backup is from {}. Changes after it are lost.", self.taken_at);
        match (&self.current, self.events_lost) {
            (Some(_), Some(n)) => s.push_str(&format!(" {n} event{} will be dropped.", if n == 1 { "" } else { "s" })),
            (Some(cur), None) => s.push_str(&format!(
                " It replaces a different workspace ({} events), which is kept as a snapshot.",
                cur.events
            )),
            (None, _) => {}
        }
        s
    }

    /// The checked copy that will replace the workspace (in a scratch
    /// folder until commit).
    pub fn candidate(&self) -> &Path {
        &self.candidate
    }

    pub fn discard(self) {
        let _ = fs::remove_dir_all(&self.scratch);
    }
}

/// The checks every outside file gets, in order: integrity with
/// trusted_schema off, the whole schema against its version, the version
/// guard, the log's triggers, then the mode.
pub fn check_hostile(path: &Path, want_mode: &str) -> Result<FileInfo> {
    let conn = db::connect_untrusted(path).map_err(|e| Error::Refused(format!("not a SQLite database: {e}")))?;
    if !db::integrity_ok(&conn, false).unwrap_or(false) {
        return Err(Error::Refused("the file failed its integrity check".into()));
    }
    let version = migrate::user_version(&conn)?;
    if version == 0 {
        return Err(Error::Refused("this is not a Crewline workspace".into()));
    }
    if version > migrate::LATEST {
        return Err(migrate::newer(version));
    }
    migrate::check_schema(&conn)?;
    migrate::check_log_triggers(&conn)?;
    let info = file_info(&conn)?;
    match info.mode.as_deref() {
        Some(m) if m == want_mode => Ok(info),
        Some(m) => Err(Error::Refused(format!("this is a {m} workspace; it can be restored only as {want_mode}"))),
        None => Err(Error::Refused("the file has no instance record".into())),
    }
}

/// Finds, extracts and checks the candidate. Nothing in the workspace
/// changes.
pub fn prepare(dir: &Path, source: Source) -> Result<Prepared> {
    prepare_mode(dir, source, "desktop")
}

/// [`prepare`] for a workspace of the given mode (a team server restores
/// only server files).
pub fn prepare_mode(dir: &Path, source: Source, want_mode: &str) -> Result<Prepared> {
    let (path, snapshot): (PathBuf, Option<Snapshot>) = match source {
        Source::File(p) => (p, None),
        Source::PreUpgrade => {
            let s = list_snapshots(dir)
                .into_iter()
                .find(|s| s.kind == "pre-upgrade" && s.info.schema >= 1 && s.info.schema <= migrate::LATEST)
                .ok_or_else(|| Error::NotFound("pre-upgrade snapshot this build can open"))?;
            (s.path.clone(), Some(s))
        }
    };
    let scratch = dir.join(format!(".restore-{}", clock::stamp()));
    fs::create_dir_all(&scratch)?;
    let candidate = scratch.join("candidate.db");
    let result = (|| -> Result<Prepared> {
        let mut head = [0u8; 16];
        {
            use std::io::Read;
            let mut f = fs::File::open(&path)?;
            let _ = f.read(&mut head)?;
        }
        let taken_at = if &head[..15] == b"SQLite format 3" {
            fs::copy(&path, &candidate)?;
            crate::config::tighten_file(&candidate)?;
            snapshot.as_ref().map(|s| s.taken_at.clone()).unwrap_or_else(|| {
                fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .map(|t| {
                        chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                    })
                    .unwrap_or_default()
            })
        } else {
            backup::extract(&path, &candidate)?.created_at
        };
        let info = check_hostile(&candidate, want_mode)?;
        let current_path = db_path(dir);
        let (current, events_lost) = if current_path.exists() {
            let c = db::connect(&current_path)?;
            let cur = file_info(&c)?;
            let lost = if cur.instance_id.is_some() && cur.instance_id == info.instance_id {
                Some(c.query_row("SELECT count(*) FROM activity_event WHERE seq > ?1", [info.head_seq], |r| r.get(0))?)
            } else {
                None
            };
            (Some(cur), lost)
        } else {
            (None, None)
        };
        Ok(Prepared {
            scratch: scratch.clone(),
            candidate: candidate.clone(),
            source: path.clone(),
            taken_at,
            info,
            current,
            events_lost,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&scratch);
    }
    result
}

#[derive(Debug, Serialize)]
pub struct RestoreReport {
    pub restored_from: PathBuf,
    pub previous_kept_as: Option<PathBuf>,
    pub schema: i64,
}

/// Replaces the workspace with the prepared candidate. The caller holds the
/// lock, so no other connection is open. The current file is kept as a
/// pre-restore snapshot first.
pub fn commit(lock: &DataLock, prepared: Prepared) -> Result<RestoreReport> {
    let dir = lock.dir();
    let current = db_path(dir);
    let mut kept = None;
    if current.exists() {
        let conn = db::connect(&current)?;
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        let snapdir = dir.join("snapshots");
        fs::create_dir_all(&snapdir)?;
        let dest = snapdir.join(format!("pre-restore-{}.db", clock::stamp()));
        vacuum_into(&conn, &dest)?;
        drop(conn);
        prune(&snapdir, "pre-restore-", KEEP_RESTORE_SNAPSHOTS)?;
        kept = Some(dest);
    }
    // The new file has no -wal or -shm beside it; the old ones go, then the
    // rename (plan, section 4, "File swaps").
    let staged = dir.join(format!("{}.restoring", db::DB_FILE));
    fs::rename(&prepared.candidate, &staged)?;
    for suffix in ["-wal", "-shm"] {
        let p = dir.join(format!("{}{suffix}", db::DB_FILE));
        if p.exists() {
            fs::remove_file(p)?;
        }
    }
    fs::rename(&staged, &current)?;
    super::fsync_dir(dir);
    let report =
        RestoreReport { restored_from: prepared.source.clone(), previous_kept_as: kept, schema: prepared.info.schema };
    prepared.discard();
    Ok(report)
}
