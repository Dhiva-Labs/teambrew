//! The schedule slice's writes: task dates with their dependency pushes,
//! shifts, dependencies, baselines, holidays and the working week. Every
//! write goes through `W` (one command, one batch) and logs its old and new
//! values (plan, section 5). This is the only file of the slice that writes.

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::engine::{self, MAX_LAG, MAX_SHIFT, MIN_LAG, Move};
use super::query;
use crate::clock;
use crate::error::{Error, Result, invalid};
use crate::service::{Change, W, fields, task};

fn require_workspace(w: &W<'_>) -> Result<()> {
    if w.workspace_id.is_empty() {
        return Err(Error::Refused("set up the workspace first".into()));
    }
    Ok(())
}

/// Where a command's batch starts, for the one-step undo
/// (`POST /api/events/{event_id}/revert` with `{"batch": true}`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BatchRef {
    pub batch_id: String,
    /// The first event of the batch: its id and seq. None if nothing changed.
    pub event_id: Option<String>,
    pub event_seq: Option<i64>,
}

fn batch_ref(w: &W<'_>) -> Result<BatchRef> {
    let first = w.events.first().copied();
    let event_id = match first {
        Some(seq) => {
            w.tx.query_row("SELECT id FROM activity_event WHERE seq = ?1", [seq], |r| r.get::<_, String>(0))
                .optional()?
        }
        None => None,
    };
    Ok(BatchRef { batch_id: w.batch_id.clone(), event_id, event_seq: first })
}

/// Refuses moves whose new dates are not plain YYYY-MM-DD dates: a shift
/// or push past 9999-12-31 (or before year 0) would store a date that every
/// other reader treats as invalid. Previews refuse the same way.
pub(crate) fn check_moves(moves: &[Move]) -> Result<()> {
    let bad = moves
        .iter()
        .flat_map(|m| [m.new_start.as_deref(), m.new_end.as_deref()])
        .flatten()
        .find(|s| !clock::is_date(s));
    match bad {
        Some(s) if s.starts_with('-') => {
            Err(invalid("That would move a task before 0000-01-01, the first date a plan can hold"))
        }
        Some(_) => Err(invalid("That would move a task past 9999-12-31, the last date a plan can hold")),
        None => Ok(()),
    }
}

