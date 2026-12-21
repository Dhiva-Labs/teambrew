//! Column tables and the row codec the service uses to read, write and diff
//! rows, so that each event's `changes` are exactly the columns it changed.

use rusqlite::types::{Value as Sql, ValueRef};
use rusqlite::{OptionalExtension, Transaction, params_from_iter};
use serde_json::{Map, Value};

use super::Change;
use crate::error::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Int,
    Real,
    /// INTEGER 0/1 in the table, true/false in events.
    Bool,
    /// TEXT holding JSON in the table, the JSON value itself in events.
    Json,
}

#[derive(Clone, Copy, Debug)]
pub struct Col {
    pub name: &'static str,
    pub kind: Kind,
}

const fn c(name: &'static str, kind: Kind) -> Col {
    Col { name, kind }
}
use Kind::*;

/// Columns no event lists: identity and timestamps the event already carries,
/// and counters. Every other column of a content table is logged.
pub const BOOKKEEPING: &[&str] =
    &["id", "workspace_id", "created_at", "updated_at", "next_task_number", "row_seq", "access_version"];

/// `offline_copies` and `offline_max_days` are the offline-copies policy
/// (schema step 11, D20): not_allowed | read_only | members_choose.
pub const WORKSPACE: &[Col] = &[
    c("name", Text),
    c("timezone", Text),
    c("working_days", Text),
    c("google_calendar", Text),
    c("google_domain", Text),
    c("offline_copies", Text),
    c("offline_max_days", Int),
    c("permissions", Json),
];

/// The public fields of a person. Role and sign-in are access fields and are
/// written only through `user_access` events (plan, section 5).
pub const USER: &[Col] = &[
    c("name", Text),
    c("colour", Text),
    c("timezone", Text),
    c("email", Text),
    c("deleted_at", Text),
    c("job_title", Text),
    c("team", Text),
    c("manager_id", Text),
    c("visibility", Json),
];
pub const USER_ACCESS: &[Col] = &[c("role", Text), c("can_sign_in", Bool), c("disabled", Bool)];

/// Fields that may never appear in a task or user "updated" event.
pub const ACCESS_FIELDS: &[&str] = &[
    "role",
    "can_sign_in",
    "disabled",
    "guest",
    "password",
    "password_hash",
    "two_factor",
    "totp_secret",
    "token",
    "token_hash",
];

pub const PROJECT: &[Col] = &[
    c("key", Text),
    c("name", Text),
    c("colour", Text),
    c("icon", Text),
    c("status", Text),
    c("lead_id", Text),
    c("description", Text),
    c("statuses", Json),
    c("sort_key", Text),
    c("deleted_at", Text),
    c("auto_schedule", Bool),
    c("require_review", Bool),
];

pub const TASK: &[Col] = &[
    c("project_id", Text),
    c("number", Int),
    c("parent_id", Text),
    c("title", Text),
    c("description", Text),
    c("status", Text),
    c("priority", Text),
    c("planned_start", Text),
    c("planned_end", Text),
    c("deadline", Text),
    c("actual_start", Text),
    c("completed_at", Text),
    c("estimate_hours", Real),
    c("progress", Int),
    c("milestone", Bool),
    c("sort_key", Text),
    c("deleted_at", Text),
    c("labels", Json),
    c("assignee_id", Text),
    c("watchers", Json),
    c("reviewer_id", Text),
    c("review_state", Text),
    c("blocked_reason", Text),
];

pub const LABEL: &[Col] = &[c("project_id", Text), c("name", Text), c("colour", Text), c("deleted_at", Text)];

/// A person's role in a project (lead, editor, commenter, viewer).
pub const MEMBERSHIP: &[Col] = &[c("project_id", Text), c("user_id", Text), c("role", Text), c("deleted_at", Text)];

/// predecessor -> successor; project_id is the successor's project.
pub const DEPENDENCY: &[Col] = &[
    c("project_id", Text),
    c("predecessor_id", Text),
    c("successor_id", Text),
    c("type", Text),
    c("lag_days", Int),
    c("deleted_at", Text),
];

pub const COMMENT: &[Col] = &[
    c("project_id", Text),
    c("task_id", Text),
    c("author_id", Text),
    c("body", Text),
    c("mentions", Json),
    c("deleted_at", Text),
];

pub const HOLIDAY: &[Col] = &[c("date", Text), c("name", Text), c("deleted_at", Text)];

pub const BASELINE: &[Col] =
    &[c("project_id", Text), c("name", Text), c("taken_at", Text), c("tasks", Json), c("deleted_at", Text)];

/// Which logged columns belong to which table, for the completeness test and
/// the column check.
pub fn logged_columns(table: &str) -> Vec<Col> {
    match table {
        "workspace" => WORKSPACE.to_vec(),
        "user" => USER.iter().chain(USER_ACCESS).copied().collect(),
        "project" => PROJECT.to_vec(),
        "task" => TASK.to_vec(),
        "label" => LABEL.to_vec(),
        "membership" => MEMBERSHIP.to_vec(),
        "dependency" => DEPENDENCY.to_vec(),
        "comment" => COMMENT.to_vec(),
        "holiday" => HOLIDAY.to_vec(),
        "baseline" => BASELINE.to_vec(),
        _ => Vec::new(),
    }
}

