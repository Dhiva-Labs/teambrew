//! The copy filter (SYNC.md, 5.2; plan, 2.8 and section 10): an allow-list.
//! A table, column or entity type not listed here never leaves the
//! authority; adding one is a protocol change.
//!
//! - Tables: workspace, user (public fields, role and disabled; never email,
//!   can_sign_in or access_version), project (not next_task_number), task,
//!   label, membership, dependency, comment, baseline and holiday. Every row,
//!   deleted ones included: deletes are soft, so they travel as rows.
//! - Events: only those entity types. A `user` event keeps only its changes
//!   to name, colour, timezone and deleted_at, and is dropped if none remain.
//!   Every other event keeps only changes to columns its table sends, and is
//!   dropped if that cut leaves none: the row feed and the event feed are one
//!   allow-list.
//!   Credential and access events (credential, session, api_token, invite,
//!   reset_link, feed_token, device, two_factor, user_access, google_link)
//!   never travel, so a copy holds no token hash.
//! - Who gets it: guests never (see `level`); owners, admins and members see
//!   every project in v1 ([`visible_projects`]).

use std::collections::BTreeMap;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, Row};
use serde_json::{Map, Value};

use super::epoch::has_column;
use crate::error::Result;

/// The feed's tables and columns, in snapshot order (protocol 1). Columns
/// are named, never `SELECT *`: a new column joins the feed only when it is
/// added here.
pub const FEED_TABLES: &[(&str, &[&str])] = &[
    (
        "workspace",
        &[
            "id",
            "name",
            "timezone",
            "working_days",
            "offline_copies",
            "offline_max_days",
            "created_at",
            "updated_at",
            "row_seq",
        ],
    ),
    (
        "user",
        &[
            "id",
            "workspace_id",
            "name",
            "colour",
            "timezone",
            "role",
            "disabled",
            "created_at",
            "updated_at",
            "deleted_at",
            "row_seq",
        ],
    ),
    (
        "project",
        &[
            "id",
            "workspace_id",
            "key",
            "name",
            "colour",
            "icon",
            "status",
            "lead_id",
            "description",
            "statuses",
            "sort_key",
            "created_at",
            "updated_at",
            "deleted_at",
            "auto_schedule",
            "row_seq",
        ],
    ),
    (
        "label",
        &["id", "workspace_id", "project_id", "name", "colour", "created_at", "updated_at", "deleted_at", "row_seq"],
    ),
    (
        "membership",
        &["id", "workspace_id", "project_id", "user_id", "role", "created_at", "updated_at", "deleted_at", "row_seq"],
    ),
    (
        "task",
        &[
            "id",
            "workspace_id",
            "project_id",
            "number",
            "parent_id",
            "title",
            "description",
            "status",
            "priority",
            "planned_start",
            "planned_end",
            "deadline",
            "actual_start",
            "completed_at",
            "estimate_hours",
            "progress",
            "milestone",
            "sort_key",
            "created_at",
            "updated_at",
            "deleted_at",
            "labels",
            "assignee_id",
            "watchers",
            "row_seq",
        ],
    ),
    (
        "dependency",
        &[
            "id",
            "workspace_id",
            "project_id",
            "predecessor_id",
            "successor_id",
            "type",
            "lag_days",
            "created_at",
            "updated_at",
            "deleted_at",
            "row_seq",
        ],
    ),
    (
        "comment",
        &[
            "id",
            "workspace_id",
            "project_id",
            "task_id",
            "author_id",
            "body",
            "mentions",
            "created_at",
            "updated_at",
            "deleted_at",
            "row_seq",
        ],
    ),
    (
        "baseline",
        &[
            "id",
            "workspace_id",
            "project_id",
            "name",
            "taken_at",
            "tasks",
            "created_at",
            "updated_at",
            "deleted_at",
            "row_seq",
        ],
    ),
    ("holiday", &["id", "workspace_id", "date", "name", "created_at", "updated_at", "deleted_at", "row_seq"]),
];

/// The entity types whose events travel.
pub const FEED_EVENT_TYPES: &[&str] =
    &["task", "project", "dependency", "comment", "baseline", "label", "holiday", "membership", "workspace", "user"];

/// The event fields sent (protocol 1). Never `client_op_id`,
/// `import_batch_id` or `origin_device_id`.
pub const EVENT_FIELDS: &[&str] = &[
    "seq",
    "id",
    "workspace_id",
    "project_id",
    "at",
    "actor_id",
    "via",
    "agent",
    "entity_type",
    "entity_id",
    "action",
    "changes",
    "batch_id",
    "imported_at",
];

/// The changes a `user` event may carry to a device.
pub const USER_EVENT_FIELDS: &[&str] = &["name", "colour", "timezone", "deleted_at"];

/// The feed's tables for a protocol (the same lists in 1 and 2).
pub fn tables(_protocol: u32) -> &'static [(&'static str, &'static [&'static str])] {
    FEED_TABLES
}

