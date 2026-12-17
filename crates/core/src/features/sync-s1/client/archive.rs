//! Archives and "Export what the server lost" (plan, 2.8 and 9.6; SYNC.md,
//! 9.2 and 9.3).
//!
//! On a reset (a restore raised the epoch, or the authority was rolled back)
//! the confirmed copy is archived, not deleted:
//! `replicas/archive/<instance_id>-e<counter>-<stamp>.db`, read-only, kept
//! 30 days (deleted at once if the device is revoked). Once the new copy is
//! in, [`export_lost`] compares the two and lists what the authority no
//! longer has. Nothing is ever pushed back: an admin re-enters what matters.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::replica::{self, OpenProblem, ReplicaMeta};
use super::{Paths, remove_db};
use crate::clock;
use crate::error::{Error, Result};
use crate::features::sync_s1::authority::feed;
use crate::features::sync_s1::protocol::Epoch;

/// How long an archive is kept.
pub const KEEP_DAYS: i64 = 30;

/// Moves the confirmed copy into `replicas/archive/`, marked archived.
/// Answers the archive's path relative to the data folder.
pub fn archive_copy(paths: &Paths) -> Result<Option<(String, Epoch)>> {
    let src = paths.replica();
    if !src.exists() {
        return Ok(None);
    }
    let meta = match replica::open_read(&src) {
        Ok((_, m)) => m,
        Err(OpenProblem::Rebuild(m)) => *m,
        Err(_) => {
            // A damaged copy holds nothing worth comparing.
            remove_db(&src)?;
            return Ok(None);
        }
    };
    replica::mark_archived(&src)?;
    paths.ensure_dirs()?;
    let name = format!("{}-e{}-{}.db", paths.instance_id, meta.epoch.counter, clock::stamp());
    let dest = paths.archive_dir().join(&name);
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", src.display()));
    }
    std::fs::rename(&src, &dest)?;
    crate::config::tighten_file(&dest)?;
    Ok(Some((format!("replicas/archive/{name}"), meta.epoch)))
}

/// Deletes every archive of this team (a revocation wipe, or the copy
/// turned off).
pub fn delete_archives(paths: &Paths) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(paths.archive_dir()) else { return Ok(()) };
    let prefix = format!("{}-e", paths.instance_id);
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with(&prefix) && name.ends_with(".db") {
            remove_db(&e.path())?;
        }
    }
    Ok(())
}

/// Deletes archives older than [`KEEP_DAYS`] (by file time), for every team.
pub fn purge_old_archives(dir: &Path) -> Result<usize> {
    let Ok(entries) = std::fs::read_dir(dir.join("replicas").join("archive")) else { return Ok(0) };
    let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(KEEP_DAYS as u64 * 86_400);
    let mut n = 0;
    for e in entries.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < cutoff);
        if old && e.file_name().to_string_lossy().ends_with(".db") {
            remove_db(&e.path())?;
            n += 1;
        }
    }
    Ok(n)
}

/// An event this computer had seen that the authority no longer has.
#[derive(Clone, Debug, Serialize)]
pub struct LostEvent {
    pub seq: i64,
    pub id: String,
    pub at: String,
    pub actor_id: Option<String>,
    pub actor_name: Option<String>,
    pub entity_type: String,
    pub entity_id: String,
    pub action: String,
    pub changes: Value,
}

/// A row as the archive had it, beside the current copy's (or none).
#[derive(Clone, Debug, Serialize)]
pub struct LostRow {
    pub table: String,
    pub id: String,
    /// A task's key (WEB-42), a project's key, or another row's name.
    pub key: Option<String>,
    pub then: Map<String, Value>,
    pub now: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LostReport {
    pub team: String,
    pub instance_id: String,
    pub old_epoch: Epoch,
    pub new_epoch: Epoch,
    /// The highest seq both histories share.
    pub fork_seq: i64,
    pub events: Vec<LostEvent>,
    pub rows: Vec<LostRow>,
}

impl LostReport {
    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.rows.is_empty()
    }
}

