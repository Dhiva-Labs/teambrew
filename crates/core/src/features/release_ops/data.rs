//! This module's own tables (step 15): install settings and sent markers,
//! and each person's reminder switches, which are kept in the team slice's
//! `notification_setting` (step 6) beside its other notification kinds. None
//! of them is content, so they are written directly, like the team slice's
//! notifications, never through `Service::command`.

use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;

use crate::error::{Error, Result, invalid};

/// The reminder kinds a person can switch, with the words the switch shows.
/// `due_tomorrow` and `overdue` match the team slice's notification kinds.
pub const PREF_KINDS: &[(&str, &str)] = &[
    ("due_tomorrow", "A task of yours is due tomorrow"),
    ("overdue", "A task of yours is overdue"),
    ("digest", "A daily email digest at 8:00 your time"),
];

/// How often a failed email is tried before it is given up for that day.
pub const MAX_ATTEMPTS: i64 = 3;

pub fn is_pref_kind(k: &str) -> bool {
    PREF_KINDS.iter().any(|(x, _)| *x == k)
}

/// Does this file have step 15's tables? Old files (before the app upgrades
/// them) and files from other branches may not.
pub fn has_tables(c: &Connection) -> bool {
    c.query_row("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'ops_setting'", [], |_| Ok(()))
        .optional()
        .ok()
        .flatten()
        .is_some()
}

pub fn setting(c: &Connection, key: &str) -> Result<Option<Value>> {
    let raw: Option<String> =
        c.query_row("SELECT value FROM ops_setting WHERE key = ?1", [key], |r| r.get(0)).optional()?;
    Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
}

pub fn set_setting(c: &Connection, key: &str, value: &Value, at: &str) -> Result<()> {
    c.execute(
        "INSERT INTO ops_setting (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        rusqlite::params![key, value.to_string(), at],
    )?;
    Ok(())
}

pub fn delete_setting(c: &Connection, key: &str) -> Result<()> {
    c.execute("DELETE FROM ops_setting WHERE key = ?1", [key])?;
    Ok(())
}

/// Is this kind on for this person? No row means on. The switches are the
/// team slice's (`notification_setting`), so the bell's "due tomorrow" and
/// "overdue" switches and these are the same ones; `digest` is the one kind
/// only this module uses.
pub fn enabled(c: &Connection, user_id: &str, kind: &str) -> Result<bool> {
    let on: Option<bool> = c
        .query_row("SELECT enabled FROM notification_setting WHERE user_id = ?1 AND kind = ?2", [user_id, kind], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(on.unwrap_or(true))
}

pub fn set_enabled(c: &Connection, user_id: &str, kind: &str, on: bool, at: &str) -> Result<()> {
    if !is_pref_kind(kind) {
        return Err(invalid(format!("{kind} is not a reminder kind")));
    }
    c.execute(
        "INSERT INTO notification_setting (user_id, kind, enabled, updated_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(user_id, kind) DO UPDATE SET enabled = excluded.enabled, updated_at = excluded.updated_at",
        rusqlite::params![user_id, kind, on, at],
    )?;
    Ok(())
}

/// One send, named by who, what, which and how.
#[derive(Clone, Copy, Debug)]
pub struct Marker<'a> {
    pub user_id: &'a str,
    pub kind: &'a str,
    pub reference: &'a str,
    pub channel: &'a str,
}

/// Claims a send. True means this caller, and nobody else, may send it now.
/// Call it inside a write transaction (BEGIN IMMEDIATE), so two processes can
/// never both claim. A failed email is claimed again until it has been tried
/// [`MAX_ATTEMPTS`] times; a row left at 'sending' is never claimed again.
pub fn claim(c: &Connection, m: Marker<'_>, at: &str) -> Result<bool> {
    let fresh = c.execute(
        "INSERT INTO reminder_sent (user_id, kind, ref, channel, status, attempts, claimed_at)
         VALUES (?1, ?2, ?3, ?4, 'sending', 1, ?5) ON CONFLICT DO NOTHING",
        rusqlite::params![m.user_id, m.kind, m.reference, m.channel, at],
    )?;
    if fresh == 1 {
        return Ok(true);
    }
    let retry = c.execute(
        "UPDATE reminder_sent SET status = 'sending', attempts = attempts + 1, claimed_at = ?5, error = NULL
         WHERE user_id = ?1 AND kind = ?2 AND ref = ?3 AND channel = ?4 AND status = 'failed' AND attempts < ?6",
        rusqlite::params![m.user_id, m.kind, m.reference, m.channel, at, MAX_ATTEMPTS],
    )?;
    Ok(retry == 1)
}

/// Records how a claimed send ended: 'sent', 'failed' (with the error) or
/// 'empty' (a digest with nothing to say).
pub fn finish(c: &Connection, m: Marker<'_>, status: &str, error: Option<&str>, at: &str) -> Result<()> {
    debug_assert!(matches!(status, "sent" | "failed" | "empty"));
    let n = c.execute(
        "UPDATE reminder_sent SET status = ?5, sent_at = CASE WHEN ?5 = 'sent' THEN ?6 ELSE sent_at END, error = ?7
         WHERE user_id = ?1 AND kind = ?2 AND ref = ?3 AND channel = ?4",
        rusqlite::params![m.user_id, m.kind, m.reference, m.channel, status, at, error],
    )?;
    if n != 1 {
        return Err(Error::Refused("finished a send that was never claimed".into()));
    }
    Ok(())
}

/// When this person's last digest went out, for the "since your last
/// digest" part of the next one.
pub fn last_digest(c: &Connection, user_id: &str) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT max(sent_at) FROM reminder_sent WHERE user_id = ?1 AND kind = 'digest' AND status = 'sent'",
        [user_id],
        |r| r.get(0),
    )?)
}

/// Opens a workspace file to read it without changing anything beside it.
///
/// A read-only connection to a WAL file that no program has open creates
/// empty `-wal` and `-shm` files and leaves them there. When no `-wal` file
/// exists, nothing has been written since the last checkpoint, so the file
/// is opened as immutable instead, which creates nothing. When one exists,
/// the program (or its last run) has it open, and the read-only connection
/// uses the files already there.
pub fn open_quietly(path: &Path) -> Result<Connection> {
    let wal = {
        let mut p = path.as_os_str().to_owned();
        p.push("-wal");
        std::path::PathBuf::from(p)
    };
    let conn = if wal.exists() {
        crate::db::connect_untrusted(path)?
    } else {
        let abs = std::fs::canonicalize(path)?;
        let uri = format!("file:{}?mode=ro&immutable=1", uri_path(&abs.to_string_lossy()));
        let c = Connection::open_with_flags(
            uri,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        c.pragma_update(None, "trusted_schema", "OFF")?;
        c
    };
    Ok(conn)
}

/// Escapes the characters a SQLite URI path cannot hold as they are.
fn uri_path(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    for ch in p.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '?' => out.push_str("%3f"),
            '#' => out.push_str("%23"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_uri_paths() {
        assert_eq!(uri_path("/home/a b/c?d#e%f"), "/home/a b/c%3fd%23e%25f");
    }

    #[test]
    fn a_quiet_open_leaves_nothing_beside_the_file() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("odd ?#% name");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("crewline.db");
        {
            let c = crate::db::connect(&path).unwrap();
            c.execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);").unwrap();
        }
        let before: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(before.len(), 1, "{before:?}");
        let c = open_quietly(&path).unwrap();
        let n: i64 = c.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        drop(c);
        let after: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(after, before);
    }
}