/// Writes one task's new planned dates, as one "updated" event.
fn write_dates(w: &mut W<'_>, m: &Move) -> Result<()> {
    let old = fields::read(w.tx, "task", fields::TASK, &m.id)?.ok_or(Error::NotFound("task"))?;
    if !old["deleted_at"].is_null() {
        return Ok(());
    }
    let mut new = old.clone();
    let as_value = |v: &Option<String>| v.clone().map(Value::String).unwrap_or(Value::Null);
    new.insert("planned_start".into(), as_value(&m.new_start));
    new.insert("planned_end".into(), as_value(&m.new_end));
    let changes = fields::diff(fields::TASK, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    let project_id = old["project_id"].as_str().unwrap_or_default().to_string();
    fields::apply(w.tx, "task", fields::TASK, &m.id, &changes, &w.at)?;
    w.event("task", &m.id, Some(&project_id), "updated", &changes)?;
    Ok(())
}

fn write_moves(w: &mut W<'_>, moves: &[Move]) -> Result<()> {
    check_moves(moves)?;
    for m in moves {
        write_dates(w, m)?;
    }
    Ok(())
}

/// The push engine (contract, docs/dev/SLICES.md): after `task_id`'s
/// planned dates changed in this command, moves its successors (and
/// theirs) wherever their project has auto-schedule on, each written once
/// in this command's batch. Returns the ids it moved.
pub fn push_from(w: &mut W<'_>, task_id: &str) -> Result<Vec<String>> {
    push(w, task_id, false)
}

/// If the current actor is a guest, returns the set of projects they are a
/// live member of; otherwise `None` (members/admins/system see all projects).
fn guest_projects(w: &W<'_>) -> Result<Option<std::collections::HashSet<String>>> {
    let Some(uid) = w.actor_id.as_deref() else { return Ok(None) };
    let role: Option<String> = w.tx.query_row("SELECT role FROM user WHERE id = ?1", [uid], |r| r.get(0)).optional()?;
    if role.as_deref() != Some("guest") {
        return Ok(None);
    }
    let mut stmt = w.tx.prepare("SELECT project_id FROM membership WHERE user_id = ?1 AND deleted_at IS NULL")?;
    let set = stmt.query_map([uid], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(Some(set))
}

/// Drops any pushed move whose task lives in a project a guest actor cannot
/// see, so a guest editor's drag never mutates hidden projects.
fn filter_moves_for_actor(w: &W<'_>, moves: Vec<Move>) -> Result<Vec<Move>> {
    let Some(allowed) = guest_projects(w)? else { return Ok(moves) };
    let mut out = Vec::with_capacity(moves.len());
    for m in moves {
        let pid: Option<String> =
            w.tx.query_row("SELECT project_id FROM task WHERE id = ?1", [&m.id], |r| r.get(0)).optional()?;
        if pid.is_some_and(|p| allowed.contains(&p)) {
            out.push(m);
        }
    }
    Ok(out)
}

fn push(w: &mut W<'_>, task_id: &str, force: bool) -> Result<Vec<String>> {
    let (cal, mut plan) = query::load_plan(w.tx)?;
    plan.push(&cal, &[task_id.to_string()], force);
    let moves = filter_moves_for_actor(w, plan.moves())?;
    write_moves(w, &moves)?;
    Ok(moves.into_iter().map(|m| m.id).collect())
}

/// What a date change did: the task, every task pushed after it, and the
/// batch to undo.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MoveOutcome {
    /// Every task whose dates changed, the moved one first.
    pub moved: Vec<Move>,
    #[serde(flatten)]
    pub batch: BatchRef,
}

/// A date change's patch: planned_start, planned_end or both, nothing else.
pub(crate) fn only_dates(patch: &Map<String, Value>) -> Result<Map<String, Value>> {
    let mut only = Map::new();
    for (k, v) in patch {
        if k != "planned_start" && k != "planned_end" {
            return Err(invalid(format!("{k} cannot be changed here")));
        }
        only.insert(k.clone(), v.clone());
    }
    if only.is_empty() {
        return Err(invalid("Give planned_start, planned_end or both"));
    }
    Ok(only)
}

/// New planned dates for one task (a drag, a stretch, a keyboard shift or
/// a calendar drop), and the pushes that follow, as one batch.
/// `query::preview_dates` with the same patch shows these moves beforehand.
pub fn set_dates(w: &mut W<'_>, task_id: &str, patch: &Map<String, Value>) -> Result<MoveOutcome> {
    require_workspace(w)?;
    let only = only_dates(patch)?;
    let before = fields::read(w.tx, "task", fields::TASK, task_id)?.ok_or(Error::NotFound("task"))?;
    task::update(w, task_id, &only)?;
    let after = fields::read(w.tx, "task", fields::TASK, task_id)?.ok_or(Error::NotFound("task"))?;
    let mut moved = Vec::new();
    if before["planned_start"] != after["planned_start"] || before["planned_end"] != after["planned_end"] {
        moved.push(Move {
            id: task_id.to_string(),
            old_start: before["planned_start"].as_str().map(str::to_string),
            old_end: before["planned_end"].as_str().map(str::to_string),
            new_start: after["planned_start"].as_str().map(str::to_string),
            new_end: after["planned_end"].as_str().map(str::to_string),
            pushed: false,
        });
        let (cal, mut plan) = query::load_plan(w.tx)?;
        plan.push(&cal, &[task_id.to_string()], false);
        let pushes = filter_moves_for_actor(w, plan.moves())?;
        write_moves(w, &pushes)?;
        moved.extend(pushes);
    }
    Ok(MoveOutcome { moved, batch: batch_ref(w)? })
}

/// "Push the tasks after it": resolves the red flags after one task by
/// pushing its successors, even with auto-schedule off.
pub fn push_after(w: &mut W<'_>, task_id: &str) -> Result<MoveOutcome> {
    require_workspace(w)?;
    let t = fields::read(w.tx, "task", fields::TASK, task_id)?.ok_or(Error::NotFound("task"))?;
    if !t["deleted_at"].is_null() {
        return Err(Error::Refused("Restore the task first".into()));
    }
    let (cal, mut plan) = query::load_plan(w.tx)?;
    plan.push(&cal, &[task_id.to_string()], true);
    let moves = filter_moves_for_actor(w, plan.moves())?;
    write_moves(w, &moves)?;
    Ok(MoveOutcome { moved: moves, batch: batch_ref(w)? })
}

/// Which of a project's tasks a shift moves.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ShiftInput {
    /// Working days; negative moves earlier.
    pub days: i64,
    /// Only tasks starting (or, with no start, ending) on or after this date.
    #[serde(default)]
    pub from: Option<String>,
    /// Only tasks assigned to this person; "none" for unassigned ones.
    #[serde(default)]
    pub assignee_id: Option<String>,
    /// Only tasks with this label.
    #[serde(default)]
    pub label_id: Option<String>,
    /// Finished tasks too (off by default: they keep their dates).
    #[serde(default)]
    pub include_done: bool,
    /// The list the preview showed. When given, the shift is refused if the
    /// plan now moves other tasks or to other dates (something changed in
    /// between), so what applies is what the user saw.
    #[serde(default)]
    pub expect: Option<Vec<ExpectedMove>>,
}

