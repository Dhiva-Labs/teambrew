//! The replica file: `replicas/<instance_id>.db`, `instance.mode =
//! 'replica'` (plan, 2.8 and section 4; SYNC.md, 7.4 and 7.5).
//!
//! - It holds only rows and events the authority confirmed, and has no
//!   append-only or `updated_at` trigger: every time in it is the
//!   authority's.
//! - It is built as `<file>.building` from a snapshot ([`Builder`]) and
//!   swapped in by renaming ([`swap`]), under section 4's file-swap rule.
//! - Pull pages are applied in one transaction ([`Puller`]); the cursor moves
//!   only after the last page.
//! - It is never migrated, never purged row by row and never backed up. A
//!   build whose [`schema_tag`] differs rebuilds it (9.6).
//!
//! This module writes only replica files, never a workspace file, so the
//! one-write-path rule (which is about the workspace) does not apply to it.
//! Table and column names come from this build's feed lists
//! (`authority::feed`), never from what the authority sends.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::validate;
use crate::clock;
use crate::db::migrate;
use crate::error::{Error, Result};
use crate::features::sync_s1::authority::epoch::has_column;
use crate::features::sync_s1::authority::feed;
use crate::features::sync_s1::protocol::{Epoch, Level, Page, SnapshotHeader, SnapshotLine};

/// The replica's own additions to the workspace schema (`replica_meta`,
/// `activity_event.pending`, the dropped triggers). Bumped when they change.
pub const REPLICA_OVERLAY: u32 = 1;

/// `<schema>/<overlay>/<protocol>`: no app version, so an update that keeps
/// the schema keeps the copy (SYNC.md, 7.4).
pub fn schema_tag(protocol: u32) -> String {
    format!("{}/{}/{}", migrate::LATEST, REPLICA_OVERLAY, protocol)
}

/// What a replica says about itself (`replica_meta`, one row).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicaMeta {
    /// confirmed | working | archived
    pub kind: String,
    pub instance_id: String,
    pub workspace_id: String,
    pub user_id: String,
    pub device_id: String,
    pub epoch: Epoch,
    pub cursor_seq: i64,
    pub cursor_event_id: Option<String>,
    pub access_version: i64,
    pub level: Level,
    pub protocol: u32,
    pub schema_tag: String,
    pub built_at: String,
    /// "Offline copy as of": the last pull that ended with `more: false`
    /// (or the snapshot's time).
    pub synced_at: String,
}

/// Triggers a replica drops: all times and counters come from the
/// authority. Search triggers (`task_fts_*`, the ai slice's) stay.
fn dropped_trigger(name: &str) -> bool {
    name.ends_with("_updated_at")
        || matches!(
            name,
            "activity_event_no_update"
                | "activity_event_no_delete"
                | "activity_event_row_seq"
                | "user_access_version"
                | "membership_access_version_insert"
                | "membership_access_version_update"
        )
}

/// Opens a replica for writing: WAL, `foreign_keys = OFF` (rows arrive
/// table by table), `synchronous = NORMAL` (a copy is a cache).
pub fn connect(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_secs(15))?;
    conn.pragma_update(None, "trusted_schema", "OFF")?;
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(conn)
}

/// Makes the replica schema in a fresh file (SYNC.md, 7.4): every workspace
/// step, minus the authority's triggers, plus `activity_event.pending` and
/// `replica_meta`, and one `instance` row with `mode = 'replica'`.
pub fn build_schema(conn: &mut Connection, instance_id: &str, epoch: &Epoch) -> Result<()> {
    migrate::apply(conn, migrate::LATEST)?;
    let triggers: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'trigger'")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut sql = String::new();
    for t in triggers.iter().filter(|t| dropped_trigger(t)) {
        sql.push_str(&format!("DROP TRIGGER \"{t}\";\n"));
    }
    sql.push_str(
        "ALTER TABLE activity_event ADD COLUMN pending INTEGER NOT NULL DEFAULT 1;
         CREATE TABLE replica_meta (
           id                INTEGER PRIMARY KEY CHECK (id = 1),
           kind              TEXT NOT NULL,
           instance_id       TEXT NOT NULL,
           workspace_id      TEXT NOT NULL,
           user_id           TEXT NOT NULL,
           device_id         TEXT NOT NULL,
           epoch_counter     INTEGER NOT NULL,
           epoch_nonce       TEXT NOT NULL,
           cursor_seq        INTEGER NOT NULL,
           cursor_event_id   TEXT,
           access_version    INTEGER NOT NULL,
           level             TEXT NOT NULL,
           protocol          INTEGER NOT NULL,
           schema_tag        TEXT NOT NULL,
           built_at          TEXT NOT NULL,
           synced_at         TEXT NOT NULL,
           applied_local_seq INTEGER
         );",
    );
    conn.execute_batch(&sql)?;
    conn.execute(
        "INSERT INTO instance (id, mode, instance_id, created_at, created_by_version) VALUES (1, 'replica', ?1, ?2, ?3)",
        rusqlite::params![instance_id, clock::now(), crate::ops::upgrade::VERSION],
    )?;
    // The server slice's step 4 adds the epoch columns; fill them when present.
    if has_column(conn, "instance", "epoch_counter")? {
        conn.execute("UPDATE instance SET epoch_counter = ?1 WHERE id = 1", [epoch.counter])?;
    }
    if has_column(conn, "instance", "epoch_nonce")? {
        conn.execute("UPDATE instance SET epoch_nonce = ?1 WHERE id = 1", [&epoch.nonce])?;
    }
    Ok(())
}