fn open(path: &Path) -> Result<(Connection, ReplicaMeta)> {
    match replica::open_read(path) {
        Ok(x) => Ok(x),
        Err(OpenProblem::Rebuild(_)) => Err(Error::Refused("this copy was made by another build of Crewline".into())),
        Err(OpenProblem::Missing) => Err(Error::NotFound("offline copy")),
        Err(OpenProblem::Bad(m)) => Err(Error::Refused(m)),
    }
}

/// Compares an archive with the current copy (SYNC.md, 9.3), reading only
/// the two files, never the network:
/// 1. `fork_seq`: the highest seq among the archive's events whose id is
///    also in the current copy (0 if none).
/// 2. Lost events: the archive's events past it whose id the current copy
///    lacks.
/// 3. Lost rows: the archive's rows with `row_seq` past it, beside the
///    current copy's row with the same id, or "missing now".
pub fn export_lost(archive: &Path, current: &Path, team: &str) -> Result<LostReport> {
    let (a, am) = open(archive)?;
    let (c, cm) = open(current)?;
    if am.instance_id != cm.instance_id {
        return Err(Error::Refused("the archive is of another team".into()));
    }
    let current_has = |id: &str| -> Result<bool> {
        Ok(c.query_row("SELECT 1 FROM activity_event WHERE id = ?1", [id], |_| Ok(())).optional()?.is_some())
    };
    let mut fork_seq = 0;
    {
        let mut stmt = a.prepare("SELECT seq, id FROM activity_event ORDER BY seq DESC")?;
        let mut q = stmt.query([])?;
        while let Some(r) = q.next()? {
            let id: String = r.get(1)?;
            if current_has(&id)? {
                fork_seq = r.get(0)?;
                break;
            }
        }
    }
    let mut events = Vec::new();
    {
        let mut stmt = a.prepare(
            "SELECT e.seq, e.id, e.at, e.actor_id, u.name, e.entity_type, e.entity_id, e.action, e.changes
             FROM activity_event e LEFT JOIN user u ON u.id = e.actor_id WHERE e.seq > ?1 ORDER BY e.seq",
        )?;
        let mut q = stmt.query([fork_seq])?;
        while let Some(r) = q.next()? {
            let id: String = r.get(1)?;
            if current_has(&id)? {
                continue;
            }
            let changes: String = r.get(8)?;
            events.push(LostEvent {
                seq: r.get(0)?,
                id,
                at: r.get(2)?,
                actor_id: r.get(3)?,
                actor_name: r.get(4)?,
                entity_type: r.get(5)?,
                entity_id: r.get(6)?,
                action: r.get(7)?,
                changes: serde_json::from_str(&changes).unwrap_or(Value::Null),
            });
        }
    }
    let mut rows = Vec::new();
    for (table, cols) in feed::tables(am.protocol) {
        let list = feed::select_list(&a, table, cols)?;
        let mut stmt = a.prepare(&format!("SELECT {list} FROM \"{table}\" WHERE row_seq > ?1 ORDER BY row_seq"))?;
        let then: Vec<Map<String, Value>> =
            stmt.query_map([fork_seq], |r| feed::row_json(r, cols))?.collect::<rusqlite::Result<_>>()?;
        let list_now = feed::select_list(&c, table, cols)?;
        let mut now_stmt = c.prepare(&format!("SELECT {list_now} FROM \"{table}\" WHERE id = ?1"))?;
        for row in then {
            let id = row.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
            let now = now_stmt.query_row([&id], |r| feed::row_json(r, cols)).optional()?;
            rows.push(LostRow { table: table.to_string(), key: row_key(&a, table, &row), id, then: row, now });
        }
    }
    Ok(LostReport {
        team: team.to_string(),
        instance_id: am.instance_id,
        old_epoch: am.epoch,
        new_epoch: cm.epoch,
        fork_seq,
        events,
        rows,
    })
}