/// One row of a previewed shift: a task and where it would land.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ExpectedMove {
    pub id: String,
    #[serde(default)]
    pub new_start: Option<String>,
    #[serde(default)]
    pub new_end: Option<String>,
}

/// A shift's result or preview: every task it moves, pushes included.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ShiftOutcome {
    pub moved: Vec<query::MoveView>,
    /// Tasks the filter picked.
    pub shifted: usize,
    /// Tasks moved by dependencies.
    pub pushed: usize,
    /// Red flags there would be (or are) afterwards in this project.
    pub conflicts_after: usize,
    pub auto_schedule: bool,
    #[serde(flatten)]
    pub batch: BatchRef,
}

pub(crate) fn check_shift(input: &ShiftInput) -> Result<()> {
    if input.days == 0 {
        return Err(invalid("Shift by at least one working day"));
    }
    if input.days.abs() > MAX_SHIFT {
        return Err(invalid(format!("Shift by at most {MAX_SHIFT} working days")));
    }
    if let Some(f) = &input.from
        && !f.is_empty()
        && !clock::is_date(f)
    {
        return Err(invalid("from must be a date, YYYY-MM-DD"));
    }
    Ok(())
}

/// Shifts a project's open tasks (or a filtered set) by N working days,
/// with the pushes that follow, as one batch with one undo. With `expect`,
/// refuses (and writes nothing) when the plan no longer matches the preview.
pub fn shift(w: &mut W<'_>, project_id: &str, input: &ShiftInput) -> Result<ShiftOutcome> {
    require_workspace(w)?;
    let mut out = query::plan_shift(w.tx, project_id, input)?;
    if let Some(expect) = &input.expect {
        let mut want = expect.clone();
        want.sort();
        let mut have: Vec<ExpectedMove> = out
            .moved
            .iter()
            .map(|m| ExpectedMove { id: m.id.clone(), new_start: m.new_start.clone(), new_end: m.new_end.clone() })
            .collect();
        have.sort();
        if want != have {
            return Err(Error::Conflict(
                "The plan changed since the preview: tasks, links or holidays were edited. Check the new preview."
                    .into(),
            ));
        }
    }
    if let Some(allowed) = guest_projects(w)? {
        out.moved.retain(|m| {
            w.tx.query_row("SELECT project_id FROM task WHERE id = ?1", [&m.id], |r| r.get::<_, String>(0))
                .optional()
                .ok()
                .flatten()
                .is_some_and(|p| allowed.contains(&p))
        });
    }
    let moves: Vec<Move> = out.moved.iter().map(|m| m.to_move()).collect();
    write_moves(w, &moves)?;
    out.batch = batch_ref(w)?;
    Ok(out)
}

fn live_task(w: &W<'_>, id: &str) -> Result<Map<String, Value>> {
    let t = fields::read(w.tx, "task", fields::TASK, id)?.ok_or(Error::NotFound("task"))?;
    if !t["deleted_at"].is_null() {
        return Err(Error::Refused("That task is deleted".into()));
    }
    Ok(t)
}