pub fn read_meta(c: &Connection) -> Result<ReplicaMeta> {
    c.query_row(
        "SELECT kind, instance_id, workspace_id, user_id, device_id, epoch_counter, epoch_nonce, cursor_seq,
                cursor_event_id, access_version, level, protocol, schema_tag, built_at, synced_at
         FROM replica_meta WHERE id = 1",
        [],
        |r| {
            let level: String = r.get(10)?;
            Ok(ReplicaMeta {
                kind: r.get(0)?,
                instance_id: r.get(1)?,
                workspace_id: r.get(2)?,
                user_id: r.get(3)?,
                device_id: r.get(4)?,
                epoch: Epoch { counter: r.get(5)?, nonce: r.get(6)? },
                cursor_seq: r.get(7)?,
                cursor_event_id: r.get(8)?,
                access_version: r.get(9)?,
                level: Level::parse(&level).unwrap_or(Level::ReadOnly),
                protocol: r.get(11)?,
                schema_tag: r.get(12)?,
                built_at: r.get(13)?,
                synced_at: r.get(14)?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| Error::Refused("this file is not an offline copy".into()))
}

fn write_meta(c: &Connection, m: &ReplicaMeta) -> Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO replica_meta (id, kind, instance_id, workspace_id, user_id, device_id, epoch_counter,
            epoch_nonce, cursor_seq, cursor_event_id, access_version, level, protocol, schema_tag, built_at, synced_at)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        rusqlite::params![
            m.kind,
            m.instance_id,
            m.workspace_id,
            m.user_id,
            m.device_id,
            m.epoch.counter,
            m.epoch.nonce,
            m.cursor_seq,
            m.cursor_event_id,
            m.access_version,
            m.level.as_str(),
            m.protocol,
            m.schema_tag,
            m.built_at,
            m.synced_at
        ],
    )?;
    Ok(())
}

/// Why a replica can't be served as it is.
#[derive(Debug)]
pub enum OpenProblem {
    /// No file.
    Missing,
    /// Built by a build with another schema tag: "Connect once to rebuild
    /// your offline copy" (never migrated; 9.6).
    Rebuild(Box<ReplicaMeta>),
    /// Damaged, or not a replica.
    Bad(String),
}

/// Opens a replica read-only and checks it, in order: `quick_check`,
/// `instance.mode = 'replica'`, `replica_meta.kind`, and the schema tag.
pub fn open_read(path: &Path) -> std::result::Result<(Connection, ReplicaMeta), OpenProblem> {
    if !path.exists() {
        return Err(OpenProblem::Missing);
    }
    let bad = |e: Error| OpenProblem::Bad(e.to_string());
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| bad(e.into()))?;
    let setup = || -> Result<ReplicaMeta> {
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "trusted_schema", "OFF")?;
        conn.pragma_update(None, "query_only", "ON")?;
        if !crate::db::integrity_ok(&conn, true)? {
            return Err(Error::Refused("the offline copy failed its integrity check".into()));
        }
        let mode: String = conn.query_row("SELECT mode FROM instance LIMIT 1", [], |r| r.get(0))?;
        if mode != "replica" {
            return Err(Error::Refused(format!("this is a {mode} file, not an offline copy")));
        }
        read_meta(&conn)
    };
    let meta = setup().map_err(bad)?;
    if !matches!(meta.kind.as_str(), "confirmed" | "archived") {
        return Err(OpenProblem::Bad(format!("an offline copy of kind {}", meta.kind)));
    }
    if meta.schema_tag != schema_tag(meta.protocol) {
        return Err(OpenProblem::Rebuild(Box::new(meta)));
    }
    Ok((conn, meta))
}

