//! `include_pending` for `crewline mcp --team` reads from a copy
//! (docs/dev/SYNC.md, 11; plan 11.5). `false`, the default, reads the
//! confirmed copy. `true` reads the working copy when there is one: rows a
//! pending command touched carry `"pending_sync": true`, and tasks made
//! offline come back with `"key": null`, so Claude cites titles, not
//! provisional keys.
//!
//! Hook for the integration wave: ai's `CrewlineMcp::copy` calls
//! [`read_for_tool`] (or the two helpers below) for `search_tasks`,
//! `get_task`, `my_work`, `get_timeline` and `list_projects`, and drops the
//! argument before forwarding online.

use rusqlite::Connection;
use serde_json::Value;

use super::engine::TeamCopy;
use super::working::pending_entities;
use crate::error::Result;
use crate::service::query;

/// Runs a tool's read on the copy `include_pending` picks, then marks what
/// is pending in its answer.
pub fn read_for_tool(
    team: &TeamCopy,
    include_pending: bool,
    f: impl FnOnce(&Connection) -> Result<Value>,
) -> Result<Value> {
    team.read(include_pending, |c| {
        let mut v = f(c)?;
        if include_pending {
            mark_pending(&mut v, &pending_entities(c)?);
        }
        Ok(v)
    })
}

/// Adds `"pending_sync": true` to every object whose `id` names an entity a
/// pending command touched, and nulls `key` where a provisional key is set.
pub fn mark_pending(v: &mut Value, pending: &[String]) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(|x| mark_pending(x, pending)),
        Value::Object(m) => {
            if let Some(id) = m.get("id").and_then(Value::as_str) {
                let hit = pending.iter().any(|e| e.split_once(':').is_some_and(|(_, eid)| eid == id));
                if hit {
                    m.insert("pending_sync".into(), Value::Bool(true));
                }
            }
            if m.get("provisional_key").is_some_and(|p| !p.is_null()) {
                m.insert("key".into(), Value::Null);
            }
            for (_, x) in m.iter_mut() {
                mark_pending(x, pending);
            }
        }
        _ => {}
    }
}

/// `get_task` from a copy.
pub fn get_task(team: &TeamCopy, id_or_key: &str, include_pending: bool) -> Result<Value> {
    let id = id_or_key.to_string();
    read_for_tool(team, include_pending, move |c| Ok(serde_json::to_value(query::task(c, &id)?)?))
}

/// A project's tasks from a copy (`search_tasks` and `get_timeline` read
/// the same rows).
pub fn project_tasks(team: &TeamCopy, project: &str, include_pending: bool) -> Result<Value> {
    let project = project.to_string();
    read_for_tool(team, include_pending, move |c| {
        let p = query::project(c, &project)?;
        Ok(serde_json::to_value(query::tasks(c, &p.id, false)?)?)
    })
}
