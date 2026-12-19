//! Checks every line of a snapshot and every pull page before it touches
//! SQLite (SYNC.md, 7.4; plan, section 10). Nothing the authority sends is
//! ever run as SQL: table and column names come from this build's own
//! [`feed`] lists, and values are bound as parameters.
//!
//! - A line is at most 1 MiB and an object of the expected `type`.
//! - `table` is in the feed for the protocol, row keys are exactly its
//!   columns, and each value has the column's type.
//! - `id` values are UUIDs, and `row_seq` is not past the head.
//! - Events have exactly the protocol's fields, an allowed entity type and
//!   action, `changes` as an array of `{field, old, new}`, and a rising seq.

use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::features::sync_s1::authority::feed;
use crate::features::sync_s1::protocol::{Page, ProtocolRange, SnapshotHeader, SnapshotLine};
use crate::service::fields::{self, Kind};
use crate::service::{ACTIONS, ENTITY_TYPES};

/// The longest line a snapshot may carry.
pub const MAX_LINE: usize = 1 << 20;

fn bad(msg: impl Into<String>) -> Error {
    Error::Invalid(format!("the team sent a copy this app refuses: {}", msg.into()))
}

pub fn is_uuid(s: &str) -> bool {
    s.len() == 36 && uuid::Uuid::parse_str(s).is_ok()
}

/// The storage type of a feed column.
fn kind_of(table: &str, col: &str) -> Kind {
    match col {
        "row_seq" => Kind::Int,
        "id" | "workspace_id" | "created_at" | "updated_at" => Kind::Text,
        _ => fields::logged_columns(table).iter().find(|c| c.name == col).map(|c| c.kind).unwrap_or(Kind::Text),
    }
}

fn value_fits(kind: Kind, v: &Value) -> bool {
    match (kind, v) {
        (_, Value::Null) => true,
        (Kind::Int | Kind::Bool, Value::Number(n)) => n.is_i64(),
        (Kind::Real, Value::Number(_)) => true,
        // JSON columns travel as the text the table holds.
        (Kind::Text | Kind::Json, Value::String(_)) => true,
        _ => false,
    }
}

/// Parses one snapshot line.
pub fn parse_line(bytes: &[u8]) -> Result<SnapshotLine> {
    if bytes.len() > MAX_LINE {
        return Err(bad("a line is over 1 MiB"));
    }
    serde_json::from_slice(bytes).map_err(|e| bad(format!("a line is not a snapshot line ({e})")))
}

/// Checks a snapshot header against what this build speaks.
pub fn header(h: &SnapshotHeader) -> Result<()> {
    if !ProtocolRange::device().contains(h.protocol) {
        return Err(bad(format!("protocol {} is not one this app speaks", h.protocol)));
    }
    if h.tables != feed::header_tables(h.protocol) {
        return Err(bad("its table and column lists differ from this app's"));
    }
    for (what, id) in [("instance_id", &h.instance_id), ("workspace_id", &h.workspace_id), ("user_id", &h.user_id)] {
        if !is_uuid(id) {
            return Err(bad(format!("{what} is not a UUID")));
        }
    }
    if h.head_seq < 0 || (h.head_seq > 0) != h.head_event_id.is_some() {
        return Err(bad("the head is malformed"));
    }
    Ok(())
}

/// Checks one row of `table` for `protocol`; `max_seq` bounds its row_seq.
pub fn row(protocol: u32, table: &str, row: &Map<String, Value>, min_seq: i64, max_seq: i64) -> Result<()> {
    let cols = feed::columns_of(protocol, table).ok_or_else(|| bad(format!("{table} is not in the feed")))?;
    if row.len() != cols.len() || !cols.iter().all(|c| row.contains_key(*c)) {
        return Err(bad(format!("a {table} row does not have exactly the feed's columns")));
    }
    for (k, v) in row {
        if !value_fits(kind_of(table, k), v) {
            return Err(bad(format!("{table}.{k} has the wrong type")));
        }
    }
    let id = row["id"].as_str().unwrap_or_default();
    if !is_uuid(id) {
        return Err(bad(format!("a {table} id is not a UUID")));
    }
    let seq = row["row_seq"].as_i64().ok_or_else(|| bad(format!("a {table} row has no row_seq")))?;
    if seq < min_seq || seq > max_seq {
        return Err(bad(format!("a {table} row_seq is outside its range")));
    }
    Ok(())
}