/// Reads a replica's meta without the full checks (for status lines).
pub fn peek_meta(path: &Path) -> Option<ReplicaMeta> {
    if !path.exists() {
        return None;
    }
    let conn =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    conn.busy_timeout(Duration::from_secs(5)).ok()?;
    read_meta(&conn).ok()
}

/// Opens a replica read-only, retrying once after 200 ms if a rename was in
/// flight (`crewline mcp --team` opens it per call; SYNC.md, 7.5).
pub fn open_read_retry(path: &Path) -> std::result::Result<(Connection, ReplicaMeta), OpenProblem> {
    match open_read(path) {
        Err(OpenProblem::Missing | OpenProblem::Bad(_)) if path.with_extension("db.building").exists() => {
            std::thread::sleep(Duration::from_millis(200));
            open_read(path)
        }
        other => other,
    }
}

/// Insert statements per table: only the feed columns this replica has.
struct Inserter {
    tables: HashMap<String, (String, String, Vec<usize>)>,
    event_sql: String,
    event_fields: Vec<&'static str>,
}

impl Inserter {
    fn new(c: &Connection, protocol: u32) -> Result<Inserter> {
        let mut tables = HashMap::new();
        for (table, cols) in feed::tables(protocol) {
            let mut have = Vec::new();
            let mut idx = Vec::new();
            for (i, col) in cols.iter().enumerate() {
                if has_column(c, table, col)? {
                    have.push(format!("\"{col}\""));
                    idx.push(i);
                }
            }
            let marks: Vec<String> = (1..=have.len()).map(|i| format!("?{i}")).collect();
            let insert = format!("INSERT INTO \"{table}\" ({}) VALUES ({})", have.join(", "), marks.join(", "));
            let sets: Vec<String> =
                have.iter().filter(|c| c.as_str() != "\"id\"").map(|c| format!("{c} = excluded.{c}")).collect();
            let upsert = format!("{insert} ON CONFLICT(id) DO UPDATE SET {}", sets.join(", "));
            tables.insert(table.to_string(), (insert, upsert, idx));
        }
        let mut event_fields = Vec::new();
        for f in feed::event_fields(protocol) {
            if has_column(c, "activity_event", f)? {
                event_fields.push(f);
            }
        }
        let names: Vec<String> = event_fields.iter().map(|f| format!("\"{f}\"")).collect();
        let marks: Vec<String> = (1..=names.len()).map(|i| format!("?{i}")).collect();
        let event_sql =
            format!("INSERT INTO activity_event ({}, pending) VALUES ({}, 0)", names.join(", "), marks.join(", "));
        Ok(Inserter { tables, event_sql, event_fields })
    }

    fn row(&self, c: &Connection, protocol: u32, table: &str, row: &Map<String, Value>, upsert: bool) -> Result<()> {
        let (insert, up, idx) =
            self.tables.get(table).ok_or_else(|| Error::Invalid(format!("{table} is not in the feed")))?;
        let cols = feed::columns_of(protocol, table).unwrap_or_default();
        let values = idx.iter().map(|i| sql_of(&row[cols[*i]]));
        let sql = if upsert { up } else { insert };
        c.prepare_cached(sql)?.execute(params_from_iter(values)).map_err(|e| match e {
            rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation => {
                // Two rows swapped a unique key across pages: rebuild.
                Error::Conflict(format!("a {table} row clashed with another; the copy will be rebuilt"))
            }
            other => other.into(),
        })?;
        Ok(())
    }

    fn event(&self, c: &Connection, e: &Map<String, Value>) -> Result<()> {
        let values = self.event_fields.iter().map(|f| match (*f, &e[*f]) {
            ("changes", v) => Sql::Text(v.to_string()),
            (_, v) => sql_of(v),
        });
        c.prepare_cached(&self.event_sql)?.execute(params_from_iter(values)).map_err(|e| match e {
            rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation => {
                Error::Conflict("an event arrived twice; the copy will be rebuilt".into())
            }
            other => other.into(),
        })?;
        Ok(())
    }
}

fn sql_of(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(*b as i64),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Sql::Integer(i),
            None => Sql::Real(n.as_f64().unwrap_or(0.0)),
        },
        Value::String(s) => Sql::Text(s.clone()),
        other => Sql::Text(other.to_string()),
    }
}