/// The content tables: every write to them goes through the service and is
/// logged.
pub const CONTENT_TABLES: &[&str] =
    &["workspace", "user", "project", "task", "label", "membership", "dependency", "comment", "holiday", "baseline"];

/// Tables that are not content: written outside commands, or the log
/// itself. Slices add theirs through `crate::features::not_content_tables`.
pub const NOT_CONTENT: &[&str] = &["instance", "activity_event", "op_receipt"];

pub fn to_json(kind: Kind, v: ValueRef<'_>) -> Value {
    match (kind, v) {
        (_, ValueRef::Null) => Value::Null,
        (Bool, ValueRef::Integer(i)) => Value::Bool(i != 0),
        (Json, ValueRef::Text(t)) => serde_json::from_slice(t).unwrap_or(Value::Null),
        (_, ValueRef::Integer(i)) => Value::from(i),
        (_, ValueRef::Real(f)) => Value::from(f),
        (_, ValueRef::Text(t)) => Value::String(String::from_utf8_lossy(t).into_owned()),
        (_, ValueRef::Blob(_)) => Value::Null,
    }
}

pub fn to_sql(kind: Kind, v: &Value) -> Sql {
    match (kind, v) {
        (_, Value::Null) => Sql::Null,
        (Bool, Value::Bool(b)) => Sql::Integer(*b as i64),
        (Json, other) => Sql::Text(other.to_string()),
        (Int, Value::Number(n)) => Sql::Integer(n.as_i64().unwrap_or(0)),
        (Real, Value::Number(n)) => Sql::Real(n.as_f64().unwrap_or(0.0)),
        (_, Value::String(s)) => Sql::Text(s.clone()),
        (_, other) => Sql::Text(other.to_string()),
    }
}

/// Reads one row's logged columns by id.
pub fn read(tx: &Transaction<'_>, table: &str, cols: &[Col], id: &str) -> Result<Option<Map<String, Value>>> {
    let names: Vec<&str> = cols.iter().map(|c| c.name).collect();
    let sql = format!("SELECT {} FROM {table} WHERE id = ?1", names.join(", "));
    Ok(tx
        .query_row(&sql, [id], |r| {
            let mut m = Map::new();
            for (i, col) in cols.iter().enumerate() {
                m.insert(col.name.to_string(), to_json(col.kind, r.get_ref(i)?));
            }
            Ok(m)
        })
        .optional()?)
}

/// Inserts a row: its logged fields plus the bookkeeping ones given.
pub fn insert(
    tx: &Transaction<'_>,
    table: &str,
    cols: &[Col],
    row: &Map<String, Value>,
    bookkeeping: &[(&str, Sql)],
) -> Result<()> {
    let mut names = Vec::new();
    let mut values = Vec::new();
    for (name, v) in bookkeeping {
        names.push(name.to_string());
        values.push(v.clone());
    }
    for col in cols {
        if let Some(v) = row.get(col.name) {
            names.push(col.name.to_string());
            values.push(to_sql(col.kind, v));
        }
    }
    let marks: Vec<String> = (1..=names.len()).map(|i| format!("?{i}")).collect();
    let sql = format!("INSERT INTO {table} ({}) VALUES ({})", names.join(", "), marks.join(", "));
    tx.execute(&sql, params_from_iter(values))?;
    Ok(())
}

/// Writes the new values of `changes` to the row, with updated_at.
pub fn apply(tx: &Transaction<'_>, table: &str, cols: &[Col], id: &str, changes: &[Change], at: &str) -> Result<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let mut sets = Vec::new();
    let mut values = Vec::new();
    for ch in changes {
        let col = cols
            .iter()
            .find(|c| c.name == ch.field)
            .unwrap_or_else(|| panic!("{table}.{} is not a logged column", ch.field));
        values.push(to_sql(col.kind, &ch.new));
        sets.push(format!("{} = ?{}", col.name, values.len()));
    }
    values.push(Sql::Text(at.to_string()));
    sets.push(format!("updated_at = ?{}", values.len()));
    values.push(Sql::Text(id.to_string()));
    let sql = format!("UPDATE {table} SET {} WHERE id = ?{}", sets.join(", "), values.len());
    tx.execute(&sql, params_from_iter(values))?;
    Ok(())
}

/// The fields that differ between `old` and `new`, in column order.
pub fn diff(cols: &[Col], old: &Map<String, Value>, new: &Map<String, Value>) -> Vec<Change> {
    cols.iter()
        .filter_map(|col| {
            let o = old.get(col.name).cloned().unwrap_or(Value::Null);
            let n = new.get(col.name).cloned().unwrap_or(Value::Null);
            (o != n).then(|| Change { field: col.name.to_string(), old: o, new: n })
        })
        .collect()
}

/// A created row's changes: every logged field that has a value.
pub fn created(cols: &[Col], row: &Map<String, Value>) -> Vec<Change> {
    diff(cols, &Map::new(), row)
}
