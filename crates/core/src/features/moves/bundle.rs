//! Workspace files that leave or arrive: the export bundle written by "Move
//! to a server" (`teambrew export --bundle`), the checks an arriving file
//! gets before it is imported or opened (plan, section 10: every file from
//! outside is hostile), and the server-mode file an import goes into.
//!
//! A bundle is a tar with the same two entries as a backup archive
//! (`manifest.json` and `crewline.db`), so `backup::extract` reads both.
//! Its database has every table that is not content emptied (sessions,
//! tokens, Google links, invites, receipts), and is vacuumed so nothing
//! deleted stays readable in free pages. A virtual table (a search index)
//! and its shadow tables are kept whole: they hold only what content
//! tables already carry, and deleting their rows would corrupt them.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::{Lock, address, lock_state};
use crate::clock;
use crate::db::{self, Store, migrate};
use crate::error::{Error, Result};
use crate::ops::{self, DataLock, FileInfo, backup, restore, upgrade};
use crate::service::{Actor, Service};

pub const BUNDLE_PREFIX: &str = "crewline-move-";
pub const STAGED: &str = "import-staged";

/// The bundle's manifest. Its first four fields are a backup manifest's.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundleManifest {
    pub format: u32,
    pub created_at: String,
    pub crewline_version: String,
    pub file: FileInfo,
    /// "move": written by "Move to a server".
    pub kind: String,
    pub workspace_name: Option<String>,
    pub moved_to: Option<String>,
    /// The tables emptied before writing.
    pub stripped: Vec<String>,
}

/// Tables a bundle or an import never carries: everything that is not
/// content, apart from the instance row and the log (plan, section 10).
/// [`strip`] leaves out the virtual tables and their shadow tables among them.
pub fn tables_to_strip() -> Vec<&'static str> {
    crate::features::not_content_tables().into_iter().filter(|t| !matches!(*t, "instance" | "activity_event")).collect()
}

/// Is `t` an ordinary table, whose rows can simply be deleted? A virtual
/// table (an FTS5 search index) and its shadow tables are not: deleting
/// the rows of `task_fts_config` leaves an index nothing can read, and
/// emptying the index itself would leave it out of step with its tasks.
/// SQLite reports a shadow table as such once the schema is read, in
/// whatever order its rows come (VACUUM writes virtual tables last).
fn plain_table(c: &Connection, t: &str) -> Result<bool> {
    let kind: Option<String> = c
        .query_row("SELECT type FROM pragma_table_list WHERE schema = 'main' AND name = ?1", [t], |r| r.get(0))
        .optional()?;
    Ok(kind.as_deref() == Some("table"))
}

/// Empties every table that is not content. Returns the tables emptied.
pub fn strip(c: &Connection) -> Result<Vec<String>> {
    strip_tables(c, &tables_to_strip())
}

fn strip_tables(c: &Connection, tables: &[&str]) -> Result<Vec<String>> {
    let mut done = Vec::new();
    for t in tables {
        if plain_table(c, t)? {
            c.execute(&format!("DELETE FROM \"{t}\""), [])?;
            done.push(t.to_string());
        }
    }
    Ok(done)
}

// ---------------------------------------------------------------------------
// Export

#[derive(Debug, Serialize)]
pub struct ExportReport {
    pub path: PathBuf,
    pub file_name: String,
    pub bytes: u64,
    pub moved_to: Option<String>,
    pub workspace_name: Option<String>,
    pub events: i64,
    /// True when this export locked the workspace; false when it was locked already.
    pub locked_now: bool,
}

/// "Move to a server": locks the workspace, then writes the bundle from the
/// locked state, so no edit can slip in between. If writing fails, the lock
/// this call set is taken off again.
pub fn export_bundle(
    svc: &Service,
    actor: &Actor,
    dir: &Path,
    out: Option<&Path>,
    moved_to: Option<&str>,
) -> Result<ExportReport> {
    let moved_to = match moved_to.map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) => Some(address::parse(m)?.origin),
        None => None,
    };
    let mode: Option<String> =
        svc.store().read(|c| Ok(c.query_row("SELECT mode FROM instance LIMIT 1", [], |r| r.get(0)).optional()?))?;
    if mode.as_deref() != Some("desktop") {
        return Err(Error::Refused("Only a workspace kept on this computer moves to a server this way.".into()));
    }
    let current = svc.store().read(lock_state)?;
    let (locked_now, moved_to) = match current {
        None => {
            let m = moved_to.clone();
            svc.command(actor, None, move |w| super::service::lock(w, m.as_deref()))?;
            (true, moved_to)
        }
        Some(l) => (false, l.moved_to),
    };
    match write_bundle(svc.store().path(), dir, out, moved_to.as_deref()) {
        Ok(mut r) => {
            r.locked_now = locked_now;
            Ok(r)
        }
        Err(e) => {
            if locked_now {
                let _ = svc.command(actor, None, super::service::unlock);
            }
            Err(e)
        }
    }
}

