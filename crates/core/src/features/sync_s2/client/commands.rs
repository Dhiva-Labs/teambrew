//! From the UI's writes to named commands (docs/dev/SYNC.md, 12.1 and
//! 12.2): `from_rest` is the only map, and `base_for` builds what each
//! command saw, from the copy the view serves.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};

use crate::clock;
use crate::error::{Result, invalid};
use crate::features::sync_s2::authority::holds::read_row;
use crate::features::sync_s2::hooks::{Schedule, ShiftArgs};
use crate::features::sync_s2::protocol::{self, Command, GUARDED_DEPENDENCY_FIELDS, GUARDED_TASK_FIELDS};
use crate::service::{fields, sortkey};

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

fn task_entity(id: &str) -> String {
    protocol::entity("task", id)
}

/// The values the copy has for `fields` of one row.
fn seen(c: &Connection, entity: &str, want: &[&str]) -> Result<Option<Map<String, Value>>> {
    let row = match protocol::split_entity(entity) {
        Some(("task", id)) => read_row(c, "task", fields::TASK, id)?,
        Some(("dependency", id)) => read_row(c, "dependency", fields::DEPENDENCY, id)?,
        Some(("dependency_pair", pair)) => {
            let Some((p, s)) = pair.split_once(':') else { return Ok(None) };
            let n: i64 = c.query_row(
                "SELECT count(*) FROM dependency WHERE predecessor_id = ?1 AND successor_id = ?2 AND deleted_at IS NULL",
                [p, s],
                |r| r.get(0),
            )?;
            let mut m = Map::new();
            m.insert("exists".into(), Value::Bool(n > 0));
            Some(m)
        }
        _ => None,
    };
    Ok(row.map(|r| want.iter().map(|f| (f.to_string(), r.get(*f).cloned().unwrap_or(Value::Null))).collect()))
}

fn add(base: &mut BTreeMap<String, Map<String, Value>>, c: &Connection, entity: String, want: &[&str]) -> Result<()> {
    if let Some(m) = seen(c, &entity, want)? {
        base.entry(entity).or_default().extend(m);
    }
    Ok(())
}

