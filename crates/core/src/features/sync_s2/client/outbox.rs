//! `outbox/<instance_id>.db` (docs/dev/SYNC.md, 12.3): the only home of
//! pending edits. WAL with `synchronous = FULL` on every connection, so a
//! command is on disk before the working copy shows it.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clock;
use crate::error::{Error, Result};
use crate::features::sync_s2::protocol::{Command, Hold, PushCommand, PushResult, Status};

pub const SCHEMA: &str = "1";

/// Give up on a command after this many tries, or this much time spent
/// retrying while connected (12.5).
pub const MAX_TRIES: i64 = 20;
pub const MAX_RETRY_ONLINE_MS: i64 = 24 * 60 * 60 * 1000;

const SQL: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS command (
  local_seq       INTEGER PRIMARY KEY AUTOINCREMENT,
  client_op_id    TEXT NOT NULL UNIQUE,
  client_id       TEXT NOT NULL,
  device_seq      INTEGER NOT NULL,
  cmd             TEXT NOT NULL,
  cmd_v           INTEGER NOT NULL,
  args            TEXT NOT NULL,
  base            TEXT NOT NULL,
  seen_row_seq    TEXT NOT NULL,
  preview_hash    TEXT,
  client_at       TEXT NOT NULL,
  batch_ref       TEXT NOT NULL,
  summary         TEXT NOT NULL,
  state           TEXT NOT NULL,
  tries           INTEGER NOT NULL DEFAULT 0,
  retry_online_ms INTEGER NOT NULL DEFAULT 0,
  next_try_at     TEXT,
  last_error      TEXT,
  local_error     TEXT,
  preview_count   INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS command_client_seq ON command(client_id, device_seq);
CREATE TABLE IF NOT EXISTS failed (
  client_op_id TEXT PRIMARY KEY,
  cmd TEXT NOT NULL, cmd_v INTEGER NOT NULL, args TEXT NOT NULL, base TEXT NOT NULL,
  client_at TEXT NOT NULL, summary TEXT NOT NULL,
  reason TEXT NOT NULL, given_up INTEGER NOT NULL DEFAULT 0, failed_at TEXT NOT NULL,
  dismissed_at TEXT
);
CREATE TABLE IF NOT EXISTS hold_cache (id TEXT PRIMARY KEY, group_id TEXT NOT NULL, hold TEXT NOT NULL, fetched_at TEXT NOT NULL);
";

/// One pending command.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub local_seq: i64,
    pub client_op_id: String,
    pub client_id: String,
    pub device_seq: i64,
    pub command: Command,
    pub batch_ref: String,
    pub summary: String,
    /// queued | sending | retry
    pub state: String,
    pub tries: i64,
    pub retry_online_ms: i64,
    pub next_try_at: Option<String>,
    pub last_error: Option<String>,
    pub local_error: Option<String>,
}

impl Row {
    /// What a push sends for this row: the command, or `abandon` once it
    /// has reached its limit (12.5).
    pub fn to_push(&self) -> PushCommand {
        if self.tries >= MAX_TRIES || self.retry_online_ms >= MAX_RETRY_ONLINE_MS {
            PushCommand {
                device_seq: self.device_seq,
                client_op_id: self.client_op_id.clone(),
                abandon: true,
                command: None,
            }
        } else {
            PushCommand {
                device_seq: self.device_seq,
                client_op_id: self.client_op_id.clone(),
                abandon: false,
                command: Some(self.command.clone()),
            }
        }
    }
}

/// "Couldn't be applied": rejected, given up, or too old for the authority.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Failed {
    pub client_op_id: String,
    pub cmd: String,
    pub cmd_v: u32,
    pub args: Value,
    pub base: Value,
    pub client_at: String,
    pub summary: String,
    pub reason: String,
    pub given_up: bool,
    pub failed_at: String,
}

/// A command about to be queued.
pub struct NewRow<'a> {
    pub client_op_id: &'a str,
    pub command: &'a Command,
    pub batch_ref: &'a str,
    pub summary: &'a str,
    pub state: &'a str,
}