fn write_bundle(db_path: &Path, dir: &Path, out: Option<&Path>, moved_to: Option<&str>) -> Result<ExportReport> {
    let stamp = clock::stamp();
    let folder = match out {
        Some(p) => p
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
        None => dir.join("exports"),
    };
    fs::create_dir_all(&folder)?;
    let dest = match out {
        Some(p) => p.to_path_buf(),
        None => folder.join(format!("{BUNDLE_PREFIX}{stamp}.tar")),
    };
    let tmpdb = folder.join(format!(".{BUNDLE_PREFIX}{stamp}.db.tmp"));
    let result = (|| -> Result<ExportReport> {
        let conn = db::connect(db_path)?;
        ops::vacuum_into(&conn, &tmpdb)?;
        drop(conn);
        let c = Connection::open(&tmpdb)?;
        c.pragma_update(None, "trusted_schema", "OFF")?;
        let stripped = strip(&c)?;
        c.execute_batch("VACUUM")?;
        let _: String = c.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
        if !db::integrity_ok(&c, false)? {
            return Err(Error::Refused("The workspace file failed its integrity check after writing.".into()));
        }
        let info = ops::file_info(&c)?;
        let workspace_name: Option<String> =
            c.query_row("SELECT name FROM workspace LIMIT 1", [], |r| r.get(0)).optional()?;
        drop(c);
        let manifest = BundleManifest {
            format: 1,
            created_at: clock::now(),
            crewline_version: upgrade::VERSION.to_string(),
            file: info.clone(),
            kind: "move".into(),
            workspace_name: workspace_name.clone(),
            moved_to: moved_to.map(str::to_string),
            stripped,
        };
        write_tar(&dest, &manifest, &tmpdb)?;
        let bytes = fs::metadata(&dest)?.len();
        Ok(ExportReport {
            file_name: dest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            path: dest.clone(),
            bytes,
            moved_to: moved_to.map(str::to_string),
            workspace_name,
            events: info.events,
            locked_now: false,
        })
    })();
    let _ = fs::remove_file(&tmpdb);
    for suffix in ["-wal", "-shm", "-journal"] {
        let _ = fs::remove_file(PathBuf::from(format!("{}{suffix}", tmpdb.display())));
    }
    result
}