/// Checks one event for `protocol`; `after` is the previous event's seq.
pub fn event(protocol: u32, e: &Map<String, Value>, after: i64, max_seq: i64) -> Result<i64> {
    let want = feed::event_fields(protocol);
    if e.len() != want.len() || !want.iter().all(|f| e.contains_key(*f)) {
        return Err(bad("an event does not have exactly the protocol's fields"));
    }
    let seq = e["seq"].as_i64().ok_or_else(|| bad("an event has no seq"))?;
    if seq <= after || seq > max_seq {
        return Err(bad("event seqs do not rise within their range"));
    }
    let id = e["id"].as_str().unwrap_or_default();
    if !is_uuid(id) {
        return Err(bad("an event id is not a UUID"));
    }
    let et = e["entity_type"].as_str().unwrap_or_default();
    if !feed::FEED_EVENT_TYPES.contains(&et) || !ENTITY_TYPES.contains(&et) {
        return Err(bad(format!("entity type {et} is not in the feed")));
    }
    let action = e["action"].as_str().unwrap_or_default();
    if !ACTIONS.contains(&action) {
        return Err(bad(format!("action {action} is unknown")));
    }
    for f in ["workspace_id", "at", "via", "entity_id"] {
        if !e[f].is_string() {
            return Err(bad(format!("an event's {f} is missing")));
        }
    }
    for f in ["project_id", "actor_id", "agent", "batch_id", "imported_at", "client_at"] {
        if let Some(v) = e.get(f)
            && !(v.is_null() || v.is_string())
        {
            return Err(bad(format!("an event's {f} has the wrong type")));
        }
    }
    let changes = e["changes"].as_array().ok_or_else(|| bad("an event's changes is not a list"))?;
    for ch in changes {
        let ok = ch.as_object().is_some_and(|o| {
            o.len() == 3
                && o.get("field").is_some_and(Value::is_string)
                && o.contains_key("old")
                && o.contains_key("new")
        });
        if !ok {
            return Err(bad("an event change is not {field, old, new}"));
        }
    }
    Ok(seq)
}

/// Checks a whole pull page against the request's `after` seq.
pub fn page(protocol: u32, p: &Page, after: i64) -> Result<()> {
    if p.from_seq != after || p.to_seq < p.from_seq || p.to_seq > p.head_seq || p.more != (p.to_seq < p.head_seq) {
        return Err(bad("a page's range does not follow the cursor"));
    }
    if (p.to_seq > 0) != p.to_event_id.is_some() {
        return Err(bad("a page's end has no event id"));
    }
    for (table, rows) in &p.rows {
        for r in rows {
            row(protocol, table, r, p.from_seq + 1, p.to_seq)?;
        }
    }
    let mut last = p.from_seq;
    for e in &p.events {
        last = event(protocol, e, last, p.to_seq)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn task_row() -> Map<String, Value> {
        let mut m = Map::new();
        for c in feed::columns_of(1, "task").unwrap() {
            m.insert(c.to_string(), Value::Null);
        }
        m.insert("id".into(), json!("0193f1c2-0000-7000-8000-000000000001"));
        m.insert("row_seq".into(), json!(3));
        m.insert("number".into(), json!(4));
        m
    }

    #[test]
    fn rows_must_have_exactly_the_feed_columns_and_types() {
        let r = task_row();
        row(1, "task", &r, 1, 5).unwrap();
        let mut extra = r.clone();
        extra.insert("email".into(), json!("x@example.com"));
        assert!(row(1, "task", &extra, 1, 5).is_err());
        let mut wrong = r.clone();
        wrong.insert("number".into(), json!("four"));
        assert!(row(1, "task", &wrong, 1, 5).is_err());
        let mut nested = r.clone();
        nested.insert("title".into(), json!({"sql": "DROP TABLE task"}));
        assert!(row(1, "task", &nested, 1, 5).is_err());
        assert!(row(1, "task", &r, 1, 2).is_err(), "row_seq past the head");
        assert!(row(1, "credential", &r, 1, 5).is_err());
        let mut bad_id = r;
        bad_id.insert("id".into(), json!("1; DROP TABLE task"));
        assert!(row(1, "task", &bad_id, 1, 5).is_err());
    }
}
