//! The authority's identity in the log: its instance id, its epoch (D17)
//! and the head of the log.
//!
//! The epoch lives in `instance.epoch_counter` and `instance.epoch_nonce`,
//! which the server slice's schema step 4 adds and every restore raises.
//! This branch does not have step 4, so [`current`] reads those columns when
//! they exist and answers epoch `0` with an empty nonce when they don't.

use rusqlite::{Connection, OptionalExtension};

use crate::error::{Error, Result};
use crate::features::sync_s1::protocol::{At, Epoch};

pub fn instance_id(c: &Connection) -> Result<String> {
    c.query_row("SELECT instance_id FROM instance LIMIT 1", [], |r| r.get(0))
        .optional()?
        .ok_or_else(|| Error::Refused("this file has no instance record".into()))
}

/// Does `table` have `column`? (For columns other slices' steps add.)
pub fn has_column(c: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = c.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = stmt.query_map([], |r| r.get::<_, String>(1))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(names.iter().any(|n| n == column))
}

/// The instance's current epoch.
pub fn current(c: &Connection) -> Result<Epoch> {
    if !has_column(c, "instance", "epoch_counter")? {
        return Ok(Epoch::default());
    }
    let nonce = if has_column(c, "instance", "epoch_nonce")? { "coalesce(epoch_nonce, '')" } else { "''" };
    Ok(c.query_row(&format!("SELECT epoch_counter, {nonce} FROM instance LIMIT 1"), [], |r| {
        Ok(Epoch { counter: r.get(0)?, nonce: r.get(1)? })
    })?)
}

/// The newest event of the whole log, security events included: its seq
/// and id, or seq 0 with no id for an empty log.
pub fn head(c: &Connection) -> Result<At> {
    let found: Option<(i64, String)> = c
        .query_row("SELECT seq, id FROM activity_event ORDER BY seq DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(match found {
        Some((seq, id)) => At { seq, event_id: Some(id) },
        None => At { seq: 0, event_id: None },
    })
}

/// The id of the event at `seq`, if there is one.
pub fn event_id_at(c: &Connection, seq: i64) -> Result<Option<String>> {
    Ok(c.query_row("SELECT id FROM activity_event WHERE seq = ?1", [seq], |r| r.get(0)).optional()?)
}

/// The team's name, for messages: the workspace's name.
pub fn team_name(c: &Connection) -> String {
    c.query_row("SELECT name FROM workspace LIMIT 1", [], |r| r.get::<_, String>(0))
        .unwrap_or_else(|_| "this team".into())
}