/// Builds a replica from a snapshot into `<file>.building`. Dropped before
/// [`Builder::finish`], it deletes the half-built file.
pub struct Builder {
    conn: Option<Connection>,
    path: PathBuf,
    device_id: String,
    header: Option<SnapshotHeader>,
    inserter: Option<Inserter>,
    rows: u64,
    events: u64,
    last_seq: i64,
    ended: Option<(u64, u64)>,
    workspace_name: Option<String>,
}

impl Builder {
    /// The workspace's name, once its row has arrived (the team's name).
    pub fn workspace_name(&self) -> Option<String> {
        self.workspace_name.clone()
    }

    /// Starts a new `.building` file at `path` (any old one is removed).
    pub fn create(path: &Path, device_id: &str) -> Result<Builder> {
        super::remove_db(path)?;
        Ok(Builder {
            conn: None,
            path: path.to_path_buf(),
            device_id: device_id.to_string(),
            header: None,
            inserter: None,
            rows: 0,
            events: 0,
            last_seq: 0,
            ended: None,
            workspace_name: None,
        })
    }

    /// Validates and applies one line of the snapshot.
    pub fn line(&mut self, bytes: &[u8]) -> Result<()> {
        if self.ended.is_some() {
            return Err(Error::Invalid("the snapshot went on after its end line".into()));
        }
        let line = validate::parse_line(bytes)?;
        match line {
            SnapshotLine::Header(h) => {
                if self.header.is_some() {
                    return Err(Error::Invalid("the snapshot has two headers".into()));
                }
                validate::header(&h)?;
                let mut conn = connect(&self.path)?;
                crate::config::tighten_file(&self.path)?;
                build_schema(&mut conn, &h.instance_id, &h.epoch)?;
                conn.execute_batch("BEGIN IMMEDIATE")?;
                self.inserter = Some(Inserter::new(&conn, h.protocol)?);
                self.conn = Some(conn);
                self.header = Some(h);
            }
            SnapshotLine::Row { table, row } => {
                let (h, conn, ins) = self.parts()?;
                if self.events > 0 {
                    return Err(Error::Invalid("the snapshot sent a row after its events".into()));
                }
                validate::row(h.protocol, &table, &row, 0, h.head_seq)?;
                ins.row(conn, h.protocol, &table, &row, false)?;
                if table == "workspace" {
                    self.workspace_name = row.get("name").and_then(Value::as_str).map(str::to_string);
                }
                self.rows += 1;
            }
            SnapshotLine::Event { event } => {
                let (h, conn, ins) = self.parts()?;
                let seq = validate::event(h.protocol, &event, self.last_seq, h.head_seq)?;
                ins.event(conn, &event)?;
                self.last_seq = seq;
                self.events += 1;
            }
            SnapshotLine::End { rows, events } => {
                self.parts()?;
                self.ended = Some((rows, events));
            }
        }
        Ok(())
    }

    fn parts(&self) -> Result<(&SnapshotHeader, &Connection, &Inserter)> {
        match (&self.header, &self.conn, &self.inserter) {
            (Some(h), Some(c), Some(i)) => Ok((h, c, i)),
            _ => Err(Error::Invalid("the snapshot did not start with its header".into())),
        }
    }

    /// Ends the build: the `end` line's counts must match. Writes
    /// `replica_meta` (cursor at the head), commits, runs `integrity_check`,
    /// and checkpoints the file so it has no `-wal` beside it. The file is
    /// then ready for [`swap`].
    pub fn finish(mut self) -> Result<ReplicaMeta> {
        let Some((rows, events)) = self.ended else {
            return Err(Error::Invalid("the snapshot ended before its end line".into()));
        };
        if rows != self.rows || events != self.events {
            return Err(Error::Invalid("the snapshot's counts do not match what arrived".into()));
        }
        let h = self.header.clone().ok_or_else(|| Error::Invalid("the snapshot had no header".into()))?;
        let conn = self.conn.take().ok_or_else(|| Error::Invalid("the snapshot had no header".into()))?;
        let meta = ReplicaMeta {
            kind: "confirmed".into(),
            instance_id: h.instance_id.clone(),
            workspace_id: h.workspace_id.clone(),
            user_id: h.user_id.clone(),
            device_id: self.device_id.clone(),
            epoch: h.epoch.clone(),
            cursor_seq: h.head_seq,
            cursor_event_id: h.head_event_id.clone(),
            access_version: h.access_version,
            level: h.level,
            protocol: h.protocol,
            schema_tag: schema_tag(h.protocol),
            built_at: clock::now(),
            synced_at: h.at.clone(),
        };
        let out = (|| -> Result<()> {
            write_meta(&conn, &meta)?;
            conn.execute_batch("COMMIT")?;
            if !crate::db::integrity_ok(&conn, false)? {
                return Err(Error::Refused("the new offline copy failed its integrity check".into()));
            }
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
            Ok(())
        })();
        drop(conn);
        if let Err(e) = out {
            let _ = super::remove_db(&self.path);
            return Err(e);
        }
        self.ended = None;
        self.header = None;
        Ok(meta)
    }
}