/// `base` for a command, read on `c` (12.1's "base holds" column).
pub fn base_for(
    c: &Connection,
    schedule: &dyn Schedule,
    cmd: &Command,
) -> Result<BTreeMap<String, Map<String, Value>>> {
    let a = &cmd.args;
    let mut base = BTreeMap::new();
    let id = s(a, "id").unwrap_or_default();
    match cmd.cmd.as_str() {
        "create_task" => {
            if let Some(p) = s(a, "parent_id") {
                add(&mut base, c, task_entity(&p), &["deleted_at"])?;
            }
        }
        "update_task" => {
            let mut want: Vec<&str> = a
                .get("patch")
                .and_then(Value::as_object)
                .map(|p| p.keys().filter_map(|k| GUARDED_TASK_FIELDS.iter().find(|g| *g == k).copied()).collect())
                .unwrap_or_default();
            if !want.contains(&"deleted_at") {
                want.push("deleted_at");
            }
            add(&mut base, c, task_entity(&id), &want)?;
        }
        "move_task" => add(&mut base, c, task_entity(&id), &["planned_start", "planned_end", "deleted_at"])?,
        "move_tasks" => {
            for t in a["ids"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                add(&mut base, c, task_entity(t), &["planned_start", "planned_end", "deleted_at"])?;
            }
        }
        "shift_project" => {
            let input: ShiftArgs = serde_json::from_value(a.clone()).map_err(|e| invalid(e.to_string()))?;
            for t in schedule.shift_selection(c, &input)? {
                add(&mut base, c, task_entity(&t), &["planned_start", "planned_end", "deleted_at"])?;
            }
        }
        "assign_task" => add(&mut base, c, task_entity(&id), &["assignee_id", "deleted_at"])?,
        "set_status" => add(&mut base, c, task_entity(&id), &["status", "deleted_at"])?,
        "add_dependency" => {
            let (p, su) = (s(a, "predecessor_id").unwrap_or_default(), s(a, "successor_id").unwrap_or_default());
            add(&mut base, c, format!("dependency_pair:{p}:{su}"), &["exists"])?;
            add(&mut base, c, task_entity(&p), &["deleted_at"])?;
            add(&mut base, c, task_entity(&su), &["deleted_at"])?;
        }
        "update_dependency" | "remove_dependency" => {
            add(&mut base, c, protocol::entity("dependency", &id), GUARDED_DEPENDENCY_FIELDS)?
        }
        "add_comment" => add(&mut base, c, task_entity(&s(a, "task_id").unwrap_or_default()), &["deleted_at"])?,
        "delete_task" => add(&mut base, c, task_entity(&id), GUARDED_TASK_FIELDS)?,
        "restore_task" => add(&mut base, c, task_entity(&id), &["deleted_at"])?,
        "revert_event" | "revert_batch" => {
            // The event's new values: what the revert expects to find.
            let sql = if cmd.cmd == "revert_event" {
                "SELECT entity_type, entity_id, changes FROM activity_event WHERE id = ?1"
            } else {
                "SELECT entity_type, entity_id, changes FROM activity_event WHERE batch_id = ?1 ORDER BY seq"
            };
            let key = s(a, "event_id").or_else(|| s(a, "batch_id")).unwrap_or_default();
            let mut stmt = c.prepare(sql)?;
            let rows: Vec<(String, String, String)> =
                stmt.query_map([&key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
            for (et, eid, changes) in rows {
                if et != "task" && et != "dependency" {
                    continue;
                }
                let ch: Value = serde_json::from_str(&changes).unwrap_or(Value::Null);
                let m = base.entry(protocol::entity(&et, &eid)).or_default();
                for c in ch.as_array().into_iter().flatten() {
                    if let Some(f) = c["field"].as_str() {
                        m.insert(f.to_string(), c["new"].clone());
                    }
                }
            }
        }
        // take_baseline guards nothing; undo carries its own base (12.10).
        _ => {}
    }
    Ok(base)
}

/// Whether the confirmed copy keeps S1's `row_seq` column.
fn has_row_seq(c: &Connection) -> bool {
    c.query_row("SELECT 1 FROM pragma_table_info('task') WHERE name = 'row_seq'", [], |_| Ok(()))
        .optional()
        .ok()
        .flatten()
        .is_some()
}

/// The confirmed copy's row_seq for each base key; 0 for something made
/// offline. Read from S1's `row_seq` column where the copy has it, else
/// from the newest confirmed event naming the row (the same number).
pub fn seen_row_seq(
    confirmed: &Connection,
    base: &BTreeMap<String, Map<String, Value>>,
) -> Result<BTreeMap<String, i64>> {
    let with_column = has_row_seq(confirmed);
    let mut out = BTreeMap::new();
    for entity in base.keys() {
        let (kind, id) = match protocol::split_entity(entity) {
            Some(("dependency_pair", pair)) => {
                let Some((p, su)) = pair.split_once(':') else { continue };
                let id: Option<String> = confirmed
                    .query_row(
                        "SELECT id FROM dependency WHERE predecessor_id = ?1 AND successor_id = ?2",
                        [p, su],
                        |r| r.get(0),
                    )
                    .optional()?;
                ("dependency", id.unwrap_or_default())
            }
            Some((k, id)) => (k, id.to_string()),
            None => continue,
        };
        let n: Option<i64> = if id.is_empty() || !matches!(kind, "task" | "dependency") {
            None
        } else if with_column {
            confirmed.query_row(&format!("SELECT row_seq FROM {kind} WHERE id = ?1"), [&id], |r| r.get(0)).optional()?
        } else {
            confirmed.query_row(
                "SELECT max(seq) FROM activity_event WHERE entity_type = ?1 AND entity_id = ?2",
                [kind, id.as_str()],
                |r| r.get(0),
            )?
        };
        out.insert(entity.clone(), n.unwrap_or(0));
    }
    Ok(out)
}

/// The panel's line for a command: "Move WEB-42 to 12 Jan".
pub fn summary(c: &Connection, cmd: &Command) -> String {
    let a = &cmd.args;
    let name = |id: Option<String>| -> String {
        let id = id.unwrap_or_default();
        c.query_row(
            "SELECT CASE WHEN t.number > 0 THEN p.key || '-' || t.number ELSE t.title END
             FROM task t JOIN project p ON p.id = t.project_id WHERE t.id = ?1",
            [&id],
            |r| r.get::<_, String>(0),
        )
        .unwrap_or_else(|_| "a task".into())
    };
    let date = |v: &Value| {
        v.as_str()
            .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
            .map(|d| d.format("%-d %b").to_string())
            .unwrap_or_else(|| "no date".into())
    };
    match cmd.cmd.as_str() {
        "create_task" => format!("Create \u{201c}{}\u{201d}", s(a, "title").unwrap_or_default()),
        "move_task" => format!("Move {} to {}", name(s(a, "id")), date(a.get("planned_start").unwrap_or(&Value::Null))),
        "update_task" => match a.get("patch").and_then(|p| p.get("planned_start")) {
            Some(d) => format!("Move {} to {}", name(s(a, "id")), date(d)),
            None => format!("Edit {}", name(s(a, "id"))),
        },
        "move_tasks" => format!("Move {} tasks by {} days", a["ids"].as_array().map_or(0, Vec::len), a["days"]),
        "shift_project" => format!("Shift the project by {} days", a["days"]),
        "assign_task" => format!("Assign {}", name(s(a, "id"))),
        "set_status" => format!("Set {} to {}", name(s(a, "id")), s(a, "status").unwrap_or_default()),
        "add_dependency" => format!("Link {} before {}", name(s(a, "predecessor_id")), name(s(a, "successor_id"))),
        "update_dependency" => "Change a link's lag".into(),
        "remove_dependency" => "Remove a link".into(),
        "add_comment" => format!("Comment on {}", name(s(a, "task_id"))),
        "delete_task" => format!("Delete {}", name(s(a, "id"))),
        "restore_task" => format!("Restore {}", name(s(a, "id"))),
        "take_baseline" => format!("Take baseline \u{201c}{}\u{201d}", s(a, "name").unwrap_or_default()),
        "revert_event" => "Revert a change".into(),
        "revert_batch" => "Revert a batch of changes".into(),
        "undo" => "Undo".into(),
        other => other.to_string(),
    }
}

/// Whole `labels` or `watchers` arrays become additions and removals
/// against the copy's current value (12.2).
pub fn to_set_ops(current: &Value, wanted: &Value) -> (Vec<String>, Vec<String>) {
    let cur: Vec<String> =
        current.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    let want: Vec<String> =
        wanted.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    let add = want.iter().filter(|w| !cur.contains(w)).cloned().collect();
    let remove = cur.iter().filter(|c| !want.contains(c)).cloned().collect();
    (add, remove)
}

fn segs(path: &str) -> Vec<&str> {
    path.trim_end_matches('/').split('/').skip(1).collect()
}

/// A task by id or key, on the copy.
fn task_id(c: &Connection, id_or_key: &str) -> Result<String> {
    Ok(crate::service::query::task(c, id_or_key)?.id)
}

/// The UI's write as a named command, or None when it has no offline form
/// (409 `not_in_offline_copy`, 12.2). `actor` is the copy's person.
pub fn from_rest(method: &str, path: &str, body: &Value, c: &Connection, actor: &str) -> Result<Option<Command>> {
    let p = segs(path);
    let cmd = |name: &str, args: Value| Some(Command::new(name, args));
    let out = match (method, p.as_slice()) {
        ("POST", ["api", "projects", pid, "tasks"]) => {
            let project = crate::service::query::project(c, pid)?;
            let mut args = body.as_object().cloned().ok_or_else(|| invalid("the body must be an object"))?;
            args.insert("id".into(), Value::String(clock::new_id()));
            args.insert("project_id".into(), Value::String(project.id));
            if !args.contains_key("title") {
                return Err(invalid("A task needs a title"));
            }
            cmd("create_task", Value::Object(args))
        }
        ("PATCH", ["api", "tasks", id]) => {
            let id = task_id(c, id)?;
            let patch = body.as_object().cloned().ok_or_else(|| invalid("the body must be an object"))?;
            let only = |k: &str| patch.len() == 1 && patch.contains_key(k);
            if only("assignee_id") {
                cmd("assign_task", json!({"id": id, "assignee_id": patch["assignee_id"]}))
            } else if only("status") {
                cmd("set_status", json!({"id": id, "status": patch["status"]}))
            } else {
                let now = read_row(c, "task", fields::TASK, &id)?.unwrap_or_default();
                let mut args = json!({"id": id});
                let mut rest = Map::new();
                for (k, v) in patch {
                    if k == "labels" || k == "watchers" {
                        let (add, remove) = to_set_ops(now.get(&k).unwrap_or(&Value::Null), &v);
                        args[format!("{k}_add")] = json!(add);
                        args[format!("{k}_remove")] = json!(remove);
                    } else {
                        rest.insert(k, v);
                    }
                }
                args["patch"] = Value::Object(rest);
                cmd("update_task", args)
            }
        }
        ("POST", ["api", "tasks", id, "move"]) => {
            let id = task_id(c, id)?;
            let to = s(body, "project_id").ok_or_else(|| invalid("project_id is needed"))?;
            let to = crate::service::query::project(c, &to)?.id;
            cmd("update_task", json!({"id": id, "patch": {"project_id": to}}))
        }
        ("DELETE", ["api", "tasks", id]) => cmd("delete_task", json!({"id": task_id(c, id)?})),
        ("POST", ["api", "tasks", id, "restore"]) => cmd("restore_task", json!({"id": task_id(c, id)?})),
        ("POST", ["api", "schedule", "tasks", id, "dates"]) => {
            let mut args = body.as_object().cloned().unwrap_or_default();
            args.retain(|k, _| k == "planned_start" || k == "planned_end");
            args.insert("id".into(), Value::String(task_id(c, id)?));
            cmd("move_task", Value::Object(args))
        }
        ("POST", ["api", "schedule", "projects", pid, "shift"]) => {
            let mut args = body.as_object().cloned().unwrap_or_default();
            args.remove("expect");
            args.insert("project_id".into(), Value::String(crate::service::query::project(c, pid)?.id));
            cmd("shift_project", Value::Object(args))
        }
        ("POST", ["api", "schedule", "dependencies"]) => cmd(
            "add_dependency",
            json!({"id": clock::new_id(), "predecessor_id": body["predecessor_id"], "successor_id": body["successor_id"],
                   "lag_days": body.get("lag_days").cloned().unwrap_or(json!(0))}),
        ),
        ("PATCH", ["api", "schedule", "dependencies", id]) => {
            cmd("update_dependency", json!({"id": id, "lag_days": body["lag_days"]}))
        }
        ("DELETE", ["api", "schedule", "dependencies", id]) => cmd("remove_dependency", json!({"id": id})),
        ("POST", ["api", "schedule", "projects", pid, "baselines"]) => cmd(
            "take_baseline",
            json!({"id": clock::new_id(), "project_id": crate::service::query::project(c, pid)?.id, "name": body["name"]}),
        ),
        ("POST", ["api", "tasks", id, "comments"]) => {
            cmd("add_comment", json!({"id": clock::new_id(), "task_id": task_id(c, id)?, "body": body["body"]}))
        }
        ("POST", ["api", "tasks", id, "watchers"]) => {
            let who = s(body, "user_id").unwrap_or_else(|| actor.to_string());
            let on = body["watching"].as_bool().ok_or_else(|| invalid("watching is true or false"))?;
            let key = if on { "watchers_add" } else { "watchers_remove" };
            let mut args = json!({"id": task_id(c, id)?, "patch": {}});
            args[key] = json!([who]);
            cmd("update_task", args)
        }
        ("POST", ["api", "team", "board", id, "place"]) => {
            let id = task_id(c, id)?;
            let key_of = |k: &str| -> Result<Option<String>> {
                match s(body, k) {
                    Some(t) => Ok(read_row(c, "task", fields::TASK, &task_id(c, &t)?)?
                        .and_then(|r| r["sort_key"].as_str().map(str::to_string))),
                    None => Ok(None),
                }
            };
            let mut patch = Map::new();
            if let Some(st) = s(body, "status") {
                patch.insert("status".into(), Value::String(st));
            }
            let (after, before) = (key_of("after")?, key_of("before")?);
            if after.is_some() || before.is_some() {
                patch.insert("sort_key".into(), Value::String(sortkey::between(after.as_deref(), before.as_deref())));
            }
            cmd("update_task", json!({"id": id, "patch": patch}))
        }
        ("POST", ["api", "events", event_id, "revert"]) => {
            if body["batch"].as_bool().unwrap_or(false) {
                let batch: Option<String> = c
                    .query_row("SELECT batch_id FROM activity_event WHERE id = ?1", [event_id], |r| r.get(0))
                    .optional()?
                    .flatten();
                cmd("revert_batch", json!({"batch_id": batch.ok_or_else(|| invalid("no such change"))?}))
            } else {
                cmd("revert_event", json!({"event_id": event_id}))
            }
        }
        _ => None,
    };
    Ok(out)
}