fn row_key(a: &Connection, table: &str, row: &Map<String, Value>) -> Option<String> {
    match table {
        "task" => {
            let pid = row.get("project_id")?.as_str()?;
            let key: String = a.query_row("SELECT key FROM project WHERE id = ?1", [pid], |r| r.get(0)).ok()?;
            Some(format!("{key}-{}", row.get("number")?.as_i64()?))
        }
        "project" => row.get("key")?.as_str().map(str::to_string),
        _ => row.get("name").or_else(|| row.get("body")).and_then(Value::as_str).map(|s| s.chars().take(60).collect()),
    }
}

fn csv_cell(s: &str) -> String {
    // Spreadsheet formula injection: a leading = + - @ is quoted as text.
    let s = if s.starts_with(['=', '+', '-', '@']) { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

fn plain(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Writes the export folder `crewline-<team>-lost-<stamp>/` under `parent`:
/// `events.json`, `events.csv`, `rows.json`, `rows.csv` and `README.txt`.
/// The desktop's save dialog picks `parent`.
pub fn write_lost_export(report: &LostReport, parent: &Path) -> Result<PathBuf> {
    let safe: String =
        report.team.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).take(40).collect();
    let dir = parent.join(format!("crewline-{safe}-lost-{}", clock::stamp()));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("events.json"), serde_json::to_vec_pretty(&report.events)?)?;
    let mut csv = String::from("seq,at,who,entity_type,entity_id,action,field,old,new\n");
    for e in &report.events {
        let empty = Vec::new();
        let changes = e.changes.as_array().unwrap_or(&empty);
        let who = e.actor_name.clone().or_else(|| e.actor_id.clone()).unwrap_or_default();
        let base = [e.seq.to_string(), e.at.clone(), who, e.entity_type.clone(), e.entity_id.clone(), e.action.clone()];
        if changes.is_empty() {
            let cells: Vec<String> =
                base.iter().map(|c| csv_cell(c)).chain(["".into(), "".into(), "".into()]).collect();
            csv.push_str(&cells.join(","));
            csv.push('\n');
        }
        for ch in changes {
            let cells: Vec<String> = base
                .iter()
                .cloned()
                .chain([plain(&ch["field"]), plain(&ch["old"]), plain(&ch["new"])])
                .map(|c| csv_cell(&c))
                .collect();
            csv.push_str(&cells.join(","));
            csv.push('\n');
        }
    }
    std::fs::write(dir.join("events.csv"), csv)?;
    std::fs::write(dir.join("rows.json"), serde_json::to_vec_pretty(&report.rows)?)?;
    let mut csv = String::from("table,id,key,field,then,now\n");
    for r in &report.rows {
        for (k, then) in &r.then {
            let now = r.now.as_ref().map(|n| plain(n.get(k).unwrap_or(&Value::Null)));
            if now.as_deref() == Some(plain(then).as_str()) {
                continue;
            }
            let cells = [
                r.table.clone(),
                r.id.clone(),
                r.key.clone().unwrap_or_default(),
                k.clone(),
                plain(then),
                now.unwrap_or_else(|| "(missing now)".into()),
            ];
            csv.push_str(&cells.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(","));
            csv.push('\n');
        }
    }
    std::fs::write(dir.join("rows.csv"), csv)?;
    let readme = format!(
        "What the server lost\n\n\
         {team} was restored from an earlier copy. This computer had seen {n} changes that are not on {team} now.\n\n\
         Old epoch: {old}\nNew epoch: {new}\n\n\
         events.json and events.csv list those changes; rows.json and rows.csv show each row as this computer had it\n\
         beside how {team} has it now (or \"missing now\").\n\n\
         Nothing was sent back to {team}. An admin re-enters what matters.\n",
        team = report.team,
        n = report.events.len(),
        old = report.old_epoch,
        new = report.new_epoch,
    );
    std::fs::write(dir.join("README.txt"), readme)?;
    Ok(dir)
}

/// A one-line summary for the banner: "N changes this computer had seen are
/// not on `<team>` now."
pub fn summary(report: &LostReport) -> Value {
    json!({ "events": report.events.len(), "rows": report.rows.len(), "fork_seq": report.fork_seq })
}