impl Drop for Builder {
    fn drop(&mut self) {
        // Not finished: never leave half a copy behind.
        if self.header.is_some() || self.ended.is_some() {
            self.inserter = None;
            self.conn = None;
            let _ = super::remove_db(&self.path);
        }
    }
}

/// Swaps a finished `.building` file in as the replica (section 4's
/// file-swap rule; SYNC.md, 7.5). `close` takes readers away first (the copy
/// view's service); `reopen` brings them back once the new file is in place.
pub fn swap(building: &Path, replica: &Path, close: &mut dyn FnMut(), reopen: &mut dyn FnMut()) -> Result<()> {
    close();
    for suffix in ["-wal", "-shm"] {
        if PathBuf::from(format!("{}{suffix}", building.display())).exists() {
            reopen();
            return Err(Error::Refused("the new offline copy was not checkpointed".into()));
        }
    }
    let out = (|| -> Result<()> {
        for suffix in ["-wal", "-shm", "-journal"] {
            let p = PathBuf::from(format!("{}{suffix}", replica.display()));
            match std::fs::remove_file(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        std::fs::rename(building, replica)?;
        crate::config::tighten_file(replica)?;
        if let Some(parent) = replica.parent()
            && let Ok(d) = std::fs::File::open(parent)
        {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    reopen();
    out
}

/// One pull: every page in one write transaction on the confirmed copy.
/// [`Puller::commit`] moves the cursor in that same transaction; dropping it
/// without commit rolls the whole pull back (SYNC.md, 6.8).
pub struct Puller {
    conn: Connection,
    inserter: Inserter,
    protocol: u32,
    pub meta: ReplicaMeta,
    done: bool,
}

impl Puller {
    pub fn begin(path: &Path) -> Result<Puller> {
        let conn = connect(path)?;
        let meta = read_meta(&conn)?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let inserter = Inserter::new(&conn, meta.protocol)?;
        Ok(Puller { conn, inserter, protocol: meta.protocol, meta, done: false })
    }

    /// Validates and applies one page: upserts each row by id, inserts each
    /// event. An event seq already present is a protocol error (rebuild).
    pub fn apply(&mut self, page: &Page, after: i64) -> Result<()> {
        validate::page(self.protocol, page, after)?;
        for (table, _) in feed::tables(self.protocol) {
            if let Some(rows) = page.rows.get(*table) {
                for r in rows {
                    self.inserter.row(&self.conn, self.protocol, table, r, true)?;
                }
            }
        }
        for e in &page.events {
            self.inserter.event(&self.conn, e)?;
        }
        Ok(())
    }

    /// Commits the pull with the cursor at the last page's end.
    pub fn commit(
        mut self,
        to_seq: i64,
        to_event_id: Option<String>,
        level: Level,
        access_version: i64,
    ) -> Result<ReplicaMeta> {
        self.meta.cursor_seq = to_seq;
        self.meta.cursor_event_id = to_event_id;
        self.meta.level = level;
        self.meta.access_version = access_version;
        self.meta.synced_at = clock::now();
        write_meta(&self.conn, &self.meta)?;
        self.conn.execute_batch("COMMIT")?;
        self.done = true;
        Ok(self.meta.clone())
    }
}

impl Drop for Puller {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

/// Marks a replica as archived, in place, before it is renamed away (9.2).
pub fn mark_archived(path: &Path) -> Result<()> {
    let conn = connect(path)?;
    conn.execute("UPDATE replica_meta SET kind = 'archived' WHERE id = 1", [])?;
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(())
}

/// Sets `synced_at` without a pull (a contact that found nothing new).
pub fn touch_synced(path: &Path, at: &str) -> Result<()> {
    let conn = connect(path)?;
    conn.execute("UPDATE replica_meta SET synced_at = ?1 WHERE id = 1", [at])?;
    Ok(())
}