fn check_lag(v: &Value) -> Result<i64> {
    match v.as_i64() {
        Some(n) if (MIN_LAG..=MAX_LAG).contains(&n) => Ok(n),
        _ => Err(invalid(format!("Lag is a whole number of working days, {MIN_LAG} to {MAX_LAG}"))),
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct NewDependency {
    pub predecessor_id: String,
    pub successor_id: String,
    #[serde(default)]
    pub lag_days: Option<Value>,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
}

/// What adding a dependency did.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DependencyOutcome {
    pub id: String,
    /// Tasks the new link pushed (auto-schedule on).
    pub moved: Vec<Move>,
    #[serde(flatten)]
    pub batch: BatchRef,
}

/// Moves a set of tasks by `days` working days, with the pushes that follow,
/// in the caller's command.
pub fn move_tasks(w: &mut W<'_>, ids: &[String], days: i64) -> Result<MoveOutcome> {
    require_workspace(w)?;
    if days == 0 {
        return Err(invalid("Move by at least one working day"));
    }
    if days.abs() > MAX_SHIFT {
        return Err(invalid(format!("Move by at most {MAX_SHIFT} working days")));
    }
    let (cal, mut plan) = query::load_plan(w.tx)?;
    plan.shift(&cal, ids, days);
    plan.push(&cal, ids, false);
    let moves = filter_moves_for_actor(w, plan.moves())?;
    write_moves(w, &moves)?;
    Ok(MoveOutcome { moved: moves, batch: batch_ref(w)? })
}

/// Links two tasks, finish-to-start: the successor starts after the
/// predecessor ends, plus the lag. Refuses loops. With auto-schedule on, a
/// successor that now starts too early is pushed in the same batch.
pub fn add_dependency(w: &mut W<'_>, input: &NewDependency) -> Result<DependencyOutcome> {
    add_dependency_with_id(w, None, input)
}

/// Like [`add_dependency`], using a device-chosen id when creating a new row
/// (for S2 offline edits).
pub fn add_dependency_with_id(
    w: &mut W<'_>,
    chosen_id: Option<&str>,
    input: &NewDependency,
) -> Result<DependencyOutcome> {
    require_workspace(w)?;
    if input.kind.as_deref().is_some_and(|k| k != "fs") {
        return Err(invalid("Only finish-to-start dependencies are supported"));
    }
    let lag = match &input.lag_days {
        None | Some(Value::Null) => 0,
        Some(v) => check_lag(v)?,
    };
    live_task(w, &input.predecessor_id)?;
    let succ = live_task(w, &input.successor_id)?;
    if input.predecessor_id == input.successor_id {
        return Err(invalid("A task cannot wait for itself"));
    }
    let deps = query::live_deps(w.tx)?;
    if deps.iter().any(|d| d.pred == input.predecessor_id && d.succ == input.successor_id) {
        return Err(Error::Conflict("Those tasks are already linked".into()));
    }
    if engine::would_cycle(&deps, &input.predecessor_id, &input.successor_id) {
        return Err(invalid("That link would make a loop: the first task already waits for the second"));
    }
    let project_id = succ["project_id"].as_str().unwrap_or_default().to_string();
    let row: Map<String, Value> = json!({
        "project_id": project_id,
        "predecessor_id": input.predecessor_id,
        "successor_id": input.successor_id,
        "type": "fs",
        "lag_days": lag,
    })
    .as_object()
    .cloned()
    .expect("object");
    // The pair is unique: a link removed before comes back as the same row.
    let existing: Option<String> =
        w.tx.query_row(
            "SELECT id FROM dependency WHERE predecessor_id = ?1 AND successor_id = ?2",
            [&input.predecessor_id, &input.successor_id],
            |r| r.get(0),
        )
        .optional()?;
    let id = match existing {
        Some(id) => {
            let old =
                fields::read(w.tx, "dependency", fields::DEPENDENCY, &id)?.ok_or(Error::NotFound("dependency"))?;
            let mut new = old.clone();
            for (k, v) in &row {
                new.insert(k.clone(), v.clone());
            }
            new.insert("deleted_at".into(), Value::Null);
            let changes = fields::diff(fields::DEPENDENCY, &old, &new);
            fields::apply(w.tx, "dependency", fields::DEPENDENCY, &id, &changes, &w.at)?;
            w.event("dependency", &id, Some(&project_id), "restored", &changes)?;
            id
        }
        None => {
            let id = chosen_id.map(str::to_string).unwrap_or_else(clock::new_id);
            fields::insert(
                w.tx,
                "dependency",
                fields::DEPENDENCY,
                &row,
                &[
                    ("id", id.clone().into()),
                    ("workspace_id", w.workspace_id.clone().into()),
                    ("created_at", w.at.clone().into()),
                    ("updated_at", w.at.clone().into()),
                ],
            )?;
            w.event("dependency", &id, Some(&project_id), "created", &fields::created(fields::DEPENDENCY, &row))?;
            id
        }
    };
    let (cal, mut plan) = query::load_plan(w.tx)?;
    plan.push(&cal, std::slice::from_ref(&input.predecessor_id), false);
    let moves = filter_moves_for_actor(w, plan.moves())?;
    write_moves(w, &moves)?;
    Ok(DependencyOutcome { id, moved: moves, batch: batch_ref(w)? })
}

fn load_dependency(w: &W<'_>, id: &str) -> Result<Map<String, Value>> {
    let d = fields::read(w.tx, "dependency", fields::DEPENDENCY, id)?.ok_or(Error::NotFound("dependency"))?;
    if !d["deleted_at"].is_null() {
        return Err(Error::Refused("That dependency was removed".into()));
    }
    Ok(d)
}

/// The project a dependency's events go under: its successor's project as
/// it is now. Moving a task to another project does not touch the stored
/// `project_id`, so a change to the link also brings that column up to date.
fn successor_project(w: &W<'_>, dep: &Map<String, Value>) -> Result<String> {
    let succ = dep["successor_id"].as_str().unwrap_or_default();
    let now: Option<String> =
        w.tx.query_row("SELECT project_id FROM task WHERE id = ?1", [succ], |r| r.get(0)).optional()?;
    Ok(now.unwrap_or_else(|| dep["project_id"].as_str().unwrap_or_default().to_string()))
}

/// Changes a dependency's lag; with auto-schedule on, a longer lag pushes.
pub fn update_dependency(w: &mut W<'_>, id: &str, patch: &Map<String, Value>) -> Result<DependencyOutcome> {
    require_workspace(w)?;
    let old = load_dependency(w, id)?;
    let mut new = old.clone();
    for (k, v) in patch {
        match k.as_str() {
            "lag_days" => {
                new.insert(k.clone(), Value::from(check_lag(v)?));
            }
            other => return Err(invalid(format!("{other} cannot be changed here"))),
        }
    }
    let mut moves = Vec::new();
    if !fields::diff(fields::DEPENDENCY, &old, &new).is_empty() {
        let project_id = successor_project(w, &old)?;
        new.insert("project_id".into(), Value::String(project_id.clone()));
        let changes = fields::diff(fields::DEPENDENCY, &old, &new);
        fields::apply(w.tx, "dependency", fields::DEPENDENCY, id, &changes, &w.at)?;
        w.event("dependency", id, Some(&project_id), "updated", &changes)?;
        let pred = old["predecessor_id"].as_str().unwrap_or_default().to_string();
        let (cal, mut plan) = query::load_plan(w.tx)?;
        plan.push(&cal, &[pred], false);
        moves = filter_moves_for_actor(w, plan.moves())?;
        write_moves(w, &moves)?;
    }
    Ok(DependencyOutcome { id: id.to_string(), moved: moves, batch: batch_ref(w)? })
}

/// Removes a dependency (soft: the row stays, with deleted_at).
pub fn remove_dependency(w: &mut W<'_>, id: &str) -> Result<()> {
    require_workspace(w)?;
    let old = load_dependency(w, id)?;
    let project_id = successor_project(w, &old)?;
    let mut new = old.clone();
    new.insert("deleted_at".into(), Value::String(w.at.clone()));
    new.insert("project_id".into(), Value::String(project_id.clone()));
    let changes = fields::diff(fields::DEPENDENCY, &old, &new);
    fields::apply(w.tx, "dependency", fields::DEPENDENCY, id, &changes, &w.at)?;
    w.event("dependency", id, Some(&project_id), "deleted", &changes)?;
    Ok(())
}

fn clean_name(s: &str, what: &str, max: usize) -> Result<String> {
    let t = s.trim();
    if t.is_empty() {
        return Err(invalid(format!("{what} is required")));
    }
    if t.chars().count() > max {
        return Err(invalid(format!("{what} is at most {max} characters")));
    }
    if t.chars().any(char::is_control) {
        return Err(invalid(format!("{what} has control characters")));
    }
    Ok(t.to_string())
}

#[derive(Clone, Debug, Deserialize)]
pub struct NewBaseline {
    pub name: String,
}

/// Saves a copy of every live task's planned dates in a project.
pub fn take_baseline(w: &mut W<'_>, project_id: &str, input: &NewBaseline) -> Result<String> {
    take_baseline_with_id(w, None, project_id, input)
}

/// Like [`take_baseline`], using a device-chosen id (for S2 offline edits).
pub fn take_baseline_with_id(
    w: &mut W<'_>,
    chosen_id: Option<&str>,
    project_id: &str,
    input: &NewBaseline,
) -> Result<String> {
    require_workspace(w)?;
    let name = clean_name(&input.name, "A baseline name", 80)?;
    let proj = fields::read(w.tx, "project", fields::PROJECT, project_id)?.ok_or(Error::NotFound("project"))?;
    if !proj["deleted_at"].is_null() {
        return Err(Error::Refused("Restore the project first".into()));
    }
    let mut stmt = w.tx.prepare(
        "SELECT id, planned_start, planned_end, deadline FROM task
         WHERE project_id = ?1 AND deleted_at IS NULL ORDER BY sort_key, number",
    )?;
    let tasks: Vec<Value> = stmt
        .query_map([project_id], |r| {
            Ok(json!({
                "task_id": r.get::<_, String>(0)?,
                "planned_start": r.get::<_, Option<String>>(1)?,
                "planned_end": r.get::<_, Option<String>>(2)?,
                "deadline": r.get::<_, Option<String>>(3)?,
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let row: Map<String, Value> = json!({
        "project_id": project_id,
        "name": name,
        "taken_at": w.at,
        "tasks": tasks,
    })
    .as_object()
    .cloned()
    .expect("object");
    let id = chosen_id.map(str::to_string).unwrap_or_else(clock::new_id);
    fields::insert(
        w.tx,
        "baseline",
        fields::BASELINE,
        &row,
        &[
            ("id", id.clone().into()),
            ("workspace_id", w.workspace_id.clone().into()),
            ("created_at", w.at.clone().into()),
            ("updated_at", w.at.clone().into()),
        ],
    )?;
    w.event("baseline", &id, Some(project_id), "created", &fields::created(fields::BASELINE, &row))?;
    Ok(id)
}

/// Renames a baseline.
pub fn rename_baseline(w: &mut W<'_>, id: &str, name: &str) -> Result<()> {
    require_workspace(w)?;
    let old = fields::read(w.tx, "baseline", fields::BASELINE, id)?.ok_or(Error::NotFound("baseline"))?;
    if !old["deleted_at"].is_null() {
        return Err(Error::Refused("That baseline was deleted".into()));
    }
    let mut new = old.clone();
    new.insert("name".into(), Value::String(clean_name(name, "A baseline name", 80)?));
    let changes = fields::diff(fields::BASELINE, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    let project_id = old["project_id"].as_str().unwrap_or_default().to_string();
    fields::apply(w.tx, "baseline", fields::BASELINE, id, &changes, &w.at)?;
    w.event("baseline", id, Some(&project_id), "updated", &changes)?;
    Ok(())
}

/// Deletes a baseline (soft).
pub fn remove_baseline(w: &mut W<'_>, id: &str) -> Result<()> {
    require_workspace(w)?;
    let old = fields::read(w.tx, "baseline", fields::BASELINE, id)?.ok_or(Error::NotFound("baseline"))?;
    if !old["deleted_at"].is_null() {
        return Ok(());
    }
    let changes = vec![Change { field: "deleted_at".into(), old: Value::Null, new: Value::String(w.at.clone()) }];
    let project_id = old["project_id"].as_str().unwrap_or_default().to_string();
    fields::apply(w.tx, "baseline", fields::BASELINE, id, &changes, &w.at)?;
    w.event("baseline", id, Some(&project_id), "deleted", &changes)?;
    Ok(())
}

#[derive(Clone, Debug, Deserialize)]
pub struct NewHoliday {
    pub date: String,
    pub name: String,
}

/// Adds a workspace day off.
pub fn add_holiday(w: &mut W<'_>, input: &NewHoliday) -> Result<String> {
    require_workspace(w)?;
    if !clock::is_date(&input.date) {
        return Err(invalid("A holiday's date is YYYY-MM-DD"));
    }
    let name = clean_name(&input.name, "A holiday's name", 80)?;
    let taken: Option<String> =
        w.tx.query_row("SELECT name FROM holiday WHERE date = ?1 AND deleted_at IS NULL", [&input.date], |r| r.get(0))
            .optional()?;
    if let Some(other) = taken {
        return Err(Error::Conflict(format!("{} is already a holiday: {other}", input.date)));
    }
    let row: Map<String, Value> = json!({ "date": input.date, "name": name }).as_object().cloned().expect("object");
    let id = clock::new_id();
    fields::insert(
        w.tx,
        "holiday",
        fields::HOLIDAY,
        &row,
        &[
            ("id", id.clone().into()),
            ("workspace_id", w.workspace_id.clone().into()),
            ("created_at", w.at.clone().into()),
            ("updated_at", w.at.clone().into()),
        ],
    )?;
    w.event("holiday", &id, None, "created", &fields::created(fields::HOLIDAY, &row))?;
    Ok(id)
}

/// Renames a holiday or moves it to another date.
pub fn update_holiday(w: &mut W<'_>, id: &str, patch: &Map<String, Value>) -> Result<()> {
    require_workspace(w)?;
    let old = fields::read(w.tx, "holiday", fields::HOLIDAY, id)?.ok_or(Error::NotFound("holiday"))?;
    if !old["deleted_at"].is_null() {
        return Err(Error::Refused("That holiday was removed".into()));
    }
    let mut new = old.clone();
    for (k, v) in patch {
        match k.as_str() {
            "name" => {
                let s = v.as_str().ok_or_else(|| invalid("name must be text"))?;
                new.insert("name".into(), Value::String(clean_name(s, "A holiday's name", 80)?));
            }
            "date" => {
                let s = v.as_str().ok_or_else(|| invalid("date must be text"))?;
                if !clock::is_date(s) {
                    return Err(invalid("A holiday's date is YYYY-MM-DD"));
                }
                let taken: Option<String> =
                    w.tx.query_row(
                        "SELECT id FROM holiday WHERE date = ?1 AND deleted_at IS NULL AND id <> ?2",
                        [s, id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if taken.is_some() {
                    return Err(Error::Conflict(format!("{s} is already a holiday")));
                }
                new.insert("date".into(), Value::String(s.to_string()));
            }
            other => return Err(invalid(format!("{other} cannot be changed here"))),
        }
    }
    let changes = fields::diff(fields::HOLIDAY, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, "holiday", fields::HOLIDAY, id, &changes, &w.at)?;
    w.event("holiday", id, None, "updated", &changes)?;
    Ok(())
}

/// Removes a holiday (soft).
pub fn remove_holiday(w: &mut W<'_>, id: &str) -> Result<()> {
    require_workspace(w)?;
    let old = fields::read(w.tx, "holiday", fields::HOLIDAY, id)?.ok_or(Error::NotFound("holiday"))?;
    if !old["deleted_at"].is_null() {
        return Ok(());
    }
    let changes = vec![Change { field: "deleted_at".into(), old: Value::Null, new: Value::String(w.at.clone()) }];
    fields::apply(w.tx, "holiday", fields::HOLIDAY, id, &changes, &w.at)?;
    w.event("holiday", id, None, "deleted", &changes)?;
    Ok(())
}

/// Sets the workspace's working week: ISO weekdays, 1 (Monday) to 7.
pub fn set_working_days(w: &mut W<'_>, days: &[i64]) -> Result<()> {
    require_workspace(w)?;
    let days = engine::check_working_days(days).map_err(invalid)?;
    let text = days.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(",");
    let ws_id = w.workspace_id.clone();
    let old = fields::read(w.tx, "workspace", fields::WORKSPACE, &ws_id)?.ok_or(Error::NotFound("workspace"))?;
    let mut new = old.clone();
    new.insert("working_days".into(), Value::String(text));
    let changes = fields::diff(fields::WORKSPACE, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, "workspace", fields::WORKSPACE, &ws_id, &changes, &w.at)?;
    w.event("workspace", &ws_id, None, "updated", &changes)?;
    Ok(())
}