fn write_tar(dest: &Path, manifest: &BundleManifest, dbfile: &Path) -> Result<()> {
    let tmp = dest.with_extension("tar.tmp");
    {
        let f = File::create(&tmp)?;
        crate::config::tighten_file(&tmp)?;
        let mut tar = tar::Builder::new(f);
        let now = chrono::Utc::now().timestamp().max(0) as u64;
        let body = serde_json::to_vec_pretty(manifest)?;
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o600);
        h.set_mtime(now);
        h.set_cksum();
        tar.append_data(&mut h, backup::MANIFEST, body.as_slice())?;
        let mut dbf = File::open(dbfile)?;
        let mut h = tar::Header::new_gnu();
        h.set_size(dbf.metadata()?.len());
        h.set_mode(0o600);
        h.set_mtime(now);
        h.set_cksum();
        tar.append_data(&mut h, backup::ARCHIVE_DB, &mut dbf)?;
        tar.into_inner()?.sync_all()?;
    }
    fs::rename(&tmp, dest)?;
    if let Some(parent) = dest.parent() {
        ops::fsync_dir(parent);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Arriving files

/// A file from outside that passed the checks, extracted into a scratch folder.
#[derive(Debug)]
pub struct Checked {
    scratch: PathBuf,
    /// The checked database copy, inside the scratch folder.
    pub db: PathBuf,
    pub info: FileInfo,
    pub workspace_name: Option<String>,
    /// The lock it carries: a "Move to a server" file is locked as moved.
    pub lock: Option<Lock>,
    /// When the backup or bundle was written, from its manifest.
    pub written_at: Option<String>,
}

impl Checked {
    pub fn discard(&self) {
        let _ = fs::remove_dir_all(&self.scratch);
    }
}

fn is_sqlite(path: &Path) -> Result<bool> {
    let mut head = [0u8; 16];
    let n = File::open(path)?.read(&mut head)?;
    Ok(n == 16 && &head[..15] == b"SQLite format 3")
}

/// A bare database file is read only when nothing else has it open: with a
/// `-wal` or `-shm` beside it, changes may still sit in the log, and a copy
/// of the main file alone would drop them without a word.
fn refuse_open_database(file: &Path) -> Result<()> {
    let name = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    for suffix in ["-wal", "-shm"] {
        let side = PathBuf::from(format!("{}{suffix}", file.display()));
        if side.exists() {
            return Err(Error::Refused(format!(
                "{name} is still open in Teambrew, or was not closed cleanly ({name}{suffix} is beside it), so \
                 a copy would leave out its latest changes. Use \"Move to a server\" on that computer and import \
                 the file it writes, or quit Teambrew there first."
            )));
        }
    }
    Ok(())
}

/// Extracts `file` (a bundle, a backup archive or a desktop database) into
/// a scratch folder under `dir` and runs the hostile-file checks of
/// `restore::check_hostile`: integrity with trusted_schema off, the whole
/// schema against its version, the version guard (a newer file is
/// refused) and the log's triggers, then the mode (desktop only; never a
/// server, replica or snapshot dump of another kind).
///
/// With `for_import`, the scratch copy is also upgraded to this build's
/// schema and stripped of everything that is not content.
pub fn check_file(dir: &Path, file: &Path, for_import: bool) -> Result<Checked> {
    if !file.is_file() {
        return Err(Error::Refused(format!("{} is not a file", file.display())));
    }
    let scratch = dir.join(format!(".moves-{}-{}", clock::stamp(), &clock::new_id()[24..]));
    fs::create_dir_all(&scratch)?;
    let db = scratch.join("candidate.db");
    let result = (|| -> Result<Checked> {
        let written_at = if is_sqlite(file)? {
            refuse_open_database(file)?;
            fs::copy(file, &db)?;
            crate::config::tighten_file(&db)?;
            None
        } else {
            let m = backup::extract(file, &db).map_err(|e| match e {
                Error::Refused(m) => Error::Refused(format!("This is not a Teambrew workspace file: {m}")),
                other => Error::Refused(format!("This is not a Teambrew workspace file: {other}")),
            })?;
            Some(m.created_at)
        };
        let mut info = restore::check_hostile(&db, "desktop")?;
        if for_import {
            let mut c = Connection::open(&db)?;
            c.pragma_update(None, "trusted_schema", "OFF")?;
            if info.schema < migrate::LATEST {
                migrate::apply(&mut c, migrate::LATEST)?;
                migrate::check_schema(&c)?;
            }
            strip(&c)?;
            info = ops::file_info(&c)?;
        }
        let c = db::connect_untrusted(&db)?;
        let workspace_name: Option<String> =
            c.query_row("SELECT name FROM workspace LIMIT 1", [], |r| r.get(0)).optional()?;
        let lock = lock_state(&c).unwrap_or(None);
        Ok(Checked { scratch: scratch.clone(), db: db.clone(), info, workspace_name, lock, written_at })
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&scratch);
    }
    result
}

/// The checks an import runs on its file.
pub fn check_import_file(dir: &Path, file: &Path) -> Result<Checked> {
    check_file(dir, file, true)
}

fn desktop_target() -> Error {
    Error::Refused(
        "This data folder holds a workspace kept on a desktop, not a server's. Import into a server's data folder."
            .into(),
    )
}

/// The server-mode file in the locked data folder, made fresh when there is
/// none. A desktop file there is refused before anything touches it (no
/// snapshot, no upgrade), and so is a newer one.
pub fn open_server_target(lock: &DataLock) -> Result<Store> {
    let dir = lock.dir();
    let path = ops::db_path(dir);
    if path.exists() {
        // A read-only look; anything it cannot read is left to the full checks below.
        let mode: Option<String> = db::connect_untrusted(&path)
            .ok()
            .and_then(|c| c.query_row("SELECT mode FROM instance ORDER BY id LIMIT 1", [], |r| r.get(0)).ok());
        if mode.is_some_and(|m| m != "server") {
            return Err(desktop_target());
        }
    }
    let mut conn = db::connect(&path)?;
    crate::config::tighten_file(&path)?;
    match migrate::plan(&conn)? {
        migrate::Plan::Newer { file, .. } => return Err(migrate::newer(file)),
        migrate::Plan::Empty => migrate::apply(&mut conn, migrate::LATEST)?,
        migrate::Plan::Upgrade { from, to } => {
            upgrade::snapshot_before_upgrade(dir, &conn, from, to)?;
            migrate::apply(&mut conn, to)?;
        }
        migrate::Plan::UpToDate => {}
    }
    let has: Option<i64> = conn.query_row("SELECT id FROM instance LIMIT 1", [], |r| r.get(0)).optional()?;
    if has.is_none() {
        conn.execute(
            "INSERT INTO instance (id, mode, instance_id, created_at, created_by_version) VALUES (1, 'server', ?1, ?2, ?3)",
            rusqlite::params![clock::new_id(), clock::now(), upgrade::VERSION],
        )?;
    }
    upgrade::check_open_file(&conn, "server").map_err(|e| match e {
        Error::Refused(_) => desktop_target(),
        other => other,
    })?;
    drop(conn);
    Store::open(&path)
}

pub fn staged_path(dir: &Path) -> PathBuf {
    dir.join(STAGED)
}

/// Checks `file` and copies it into the data folder for the running server.
/// Refused, like the import itself, once the server holds a workspace: a
/// staged file would otherwise be accepted now and fail later, unseen.
pub fn stage(dir: &Path, file: &Path) -> Result<PathBuf> {
    let target = ops::db_path(dir);
    if target.exists() && super::service::import::has_content(&db::connect_untrusted(&target)?)? {
        return Err(Error::Refused(super::service::import::ALREADY_HAS_WORKSPACE.into()));
    }
    let checked = check_import_file(dir, file)?;
    checked.discard();
    let dest = staged_path(dir);
    let tmp = dir.join(format!("{STAGED}.tmp"));
    fs::copy(file, &tmp)?;
    crate::config::tighten_file(&tmp)?;
    fs::rename(&tmp, &dest)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The AI slice's not-content tables: its tokens and confirmations, and
    /// its FTS5 search index over tasks with the index's shadow tables.
    const AI_NOT_CONTENT: &[&str] = &[
        "api_token",
        "pending_confirmation",
        "task_fts",
        "task_fts_data",
        "task_fts_idx",
        "task_fts_content",
        "task_fts_docsize",
        "task_fts_config",
    ];

    fn count(c: &Connection, sql: &str) -> i64 {
        c.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn strip_empties_tokens_and_keeps_a_search_index_whole() {
        let d = tempfile::tempdir().unwrap();
        let copy = d.path().join("copy.db");
        {
            let c = db::connect(&d.path().join("live.db")).unwrap();
            c.execute_batch(
                "CREATE TABLE task (id TEXT PRIMARY KEY, title TEXT NOT NULL);
                 CREATE TABLE api_token (id TEXT PRIMARY KEY, secret TEXT NOT NULL);
                 CREATE TABLE pending_confirmation (id TEXT PRIMARY KEY);
                 CREATE VIRTUAL TABLE task_fts USING fts5(task_id UNINDEXED, title);
                 CREATE TRIGGER task_fts_insert AFTER INSERT ON task FOR EACH ROW
                   BEGIN INSERT INTO task_fts (task_id, title) VALUES (NEW.id, NEW.title); END;
                 INSERT INTO task VALUES ('t1', 'Write the homepage copy');
                 INSERT INTO api_token VALUES ('k1', 'a secret');
                 INSERT INTO pending_confirmation VALUES ('p1');",
            )
            .unwrap();
            // As write_bundle does: a vacuumed copy, whose schema lists the
            // virtual table after its shadow tables.
            ops::vacuum_into(&c, &copy).unwrap();
        }
        let c = Connection::open(&copy).unwrap();
        c.pragma_update(None, "trusted_schema", "OFF").unwrap();
        let stripped = strip_tables(&c, AI_NOT_CONTENT).unwrap();
        assert_eq!(stripped, ["api_token", "pending_confirmation"]);
        c.execute_batch("VACUUM").unwrap();
        assert!(db::integrity_ok(&c, false).unwrap());
        assert_eq!(count(&c, "SELECT count(*) FROM api_token"), 0);
        assert_eq!(count(&c, "SELECT count(*) FROM pending_confirmation"), 0);
        assert_eq!(count(&c, "SELECT count(*) FROM task_fts WHERE task_fts MATCH 'homepage'"), 1);
        drop(c);

        // The desktop that opens the file still writes tasks, and finds them.
        let c = db::connect(&copy).unwrap();
        c.execute("INSERT INTO task VALUES ('t2', 'Plan the launch party')", []).unwrap();
        assert_eq!(count(&c, "SELECT count(*) FROM task_fts WHERE task_fts MATCH 'launch'"), 1);
        assert!(db::integrity_ok(&c, false).unwrap());
    }
}
