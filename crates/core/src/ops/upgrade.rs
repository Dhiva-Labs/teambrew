//! Opening the workspace in the main program: create, or upgrade with a
//! snapshot first, then check everything before serving (plan, 9.5).

use std::path::Path;

use rusqlite::OptionalExtension;

use super::{DataLock, Snapshot, db_path, free_bytes, list_snapshots, prune, vacuum_into};
use crate::clock;
use crate::db::{self, Store, migrate};
use crate::error::{Error, Result};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const KEEP_UPGRADE_SNAPSHOTS: usize = 3;

pub enum Opened {
    Ready {
        store: Store,
        upgraded: Option<(i64, i64)>,
    },
    /// The file is from a newer Teambrew. Nothing was changed; the offer is
    /// to restore one of these (newest first).
    Newer {
        file: i64,
        program: i64,
        offers: Vec<Snapshot>,
    },
}

/// Opens (creating if needed) the desktop workspace under `lock`.
pub fn open_desktop(lock: &DataLock) -> Result<Opened> {
    let dir = lock.dir();
    let path = db_path(dir);
    let mut conn = db::connect(&path)?;
    crate::config::tighten_file(&path)?;
    let mut upgraded = None;
    match migrate::plan(&conn)? {
        migrate::Plan::Newer { file, program } => {
            drop(conn);
            let offers =
                list_snapshots(dir).into_iter().filter(|s| s.info.schema <= program && s.info.schema >= 1).collect();
            return Ok(Opened::Newer { file, program, offers });
        }
        migrate::Plan::Empty => {
            migrate::apply(&mut conn, migrate::LATEST)?;
        }
        migrate::Plan::Upgrade { from, to } => {
            snapshot_before_upgrade(dir, &conn, from, to)?;
            migrate::apply(&mut conn, to)?;
            upgraded = Some((from, to));
        }
        migrate::Plan::UpToDate => {}
    }
    ensure_instance(&conn, "desktop")?;
    check_open_file(&conn, "desktop")?;
    drop(conn);
    let store = Store::open(&path)?;
    crate::features::server::service::fix_leads_at_open(&store)?;
    Ok(Opened::Ready { store, upgraded })
}

/// Writes `snapshots/pre-upgrade-s<from>-to-s<to>-<stamp>.db` and keeps the
/// last three.
pub fn snapshot_before_upgrade(dir: &Path, conn: &rusqlite::Connection, from: i64, to: i64) -> Result<()> {
    let size = std::fs::metadata(db_path(dir)).map(|m| m.len()).unwrap_or(0)
        + std::fs::metadata(dir.join(format!("{}-wal", db::DB_FILE))).map(|m| m.len()).unwrap_or(0);
    let need = size * 2 + 64 * 1024 * 1024;
    if let Some(free) = free_bytes(dir)
        && free < need
    {
        return Err(Error::Refused(format!(
            "Not enough free space to upgrade safely: {} MB free, {} MB needed for the snapshot.",
            free / 1_048_576,
            need / 1_048_576
        )));
    }
    let snapdir = dir.join("snapshots");
    std::fs::create_dir_all(&snapdir)?;
    let dest = snapdir.join(format!("pre-upgrade-s{from}-to-s{to}-{}.db", clock::stamp()));
    vacuum_into(conn, &dest)?;
    prune(&snapdir, "pre-upgrade-", KEEP_UPGRADE_SNAPSHOTS)?;
    Ok(())
}

/// A new file gets its instance row: the mode, written once, never guessed
/// (plan, D7).
fn ensure_instance(conn: &rusqlite::Connection, mode: &str) -> Result<()> {
    let has: Option<i64> = conn.query_row("SELECT id FROM instance LIMIT 1", [], |r| r.get(0)).optional()?;
    if has.is_none() {
        conn.execute(
            "INSERT INTO instance (id, mode, instance_id, created_at, created_by_version) VALUES (1, ?1, ?2, ?3, ?4)",
            rusqlite::params![mode, clock::new_id(), clock::now(), VERSION],
        )?;
    }
    Ok(())
}

/// The checks every start runs: integrity, the whole schema, the log's
/// triggers, and the mode this program may open.
pub fn check_open_file(conn: &rusqlite::Connection, want_mode: &str) -> Result<()> {
    if !db::integrity_ok(conn, true)? {
        return Err(Error::Refused(
            "The workspace file failed its integrity check. Restore a backup with `teambrew restore`.".into(),
        ));
    }
    migrate::check_schema(conn)?;
    migrate::check_log_triggers(conn)?;
    let mode: String = conn.query_row("SELECT mode FROM instance LIMIT 1", [], |r| r.get(0))?;
    if mode != want_mode {
        return Err(Error::Refused(format!(
            "This is a {mode} workspace file; this program opens only {want_mode} files."
        )));
    }
    Ok(())
}