pub fn columns_of(protocol: u32, table: &str) -> Option<&'static [&'static str]> {
    tables(protocol).iter().find(|(t, _)| *t == table).map(|(_, c)| *c)
}

/// The event fields for a protocol: protocol 2 adds `client_at`.
pub fn event_fields(protocol: u32) -> Vec<&'static str> {
    let mut f = EVENT_FIELDS.to_vec();
    if protocol >= 2 {
        f.push("client_at");
    }
    f
}

/// The snapshot header's `tables`.
pub fn header_tables(protocol: u32) -> BTreeMap<String, Vec<String>> {
    tables(protocol).iter().map(|(t, cols)| (t.to_string(), cols.iter().map(|c| c.to_string()).collect())).collect()
}

/// Which projects a person's copy shows. In v1 owners, admins and members
/// see every project and guests get no copy, so this is always `All`; it is
/// one function so that limiting projects later changes one place.
pub enum Visible {
    All,
}

pub fn visible_projects(_c: &Connection, _user_id: &str) -> Visible {
    Visible::All
}

/// The SELECT list for `cols` of `table`: a column a step of another slice
/// has not added yet on this build reads as NULL, so the wire shape stays
/// the protocol's.
pub fn select_list(c: &Connection, table: &str, cols: &[&str]) -> Result<String> {
    let mut parts = Vec::with_capacity(cols.len());
    for col in cols {
        if has_column(c, table, col)? {
            parts.push(format!("\"{col}\""));
        } else {
            parts.push(format!("NULL AS \"{col}\""));
        }
    }
    Ok(parts.join(", "))
}

/// A row as the wire carries it: SQLite's own values, JSON columns as text.
pub fn row_json(r: &Row<'_>, cols: &[&str]) -> rusqlite::Result<Map<String, Value>> {
    let mut m = Map::new();
    for (i, col) in cols.iter().enumerate() {
        m.insert(col.to_string(), sql_value(r.get_ref(i)?));
    }
    Ok(m)
}

pub fn sql_value(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null | ValueRef::Blob(_) => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => Value::from(f),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
    }
}

/// The change fields an event of `entity_type` may carry to a device: a
/// `user` event's [`USER_EVENT_FIELDS`], and for every other feed type the
/// columns its table sends. So a logged column the row feed leaves out
/// (`workspace.google_domain`, say) never travels in an event either.
pub fn event_change_fields(protocol: u32, entity_type: &str) -> &'static [&'static str] {
    if entity_type == "user" { USER_EVENT_FIELDS } else { columns_of(protocol, entity_type).unwrap_or(&[]) }
}

/// An event as the wire carries it, or None when the filter drops it.
/// `changes` is parsed JSON, cut down to [`event_change_fields`]. An event
/// is dropped when the cut leaves none of its changes (a `user` event with
/// none at all is dropped too, as before).
pub fn event_json(r: &Row<'_>, fields: &[&str], protocol: u32) -> rusqlite::Result<Option<Map<String, Value>>> {
    let mut m = row_json(r, fields)?;
    let changes = m.get("changes").and_then(Value::as_str).map(|s| serde_json::from_str(s).unwrap_or(Value::Null));
    let changes = match changes {
        Some(Value::Array(a)) => a,
        _ => Vec::new(),
    };
    let et = m.get("entity_type").and_then(Value::as_str).unwrap_or_default().to_string();
    if !FEED_EVENT_TYPES.contains(&et.as_str()) {
        return Ok(None);
    }
    let allowed = event_change_fields(protocol, &et);
    let had = changes.len();
    let kept: Vec<Value> =
        changes.into_iter().filter(|ch| ch["field"].as_str().is_some_and(|f| allowed.contains(&f))).collect();
    if kept.is_empty() && (had > 0 || et == "user") {
        return Ok(None);
    }
    m.insert("changes".into(), Value::Array(kept));
    Ok(Some(m))
}

/// The SQL list of feed entity types, for `IN (...)`.
pub fn event_types_sql() -> String {
    FEED_EVENT_TYPES.iter().map(|t| format!("'{t}'")).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_feed_never_names_secret_or_access_columns() {
        for (t, cols) in FEED_TABLES {
            for c in *cols {
                assert!(
                    !["email", "can_sign_in", "access_version", "password_hash", "token_hash", "next_task_number"]
                        .contains(c),
                    "{t}.{c} must not travel"
                );
            }
        }
        for t in ["credential", "session", "api_token", "invite", "reset_link", "device", "user_access", "two_factor"] {
            assert!(!FEED_EVENT_TYPES.contains(&t));
            assert!(columns_of(1, t).is_none());
        }
    }

    #[test]
    fn every_feed_table_is_a_content_table() {
        for (t, _) in FEED_TABLES {
            assert!(crate::service::fields::CONTENT_TABLES.contains(t), "{t}");
        }
        assert_eq!(FEED_TABLES.len(), crate::service::fields::CONTENT_TABLES.len());
    }
}