pub struct Outbox {
    path: PathBuf,
    conn: Mutex<Connection>,
}

fn open_conn(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(15))?;
    conn.pragma_update(None, "trusted_schema", "OFF")?;
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    if mode != "wal" {
        return Err(Error::Refused(format!("the outbox could not use WAL mode (got {mode})")));
    }
    conn.pragma_update(None, "synchronous", "FULL")?;
    let sync: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
    if sync != 2 {
        return Err(Error::Refused("the outbox must run with synchronous = FULL".into()));
    }
    Ok(conn)
}

fn delay_ms(tries: i64) -> i64 {
    match tries {
        ..=1 => 5_000,
        2 => 30_000,
        3 => 120_000,
        4 => 600_000,
        _ => 1_800_000,
    }
}

fn later(ms: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::milliseconds(ms)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl Outbox {
    /// Opens (or makes) the outbox of one team's copy, for this device.
    pub fn open(path: &Path, instance_id: &str, user_id: &str, device_id: &str) -> Result<Outbox> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut conn = open_conn(path)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(SQL)?;
        let schema: Option<String> =
            tx.query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| r.get(0)).optional()?;
        match schema.as_deref() {
            None => {
                for (k, v) in [
                    ("schema", SCHEMA.to_string()),
                    ("instance_id", instance_id.to_string()),
                    ("user_id", user_id.to_string()),
                    ("device_id", device_id.to_string()),
                    ("client_id", clock::new_id()),
                    ("next_device_seq", "1".to_string()),
                ] {
                    tx.execute("INSERT INTO meta (key, value) VALUES (?1, ?2)", [k, &v])?;
                }
            }
            Some(SCHEMA) => {
                let iid: String = tx.query_row("SELECT value FROM meta WHERE key = 'instance_id'", [], |r| r.get(0))?;
                if iid != instance_id {
                    return Err(Error::Refused("this outbox belongs to another team".into()));
                }
            }
            Some(other) => {
                return Err(Error::Refused(format!("this outbox is from a newer Teambrew (schema {other})")));
            }
        }
        tx.commit()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(Outbox { path: path.to_path_buf(), conn: Mutex::new(conn) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `PRAGMA synchronous` on this outbox's connection (2 is FULL).
    pub fn synchronous(&self) -> Result<i64> {
        Ok(self.lock().query_row("PRAGMA synchronous", [], |r| r.get(0))?)
    }

    pub fn meta(&self, key: &str) -> Result<String> {
        Ok(self.lock().query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))?)
    }

    pub fn client_id(&self) -> Result<String> {
        self.meta("client_id")
    }

    /// Queues a command under the next device_seq, and commits (FULL).
    /// Returns its local_seq.
    pub fn enqueue(&self, row: &NewRow<'_>) -> Result<(i64, i64)> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let client_id: String = tx.query_row("SELECT value FROM meta WHERE key = 'client_id'", [], |r| r.get(0))?;
        let seq: i64 =
            tx.query_row("SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'next_device_seq'", [], |r| r.get(0))?;
        let c = row.command;
        tx.execute(
            "INSERT INTO command (client_op_id, client_id, device_seq, cmd, cmd_v, args, base, seen_row_seq,
               preview_hash, client_at, batch_ref, summary, state, preview_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            rusqlite::params![
                row.client_op_id,
                client_id,
                seq,
                c.cmd,
                c.cmd_v,
                c.args.to_string(),
                serde_json::to_string(&c.base)?,
                serde_json::to_string(&c.seen_row_seq)?,
                c.preview_hash,
                c.client_at.clone().unwrap_or_else(clock::now),
                row.batch_ref,
                row.summary,
                row.state,
                c.preview_count.map(|n| n as i64),
            ],
        )?;
        let local_seq = tx.last_insert_rowid();
        tx.execute("UPDATE meta SET value = ?1 WHERE key = 'next_device_seq'", [(seq + 1).to_string()])?;
        tx.commit()?;
        Ok((local_seq, seq))
    }

    fn read_rows(conn: &Connection, filter: &str, params: &[&dyn rusqlite::ToSql]) -> Result<Vec<Row>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT local_seq, client_op_id, client_id, device_seq, cmd, cmd_v, args, base, seen_row_seq,
               preview_hash, client_at, batch_ref, summary, state, tries, retry_online_ms, next_try_at, last_error,
               local_error, preview_count
             FROM command {filter} ORDER BY local_seq"
        ))?;
        let rows = stmt.query_map(params, |r| {
            let args: String = r.get(6)?;
            let base: String = r.get(7)?;
            let seen: String = r.get(8)?;
            Ok(Row {
                local_seq: r.get(0)?,
                client_op_id: r.get(1)?,
                client_id: r.get(2)?,
                device_seq: r.get(3)?,
                command: Command {
                    cmd: r.get(4)?,
                    cmd_v: r.get(5)?,
                    args: serde_json::from_str(&args).unwrap_or(Value::Null),
                    base: serde_json::from_str(&base).unwrap_or_default(),
                    seen_row_seq: serde_json::from_str(&seen).unwrap_or_default(),
                    preview_hash: r.get(9)?,
                    client_at: r.get(10)?,
                    preview_count: r.get::<_, Option<i64>>(19)?.map(|n| n as usize),
                },
                batch_ref: r.get(11)?,
                summary: r.get(12)?,
                state: r.get(13)?,
                tries: r.get(14)?,
                retry_online_ms: r.get(15)?,
                next_try_at: r.get(16)?,
                last_error: r.get(17)?,
                local_error: r.get(18)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every pending command, in creation order.
    pub fn rows(&self) -> Result<Vec<Row>> {
        Outbox::read_rows(&self.lock(), "", &[])
    }

    pub fn row(&self, client_op_id: &str) -> Result<Option<Row>> {
        let conn = self.lock();
        let rows = Outbox::read_rows(&conn, "WHERE client_op_id = ?1", &[&client_op_id])?;
        Ok(rows.into_iter().next())
    }

    /// Up to `limit` commands to send, in order, stopping at the first one
    /// still waiting out its back-off (order holds).
    pub fn sendable(&self, limit: usize) -> Result<Vec<Row>> {
        let now = clock::now();
        let mut out = Vec::new();
        for r in self.rows()? {
            if r.next_try_at.as_deref().is_some_and(|t| t > now.as_str()) || out.len() >= limit {
                break;
            }
            out.push(r);
        }
        Ok(out)
    }

    pub fn max_local_seq(&self) -> Result<Option<i64>> {
        Ok(self.lock().query_row("SELECT max(local_seq) FROM command", [], |r| r.get(0))?)
    }

    pub fn is_empty(&self) -> Result<bool> {
        Ok(self.max_local_seq()?.is_none())
    }

    pub fn set_state(&self, client_op_id: &str, state: &str) -> Result<()> {
        self.lock().execute("UPDATE command SET state = ?1 WHERE client_op_id = ?2", [state, client_op_id])?;
        Ok(())
    }

    pub fn set_local_error(&self, local_seq: i64, error: Option<&str>) -> Result<()> {
        self.lock()
            .execute("UPDATE command SET local_error = ?1 WHERE local_seq = ?2", rusqlite::params![error, local_seq])?;
        Ok(())
    }

    /// Takes a command out without a result: an online command whose answer
    /// came back in the same call (applied, held or rejected, 12.5).
    pub fn remove(&self, client_op_id: &str) -> Result<()> {
        self.lock().execute("DELETE FROM command WHERE client_op_id = ?1", [client_op_id])?;
        Ok(())
    }

    /// Takes back a command the authority never accepted (nothing in its
    /// push ran): the row goes, and its device_seq is handed out again when
    /// it was the last one, so the lineage has no gap (12.5).
    pub fn withdraw(&self, client_op_id: &str) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(String, i64)> = tx
            .query_row("SELECT client_id, device_seq FROM command WHERE client_op_id = ?1", [client_op_id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        if let Some((client_id, seq)) = row {
            tx.execute("DELETE FROM command WHERE client_op_id = ?1", [client_op_id])?;
            let current: String = tx.query_row("SELECT value FROM meta WHERE key = 'client_id'", [], |r| r.get(0))?;
            let next: i64 =
                tx.query_row("SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'next_device_seq'", [], |r| {
                    r.get(0)
                })?;
            if client_id == current && seq + 1 == next {
                tx.execute("UPDATE meta SET value = ?1 WHERE key = 'next_device_seq'", [seq.to_string()])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Records a push's results in one transaction (12.5, step 2).
    /// `connected_ms` is how long this device has been connected since the
    /// last try, added to a retrying command's online time.
    pub fn record(&self, results: &[PushResult], connected_ms: i64) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = clock::now();
        for r in results {
            match r.status {
                Status::Applied => {
                    tx.execute("DELETE FROM command WHERE client_op_id = ?1", [&r.client_op_id])?;
                }
                Status::Held => {
                    tx.execute("DELETE FROM command WHERE client_op_id = ?1", [&r.client_op_id])?;
                    if let Some(h) = &r.hold {
                        put_hold(&tx, h, &now)?;
                    }
                }
                Status::Rejected => {
                    let given_up = r.reason.as_deref() == Some("Given up after retries");
                    fail(&tx, &r.client_op_id, r.reason.as_deref().unwrap_or("Rejected"), given_up, &now)?;
                }
                Status::Retry => {
                    let tries: i64 = tx
                        .query_row("SELECT tries FROM command WHERE client_op_id = ?1", [&r.client_op_id], |x| x.get(0))
                        .optional()?
                        .unwrap_or(0);
                    let wait = delay_ms(tries + 1).max(r.retry_after_s.unwrap_or(0) as i64 * 1000);
                    tx.execute(
                        "UPDATE command SET tries = tries + 1, retry_online_ms = retry_online_ms + ?1,
                           next_try_at = ?2, last_error = ?3, state = 'retry'
                         WHERE client_op_id = ?4",
                        rusqlite::params![connected_ms.max(0), later(wait), r.reason, r.client_op_id],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Moves a command to "Couldn't be applied" without a push: a command
    /// the authority refused online, or one rejected by a reset.
    pub fn fail(&self, client_op_id: &str, reason: &str, given_up: bool) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        fail(&tx, client_op_id, reason, given_up, &clock::now())?;
        tx.commit()?;
        Ok(())
    }

    /// A new client lineage: every remaining command gets a new device_seq
    /// from 1, in local_seq order, in one transaction (12.3).
    pub fn renumber(&self, new_client_id: &str) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Out of the way first, so the (client_id, device_seq) index never
        // sees two rows with one number.
        tx.execute("UPDATE command SET device_seq = -local_seq", [])?;
        crate::features::sync_s2::client::fault::hit("renumber_mid");
        let seqs: Vec<i64> = {
            let mut stmt = tx.prepare("SELECT local_seq FROM command ORDER BY local_seq")?;
            stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        for (i, ls) in seqs.iter().enumerate() {
            tx.execute(
                "UPDATE command SET device_seq = ?1, client_id = ?2, state = 'queued' WHERE local_seq = ?3",
                rusqlite::params![i as i64 + 1, new_client_id, ls],
            )?;
        }
        tx.execute("UPDATE meta SET value = ?1 WHERE key = 'client_id'", [new_client_id])?;
        tx.execute("UPDATE meta SET value = ?1 WHERE key = 'next_device_seq'", [(seqs.len() + 1).to_string()])?;
        tx.commit()?;
        Ok(())
    }

    /// Clears every back-off, so the next push tries at once (after a
    /// reconnect, and in tests, which never fake time).
    pub fn clear_backoff(&self) -> Result<()> {
        self.lock().execute("UPDATE command SET next_try_at = NULL", [])?;
        Ok(())
    }

    pub fn failed(&self, include_dismissed: bool) -> Result<Vec<Failed>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT client_op_id, cmd, cmd_v, args, base, client_at, summary, reason, given_up, failed_at FROM failed
             {} ORDER BY failed_at",
            if include_dismissed { "" } else { "WHERE dismissed_at IS NULL" }
        ))?;
        let rows = stmt.query_map([], |r| {
            let args: String = r.get(3)?;
            let base: String = r.get(4)?;
            Ok(Failed {
                client_op_id: r.get(0)?,
                cmd: r.get(1)?,
                cmd_v: r.get(2)?,
                args: serde_json::from_str(&args).unwrap_or(Value::Null),
                base: serde_json::from_str(&base).unwrap_or(Value::Null),
                client_at: r.get(5)?,
                summary: r.get(6)?,
                reason: r.get(7)?,
                given_up: r.get::<_, i64>(8)? != 0,
                failed_at: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn dismiss_failed(&self, client_op_id: &str) -> Result<bool> {
        let n = self.lock().execute(
            "UPDATE failed SET dismissed_at = ?1 WHERE client_op_id = ?2 AND dismissed_at IS NULL",
            [clock::now(), client_op_id.to_string()],
        )?;
        Ok(n > 0)
    }

    /// Replaces the hold cache with a fresh `GET /holds` answer.
    pub fn cache_holds(&self, holds: &[Hold]) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM hold_cache", [])?;
        let now = clock::now();
        for h in holds {
            put_hold(&tx, h, &now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn cache_hold(&self, hold: &Hold) -> Result<()> {
        let conn = self.lock();
        put_hold(&conn, hold, &clock::now())
    }

    pub fn cached_holds(&self) -> Result<Vec<Hold>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT hold FROM hold_cache ORDER BY fetched_at DESC, id")?;
        let rows: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows.iter().filter_map(|h| serde_json::from_str(h).ok()).collect())
    }

    /// Counts for the header badge and `sync.team`: pending, held, failed.
    pub fn counts(&self) -> Result<(i64, i64, i64)> {
        let conn = self.lock();
        let pending: i64 = conn.query_row("SELECT count(*) FROM command", [], |r| r.get(0))?;
        let held: i64 = conn.query_row(
            "SELECT count(DISTINCT group_id) FROM hold_cache WHERE json_extract(hold, '$.resolved_at') IS NULL",
            [],
            |r| r.get(0),
        )?;
        let failed: i64 = conn.query_row("SELECT count(*) FROM failed WHERE dismissed_at IS NULL", [], |r| r.get(0))?;
        Ok((pending, held, failed))
    }
}

fn put_hold(c: &Connection, h: &Hold, now: &str) -> Result<()> {
    c.execute(
        "INSERT INTO hold_cache (id, group_id, hold, fetched_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET group_id = excluded.group_id, hold = excluded.hold, fetched_at = excluded.fetched_at",
        rusqlite::params![h.id, h.group_id, serde_json::to_string(h)?, now],
    )?;
    Ok(())
}

fn fail(c: &Connection, client_op_id: &str, reason: &str, given_up: bool, now: &str) -> Result<()> {
    let row: Option<(String, i64, String, String, String, String)> = c
        .query_row(
            "SELECT cmd, cmd_v, args, base, client_at, summary FROM command WHERE client_op_id = ?1",
            [client_op_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()?;
    let Some((cmd, cmd_v, args, base, client_at, summary)) = row else { return Ok(()) };
    c.execute(
        "INSERT OR REPLACE INTO failed (client_op_id, cmd, cmd_v, args, base, client_at, summary, reason, given_up, failed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        rusqlite::params![client_op_id, cmd, cmd_v, args, base, client_at, summary, reason, given_up as i64, now],
    )?;
    c.execute("DELETE FROM command WHERE client_op_id = ?1", [client_op_id])?;
    Ok(())
}
