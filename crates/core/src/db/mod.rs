//! SQLite access: one writer connection plus a small read pool, WAL mode.
//!
//! Every write is one `BEGIN IMMEDIATE` transaction on the writer, so writes
//! from this process and from other processes (the CLI, later `crewline
//! mcp`) are serialised by SQLite, and `activity_event.seq` follows commit
//! order.

pub mod migrate;

use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use crate::error::{Error, Result};

pub const DB_FILE: &str = "crewline.db";
const READERS: usize = 4;

/// Opens a connection with the pragmas every Crewline connection uses.
pub fn connect(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    configure(&conn)?;
    Ok(conn)
}

/// Opens a file from outside read-only, with nothing in its schema trusted.
pub fn connect_untrusted(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.pragma_update(None, "trusted_schema", "OFF")?;
    Ok(conn)
}

fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(15))?;
    // SQL hidden in a crafted file's schema cannot call app functions.
    conn.pragma_update(None, "trusted_schema", "OFF")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    if mode != "wal" && mode != "memory" {
        return Err(Error::Refused(format!("SQLite could not use WAL mode here (got {mode})")));
    }
    // A local-only desktop file keeps NORMAL (plan, section 5); server-mode
    // files switch to FULL in M1.
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(())
}

pub fn integrity_ok(conn: &Connection, quick: bool) -> Result<bool> {
    let sql = if quick { "PRAGMA quick_check" } else { "PRAGMA integrity_check" };
    let mut stmt = conn.prepare(sql)?;
    let rows: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(rows.len() == 1 && rows[0] == "ok")
}

/// The open workspace file.
pub struct Store {
    path: PathBuf,
    writer: Mutex<Connection>,
    readers: Mutex<Vec<Connection>>,
    available: Condvar,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Store {
    /// Opens an already migrated and checked file.
    pub fn open(path: &Path) -> Result<Store> {
        let writer = connect(path)?;
        let mut readers = Vec::with_capacity(READERS);
        for _ in 0..READERS {
            let r = connect(path)?;
            r.pragma_update(None, "query_only", "ON")?;
            readers.push(r);
        }
        Ok(Store {
            path: path.to_path_buf(),
            writer: Mutex::new(writer),
            readers: Mutex::new(readers),
            available: Condvar::new(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Runs `f` in one write transaction (BEGIN IMMEDIATE). An error rolls
    /// everything back.
    pub fn write<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut conn = lock(&self.writer);
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    /// Runs `f` on a pooled read-only connection.
    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = {
            let mut pool = lock(&self.readers);
            loop {
                if let Some(c) = pool.pop() {
                    break c;
                }
                pool = self.available.wait(pool).unwrap_or_else(|e| e.into_inner());
            }
        };
        struct Back<'a>(&'a Store, Option<Connection>);
        impl Drop for Back<'_> {
            fn drop(&mut self) {
                if let Some(c) = self.1.take() {
                    lock(&self.0.readers).push(c);
                    self.0.available.notify_one();
                }
            }
        }
        let back = Back(self, Some(conn));
        f(back.1.as_ref().expect("connection present"))
    }

    /// Server-mode files commit with `synchronous = FULL` (plan, M1): seq is
    /// never reused after a power cut. Set outside any transaction.
    pub fn set_synchronous_full(&self) -> Result<()> {
        lock(&self.writer).pragma_update(None, "synchronous", "FULL")?;
        for r in lock(&self.readers).iter() {
            r.pragma_update(None, "synchronous", "FULL")?;
        }
        Ok(())
    }

    /// The writer's `synchronous` setting (0 off, 1 normal, 2 full).
    pub fn synchronous(&self) -> Result<i64> {
        Ok(lock(&self.writer).query_row("PRAGMA synchronous", [], |r| r.get(0))?)
    }

    /// Checkpoints the WAL into the main file and truncates it, before the
    /// file is copied or swapped (plan, section 4, "File swaps").
    pub fn checkpoint_truncate(&self) -> Result<()> {
        let conn = lock(&self.writer);
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }
}
