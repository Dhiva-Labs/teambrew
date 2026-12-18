//! The command catalogue (docs/dev/SYNC.md, 12.1): each named command
//! runs the service-layer command that already exists. The authority runs
//! it for a push, and a working copy runs the same code for a local command,
//! previews and pushes included, so both sides agree.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::error::{Error, Result, invalid};
use crate::features::sync_s2::hooks::{Hooks, ShiftArgs};
use crate::features::team::RevertOutcome;
use crate::service::task::{self, NewTask};
use crate::service::{W, fields};

/// What a command did, besides its events.
#[derive(Clone, Debug, Default)]
pub struct Ran {
    /// Ids of tasks it created, to their numbers (only numbers above 0:
    /// a working copy's placeholders are never keys).
    pub keys: BTreeMap<String, i64>,
    /// For revert_event and revert_batch: what the revert said.
    pub revert: Option<RevertOutcome>,
}

fn parse<T: for<'de> Deserialize<'de>>(cmd: &str, args: &Value) -> Result<T> {
    serde_json::from_value(args.clone()).map_err(|e| invalid(format!("{cmd}: arguments don't parse: {e}")))
}

#[derive(Deserialize)]
struct Id {
    id: String,
}

#[derive(Deserialize)]
struct CreateTask {
    id: String,
    project_id: String,
    title: String,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdateTask {
    pub id: String,
    #[serde(default)]
    pub patch: Map<String, Value>,
    #[serde(default)]
    pub labels_add: Vec<String>,
    #[serde(default)]
    pub labels_remove: Vec<String>,
    #[serde(default)]
    pub watchers_add: Vec<String>,
    #[serde(default)]
    pub watchers_remove: Vec<String>,
}

#[derive(Deserialize)]
struct MoveTask {
    id: String,
    #[serde(flatten)]
    dates: Map<String, Value>,
}

#[derive(Deserialize)]
struct MoveTasks {
    ids: Vec<String>,
    days: i64,
}

#[derive(Deserialize)]
struct Assign {
    id: String,
    assignee_id: Option<String>,
}

#[derive(Deserialize)]
struct SetStatus {
    id: String,
    status: String,
}

#[derive(Deserialize)]
struct AddDependency {
    id: String,
    predecessor_id: String,
    successor_id: String,
    #[serde(default)]
    lag_days: i64,
}

#[derive(Deserialize)]
struct UpdateDependency {
    id: String,
    lag_days: i64,
}

#[derive(Deserialize)]
struct AddComment {
    id: String,
    task_id: String,
    body: String,
}

#[derive(Deserialize)]
struct TakeBaseline {
    id: String,
    project_id: String,
    name: String,
}

#[derive(Deserialize)]
struct RevertEvent {
    event_id: String,
}

#[derive(Deserialize)]
struct RevertBatch {
    batch_id: String,
}

#[derive(Clone, Debug, Deserialize, serde::Serialize, PartialEq)]
pub struct Step {
    pub cmd: String,
    pub args: Value,
}

#[derive(Deserialize)]
struct Undo {
    #[allow(dead_code)]
    of_client_op_id: String,
    steps: Vec<Step>,
}

/// Commands an undo may contain (12.10).
const UNDO_STEPS: &[&str] =
    &["update_task", "delete_task", "restore_task", "add_dependency", "remove_dependency", "update_dependency"];

/// `(current ∪ add) − remove`, in current order with additions appended
/// (12.7: labels and watchers are sets).
pub fn set_op(current: &Value, add: &[String], remove: &[String]) -> Value {
    let mut out: Vec<Value> = current.as_array().cloned().unwrap_or_default();
    for a in add {
        if !out.iter().any(|x| x.as_str() == Some(a)) {
            out.push(Value::String(a.clone()));
        }
    }
    out.retain(|x| !x.as_str().is_some_and(|s| remove.iter().any(|r| r == s)));
    Value::Array(out)
}

fn update_task(w: &mut W<'_>, hooks: &Hooks, a: &UpdateTask) -> Result<()> {
    let mut patch = a.patch.clone();
    if let Some(to) = patch.remove("project_id") {
        let to = to.as_str().ok_or_else(|| invalid("project_id must be text"))?;
        let now = task::load(w, &a.id)?;
        if now["project_id"].as_str() != Some(to) {
            task::move_to_project(w, &a.id, to)?;
        }
    }
    if let Some(key) = patch.remove("sort_key") {
        set_sort_key(w, &a.id, &key)?;
    }
    let mut dates = Map::new();
    for f in ["planned_start", "planned_end"] {
        if let Some(v) = patch.remove(f) {
            dates.insert(f.into(), v);
        }
    }
    let has_sets = !(a.labels_add.is_empty()
        && a.labels_remove.is_empty()
        && a.watchers_add.is_empty()
        && a.watchers_remove.is_empty());
    if has_sets {
        let now = task::load(w, &a.id)?;
        if !(a.labels_add.is_empty() && a.labels_remove.is_empty()) {
            let v = set_op(&now["labels"], &a.labels_add, &a.labels_remove);
            if v != now["labels"] {
                patch.insert("labels".into(), v);
            }
        }
        if !(a.watchers_add.is_empty() && a.watchers_remove.is_empty()) {
            let v = set_op(&now["watchers"], &a.watchers_add, &a.watchers_remove);
            if v != now["watchers"] {
                patch.insert("watchers".into(), v);
            }
        }
    }
    if !patch.is_empty() {
        task::update(w, &a.id, &patch)?;
    }
    if !dates.is_empty() {
        hooks.schedule.set_dates(w, &a.id, &dates)?;
    }
    Ok(())
}

/// A Board drop's new place (12.1: `update_task` with `sort_key`). Text-like:
/// the last write wins.
fn set_sort_key(w: &mut W<'_>, id: &str, key: &Value) -> Result<()> {
    let k = key.as_str().ok_or_else(|| invalid("sort_key must be text"))?;
    if k.is_empty() || k.len() > 64 || !k.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(invalid("sort_key is 1 to 64 letters and digits"));
    }
    let old = task::load(w, id)?;
    if !old["deleted_at"].is_null() {
        return Err(Error::Refused("Restore the task before editing it".into()));
    }
    let mut new = old.clone();
    new.insert("sort_key".into(), Value::String(k.to_string()));
    let changes = fields::diff(fields::TASK, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    let project_id = old["project_id"].as_str().unwrap_or_default().to_string();
    fields::apply(w.tx, "task", fields::TASK, id, &changes, &w.at)?;
    w.event("task", id, Some(&project_id), "updated", &changes)?;
    Ok(())
}

/// Runs one command on `w`. An `Invalid` error means its arguments don't
/// parse or break a rule; the caller decides what that means (rejected on
/// an authority, an error for the form on a working copy).
pub fn run(w: &mut W<'_>, hooks: &Hooks, cmd: &str, args: &Value) -> Result<Ran> {
    let mut ran = Ran::default();
    match cmd {
        "create_task" => {
            let a: CreateTask = parse(cmd, args)?;
            let rest: Map<String, Value> = a.rest.into_iter().filter(|(k, _)| k != "number").collect();
            let id = task::create_with_id(w, &a.project_id, &NewTask { title: a.title, rest }, Some(&a.id))?;
            let row = fields::read(w.tx, "task", fields::TASK, &id)?.ok_or(Error::NotFound("task"))?;
            if let Some(n) = row["number"].as_i64().filter(|n| *n > 0) {
                ran.keys.insert(id, n);
            }
        }
        "update_task" => update_task(w, hooks, &parse(cmd, args)?)?,
        "move_task" => {
            let a: MoveTask = parse(cmd, args)?;
            let dates: Map<String, Value> =
                a.dates.into_iter().filter(|(k, _)| k == "planned_start" || k == "planned_end").collect();
            if dates.is_empty() {
                return Err(invalid("move_task: give planned_start, planned_end or both"));
            }
            hooks.schedule.set_dates(w, &a.id, &dates)?;
        }
        "move_tasks" => {
            let a: MoveTasks = parse(cmd, args)?;
            hooks.schedule.move_tasks(w, &a.ids, a.days)?;
        }
        "shift_project" => {
            let a: ShiftArgs = parse(cmd, args)?;
            hooks.schedule.shift(w, &a)?;
        }
        "assign_task" => {
            let a: Assign = parse(cmd, args)?;
            let mut patch = Map::new();
            patch.insert("assignee_id".into(), a.assignee_id.map(Value::String).unwrap_or(Value::Null));
            task::update(w, &a.id, &patch)?;
        }
        "set_status" => {
            let a: SetStatus = parse(cmd, args)?;
            let mut patch = Map::new();
            patch.insert("status".into(), Value::String(a.status));
            task::update(w, &a.id, &patch)?;
        }
        "add_dependency" => {
            let a: AddDependency = parse(cmd, args)?;
            check_id(&a.id)?;
            hooks.schedule.add_dependency(w, &a.id, &a.predecessor_id, &a.successor_id, a.lag_days)?;
        }
        "update_dependency" => {
            let a: UpdateDependency = parse(cmd, args)?;
            hooks.schedule.update_dependency(w, &a.id, a.lag_days)?;
        }
        "remove_dependency" => {
            let a: Id = parse(cmd, args)?;
            hooks.schedule.remove_dependency(w, &a.id)?;
        }
        "add_comment" => {
            let a: AddComment = parse(cmd, args)?;
            check_id(&a.id)?;
            hooks.team.add_comment(w, &a.id, &a.task_id, &a.body)?;
        }
        "delete_task" => task::delete(w, &parse::<Id>(cmd, args)?.id)?,
        "restore_task" => task::restore(w, &parse::<Id>(cmd, args)?.id)?,
        "take_baseline" => {
            let a: TakeBaseline = parse(cmd, args)?;
            check_id(&a.id)?;
            hooks.schedule.take_baseline(w, &a.id, &a.project_id, &a.name)?;
        }
        "revert_event" => {
            let a: RevertEvent = parse(cmd, args)?;
            ran.revert = Some(hooks.team.revert(w, &a.event_id, false)?);
        }
        "revert_batch" => {
            let a: RevertBatch = parse(cmd, args)?;
            let first: String =
                w.tx.query_row(
                    "SELECT id FROM activity_event WHERE batch_id = ?1 ORDER BY seq LIMIT 1",
                    [&a.batch_id],
                    |r| r.get(0),
                )
                .map_err(|_| Error::NotFound("batch"))?;
            ran.revert = Some(hooks.team.revert(w, &first, true)?);
        }
        "undo" => {
            let a: Undo = parse(cmd, args)?;
            if a.steps.is_empty() {
                return Err(invalid("undo: nothing to undo"));
            }
            for s in &a.steps {
                if !UNDO_STEPS.contains(&s.cmd.as_str()) {
                    return Err(invalid(format!("undo: {} cannot be a step", s.cmd)));
                }
                run(w, hooks, &s.cmd, &s.args)?;
            }
        }
        other => return Err(invalid(format!("{other} is not a command this build knows"))),
    }
    Ok(ran)
}

fn check_id(id: &str) -> Result<()> {
    if id.len() != 36 || uuid::Uuid::parse_str(id).is_err() {
        return Err(invalid("an id chosen by the device is a UUID"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn set_op_keeps_order_appends_and_removes() {
        let cur = json!(["a", "b"]);
        assert_eq!(set_op(&cur, &["c".into(), "a".into()], &["b".into()]), json!(["a", "c"]));
        assert_eq!(set_op(&Value::Null, &["x".into()], &[]), json!(["x"]));
        assert_eq!(set_op(&cur, &[], &[]), cur);
    }
}
