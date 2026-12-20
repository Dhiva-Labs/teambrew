//! Tasks and subtasks: create, edit, delete (soft), restore, and the
//! cross-project move, which is written as two events (plan, D15).

use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Change, W, fields, label, project, require_workspace, sortkey};
use crate::clock;
use crate::error::{Error, Result, invalid};

pub const PRIORITIES: &[&str] = &["low", "normal", "high", "urgent"];
const DATE_FIELDS: &[&str] = &["planned_start", "planned_end", "deadline", "actual_start", "completed_at"];

/// Fields a person may set on create or edit.
pub const EDITABLE: &[&str] = &[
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
    "parent_id",
    "labels",
    "assignee_id",
    "watchers",
    "reviewer_id",
    "review_state",
    "blocked_reason",
];

/// Where a task's review is (schema step 17): asked for, approved, or sent
/// back with changes. None means no review was asked for.
pub const REVIEW_STATES: &[&str] = &["ready", "approved", "changes"];

/// The most people who can watch one task.
const MAX_WATCHERS: usize = 100;

/// Why `uid` can't be assigned to or watch a task of `project_id`, if they
/// can't: they must be in this workspace, not deleted and not disabled.
/// Owners, admins and members see every project; a guest only the projects
/// they are a member of (plan, section 8).
pub(crate) fn person_problem(w: &W<'_>, uid: &str, project_id: &str) -> Result<Option<&'static str>> {
    let role: Option<String> = w
        .tx
        .query_row("SELECT role FROM user WHERE id = ?1 AND deleted_at IS NULL AND disabled = 0", [uid], |r| r.get(0))
        .optional()?;
    match role.as_deref() {
        None => Ok(Some("that person is not in this workspace")),
        Some("guest") => {
            let member: Option<i64> =
                w.tx.query_row(
                    "SELECT 1 FROM membership WHERE user_id = ?1 AND project_id = ?2 AND deleted_at IS NULL",
                    [uid, project_id],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(member.is_none().then_some("that guest is not a member of this project"))
        }
        Some(_) => Ok(None),
    }
}

pub(crate) fn check_person(w: &W<'_>, uid: &str, project_id: &str) -> Result<()> {
    match person_problem(w, uid, project_id)? {
        Some(why) => Err(invalid(why)),
        None => Ok(()),
    }
}

#[derive(Debug, Deserialize)]
pub struct NewTask {
    pub title: String,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

pub(crate) fn load(w: &W<'_>, id: &str) -> Result<Map<String, Value>> {
    fields::read(w.tx, "task", fields::TASK, id)?.ok_or(Error::NotFound("task"))
}

fn category(statuses: &[(String, String)], status: &str) -> Option<String> {
    statuses.iter().find(|(id, _)| id == status).map(|(_, c)| c.clone())
}

/// Today's date where this computer is. A desktop workspace's timezone is
/// the computer's; server workspaces get their own zone with M1.
fn today() -> String {
    chrono::Local::now().date_naive().format("%Y-%m-%d").to_string()
}

/// Checks and normalises one editable field into `row`.
fn set_field(w: &W<'_>, row: &mut Map<String, Value>, statuses: &[(String, String)], k: &str, v: &Value) -> Result<()> {
    let value = match k {
        "title" => {
            let s = v.as_str().ok_or_else(|| invalid("title must be text"))?.trim();
            if s.is_empty() {
                return Err(invalid("A task needs a title"));
            }
            if s.chars().count() > 500 {
                return Err(invalid("A title is at most 500 characters"));
            }
            Value::String(s.to_string())
        }
        "description" => {
            let s = v.as_str().ok_or_else(|| invalid("description must be text"))?;
            if s.chars().count() > 50_000 {
                return Err(invalid("A description is at most 50,000 characters"));
            }
            Value::String(s.to_string())
        }
        "status" => {
            let s = v.as_str().ok_or_else(|| invalid("status must be text"))?;
            if category(statuses, s).is_none() {
                return Err(invalid(format!("{s} is not a status of this project")));
            }
            v.clone()
        }
        "priority" => {
            let s = v.as_str().ok_or_else(|| invalid("priority must be text"))?;
            if !PRIORITIES.contains(&s) {
                return Err(invalid("priority is low, normal, high or urgent"));
            }
            v.clone()
        }
        d if DATE_FIELDS.contains(&d) => match v {
            Value::Null => Value::Null,
            Value::String(s) if s.is_empty() => Value::Null,
            Value::String(s) if clock::is_date(s) => v.clone(),
            _ => return Err(invalid(format!("{d} must be a date, YYYY-MM-DD"))),
        },
        "estimate_hours" => match v {
            Value::Null => Value::Null,
            Value::Number(n) if n.as_f64().is_some_and(|f| (0.0..=100_000.0).contains(&f)) => v.clone(),
            _ => return Err(invalid("estimate_hours must be a number of hours, 0 or more")),
        },
        "progress" => match v.as_i64() {
            Some(p) if (0..=100).contains(&p) => Value::from(p),
            _ => return Err(invalid("progress is a whole number from 0 to 100")),
        },
        "milestone" => Value::Bool(v.as_bool().ok_or_else(|| invalid("milestone is true or false"))?),
        "parent_id" => match v {
            Value::Null => Value::Null,
            Value::String(pid) => {
                let parent =
                    fields::read(w.tx, "task", fields::TASK, pid)?.ok_or_else(|| invalid("no such parent task"))?;
                if parent["project_id"] != row["project_id"] {
                    return Err(invalid("A subtask must be in the same project as its parent"));
                }
                if !parent["deleted_at"].is_null() {
                    return Err(invalid("The parent task is deleted"));
                }
                v.clone()
            }
            _ => return Err(invalid("parent_id must be text or null")),
        },
        "labels" => {
            let pid = row["project_id"].as_str().unwrap_or_default().to_string();
            label::check_task_labels(w, &pid, v)?
        }
        // Only a change is checked: a person removed later stays assigned
        // (and watching) until someone changes it, and saving the rest of the
        // task must not trip over them.
        "assignee_id" => match v {
            Value::Null => {
                check_assign(w, row, v)?;
                Value::Null
            }
            Value::String(uid) => {
                if row.get("assignee_id").and_then(Value::as_str) != Some(uid.as_str()) {
                    check_person(w, uid, row["project_id"].as_str().unwrap_or_default())?;
                }
                check_assign(w, row, v)?;
                v.clone()
            }
            _ => return Err(invalid("assignee_id must be text or null")),
        },
        "reviewer_id" => match v {
            Value::Null => {
                if !row.get("reviewer_id").is_none_or(Value::is_null) {
                    row.insert("review_state".into(), Value::Null);
                }
                Value::Null
            }
            Value::String(uid) => {
                if row.get("reviewer_id").and_then(Value::as_str) != Some(uid.as_str()) {
                    check_person(w, uid, row["project_id"].as_str().unwrap_or_default())?;
                    // A new reviewer starts a fresh review.
                    if row.get("review_state").and_then(Value::as_str) != Some("ready") {
                        row.insert("review_state".into(), Value::Null);
                    }
                }
                v.clone()
            }
            _ => return Err(invalid("reviewer_id must be text or null")),
        },
        "review_state" => match v {
            Value::Null => Value::Null,
            Value::String(s) if s.is_empty() => Value::Null,
            Value::String(s) if REVIEW_STATES.contains(&s.as_str()) => {
                if row.get("review_state") != Some(v) {
                    check_review(w, row, s)?;
                }
                v.clone()
            }
            _ => return Err(invalid("review_state is ready, approved, changes or null")),
        },
        "blocked_reason" => match v {
            Value::Null => Value::Null,
            Value::String(s) if s.trim().is_empty() => Value::Null,
            Value::String(s) => {
                let t = s.trim();
                if t.chars().count() > 500 {
                    return Err(invalid("A reason for being blocked is at most 500 characters"));
                }
                Value::String(t.to_string())
            }
            _ => return Err(invalid("blocked_reason must be text or null")),
        },
        "watchers" => {
            let list = v.as_array().ok_or_else(|| invalid("watchers must be a list of person ids"))?;
            let before: Vec<Value> = row.get("watchers").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut out: Vec<Value> = Vec::new();
            for x in list {
                let uid = x.as_str().ok_or_else(|| invalid("watchers must be a list of person ids"))?;
                if !before.contains(x) {
                    check_person(w, uid, row["project_id"].as_str().unwrap_or_default())?;
                }
                if !out.contains(x) {
                    out.push(x.clone());
                }
            }
            if out.len() > MAX_WATCHERS {
                return Err(invalid(format!("A task can have at most {MAX_WATCHERS} watchers")));
            }
            Value::Array(out)
        }
        other => return Err(invalid(format!("{other} cannot be set here"))),
    };
    row.insert(k.to_string(), value);
    Ok(())
}

/// Assigning or reassigning someone else's task is a sensitive action
/// (`features::server::roles::Action::Assign`); taking an unassigned task,
/// letting go of one's own, or saying who does a task one is making, is not.
fn check_assign(w: &W<'_>, row: &Map<String, Value>, new: &Value) -> Result<()> {
    // A task being made has no number yet: whoever makes it says who does it.
    if row.get("number").is_none_or(Value::is_null) {
        return Ok(());
    }
    let old = row.get("assignee_id").and_then(Value::as_str);
    let new = new.as_str();
    if old == new {
        return Ok(());
    }
    let me = w.actor_id.as_deref();
    let other = |x: Option<&str>| x.is_some() && x != me;
    if other(old) || other(new) {
        let pid = row["project_id"].as_str().unwrap_or_default();
        crate::features::server::roles::check_action(
            w.tx,
            me,
            crate::features::server::roles::Action::Assign,
            Some(pid),
        )?;
    }
    Ok(())
}

/// Anyone who edits the task asks for a review; only its reviewer, or the
/// project's lead, approves it or sends it back.
fn check_review(w: &W<'_>, row: &Map<String, Value>, state: &str) -> Result<()> {
    let reviewer = row.get("reviewer_id").and_then(Value::as_str);
    if reviewer.is_none() {
        return Err(invalid("Pick a reviewer first"));
    }
    if state == "ready" {
        return Ok(());
    }
    let me = w.actor_id.as_deref();
    if me.is_none() || me == reviewer {
        return Ok(());
    }
    let pid = row["project_id"].as_str().unwrap_or_default();
    if is_lead(w, me, pid)? {
        return Ok(());
    }
    Err(Error::Forbidden("Only the reviewer or the project lead can approve this task or ask for changes.".into()))
}

/// Whether the actor leads the project (the owner and admins lead every
/// project; the system is not limited).
fn is_lead(w: &W<'_>, me: Option<&str>, project_id: &str) -> Result<bool> {
    use crate::features::server::roles;
    let Some(id) = me else { return Ok(true) };
    let actor = super::Actor { user_id: Some(id.to_string()), via: super::Via::System, agent: None };
    Ok(match roles::principal_for(w.tx, &actor)? {
        Some(p) => roles::project_role(w.tx, &p, project_id)? == Some(roles::ProjectRole::Lead),
        None => id == super::SERVER_ADMIN,
    })
}

/// A project with "Require review" on takes a task into a done status only
/// once its reviewer has approved it. A task with no reviewer there is the
/// lead's to finish.
fn check_review_gate(
    w: &W<'_>,
    proj: &Map<String, Value>,
    old_cat: Option<&str>,
    new_cat: Option<&str>,
    new: &Map<String, Value>,
) -> Result<()> {
    if new_cat != Some("done") || old_cat == Some("done") || proj.get("require_review") != Some(&Value::Bool(true)) {
        return Ok(());
    }
    if new.get("review_state").and_then(Value::as_str) == Some("approved") {
        return Ok(());
    }
    let pid = new["project_id"].as_str().unwrap_or_default();
    if new.get("reviewer_id").is_none_or(Value::is_null) {
        if is_lead(w, w.actor_id.as_deref(), pid)? {
            return Ok(());
        }
        return Err(Error::Refused(
            "This project needs a review before a task is done. Pick a reviewer and mark it ready for review.".into(),
        ));
    }
    Err(Error::Refused("This task needs its reviewer's approval before it is done. Mark it ready for review.".into()))
}

/// A patch's fields with the reviewer first, so a reviewer and a review
/// asked of them in one edit are checked in that order.
fn reviewer_first(patch: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut out: Vec<(&String, &Value)> = patch.iter().collect();
    out.sort_by_key(|(k, _)| k.as_str() != "reviewer_id");
    out
}

/// No task may be its own ancestor.
fn check_no_cycle(w: &W<'_>, id: &str, parent: &Value) -> Result<()> {
    let mut cur = parent.as_str().map(str::to_string);
    let mut steps = 0;
    while let Some(p) = cur {
        if p == id {
            return Err(invalid("A task cannot be a subtask of itself or of its own subtasks"));
        }
        steps += 1;
        if steps > 1000 {
            return Err(invalid("subtasks are nested too deeply"));
        }
        cur = w.tx.query_row("SELECT parent_id FROM task WHERE id = ?1", [&p], |r| r.get(0)).optional()?.flatten();
    }
    Ok(())
}

fn check_dates(row: &Map<String, Value>) -> Result<()> {
    if let (Some(s), Some(e)) = (row["planned_start"].as_str(), row["planned_end"].as_str())
        && e < s
    {
        return Err(invalid("The planned end is before the planned start"));
    }
    Ok(())
}

/// The result date follows the status: entering a done status sets it to
/// today, leaving one clears it, unless the same edit sets it.
fn follow_status(old_cat: Option<&str>, new_cat: Option<&str>, row: &mut Map<String, Value>, explicit: bool) {
    if explicit || old_cat == new_cat {
        return;
    }
    if new_cat == Some("done") && row["completed_at"].is_null() {
        row.insert("completed_at".into(), Value::String(today()));
    } else if old_cat == Some("done") && new_cat != Some("done") {
        row.insert("completed_at".into(), Value::Null);
    }
}

fn next_number(w: &W<'_>, project_id: &str) -> Result<i64> {
    if w.copy == super::CopyMode::Working {
        // An offline copy never assigns keys (S2; docs/dev/SYNC.md, 12.8):
        // a negative placeholder, one below the project's lowest, keeps
        // number NOT NULL and unique, and project.next_task_number stays the
        // authority's. A rebuild replaying in order gives the same numbers.
        let low: i64 = w.tx.query_row(
            "SELECT coalesce(min(number), 0) FROM task WHERE project_id = ?1 AND number < 0",
            [project_id],
            |r| r.get(0),
        )?;
        return Ok(low - 1);
    }
    let n: i64 = w.tx.query_row(
        "UPDATE project SET next_task_number = next_task_number + 1 WHERE id = ?1 RETURNING next_task_number - 1",
        [project_id],
        |r| r.get(0),
    )?;
    Ok(n)
}

fn last_sibling_key(w: &W<'_>, project_id: &str, parent: &Value) -> Result<Option<String>> {
    Ok(match parent.as_str() {
        Some(p) => w.tx.query_row(
            "SELECT max(sort_key) FROM task WHERE project_id = ?1 AND parent_id = ?2",
            [project_id, p],
            |r| r.get(0),
        )?,
        None => w.tx.query_row(
            "SELECT max(sort_key) FROM task WHERE project_id = ?1 AND parent_id IS NULL",
            [project_id],
            |r| r.get(0),
        )?,
    })
}

pub fn create(w: &mut W<'_>, project_id: &str, input: &NewTask) -> Result<String> {
    create_with_id(w, project_id, input, None)
}

/// [`create`], with the id chosen by the caller: an offline copy picks a
/// task's id when it is made, so references by id never need rewriting
/// (S2; docs/dev/SYNC.md, 12.1). The id must be a UUID not used by any task.
pub fn create_with_id(w: &mut W<'_>, project_id: &str, input: &NewTask, id: Option<&str>) -> Result<String> {
    require_workspace(w)?;
    if let Some(id) = id {
        if uuid::Uuid::parse_str(id).is_err() || id.len() != 36 {
            return Err(invalid("a task id is a UUID"));
        }
        let used: Option<i64> = w.tx.query_row("SELECT 1 FROM task WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        if used.is_some() {
            return Err(Error::Conflict("a task with that id exists already".into()));
        }
    }
    let proj = project::load(w, project_id)?;
    if !proj["deleted_at"].is_null() {
        return Err(Error::Refused("Restore the project before adding tasks".into()));
    }
    let statuses = project::statuses(&proj);
    let first_status = statuses.first().map(|s| s.0.clone()).ok_or_else(|| invalid("the project has no statuses"))?;
    let mut row: Map<String, Value> = json!({
        "project_id": project_id,
        "description": "",
        "status": first_status,
        "priority": "normal",
        "progress": 0,
        "milestone": false,
        "labels": [],
        "watchers": [],
    })
    .as_object()
    .cloned()
    .expect("object");
    for col in fields::TASK {
        row.entry(col.name.to_string()).or_insert(Value::Null);
    }
    set_field(w, &mut row, &statuses, "title", &Value::String(input.title.clone()))?;
    for (k, v) in reviewer_first(&input.rest) {
        set_field(w, &mut row, &statuses, k, v)?;
    }
    check_dates(&row)?;
    let cat = category(&statuses, row["status"].as_str().unwrap_or_default());
    check_review_gate(w, &proj, None, cat.as_deref(), &row)?;
    follow_status(None, cat.as_deref(), &mut row, input.rest.contains_key("completed_at"));
    row.insert("number".into(), Value::from(next_number(w, project_id)?));
    let last = last_sibling_key(w, project_id, &row["parent_id"])?;
    row.insert("sort_key".into(), Value::String(sortkey::between(last.as_deref(), None)));
    let row: Map<String, Value> = row.into_iter().filter(|(_, v)| !v.is_null()).collect();

    let id = id.map(str::to_string).unwrap_or_else(clock::new_id);
    fields::insert(
        w.tx,
        "task",
        fields::TASK,
        &row,
        &[
            ("id", id.clone().into()),
            ("workspace_id", w.workspace_id.clone().into()),
            ("created_at", w.at.clone().into()),
            ("updated_at", w.at.clone().into()),
        ],
    )?;
    w.event("task", &id, Some(project_id), "created", &fields::created(fields::TASK, &row))?;
    Ok(id)
}

pub fn update(w: &mut W<'_>, id: &str, patch: &Map<String, Value>) -> Result<()> {
    require_workspace(w)?;
    let old = load(w, id)?;
    if !old["deleted_at"].is_null() {
        return Err(Error::Refused("Restore the task before editing it".into()));
    }
    let project_id = old["project_id"].as_str().unwrap_or_default().to_string();
    let proj = project::load(w, &project_id)?;
    let statuses = project::statuses(&proj);
    let mut new = old.clone();
    for (k, v) in reviewer_first(patch) {
        if !EDITABLE.contains(&k.as_str()) {
            return Err(invalid(format!("{k} cannot be changed here")));
        }
        set_field(w, &mut new, &statuses, k, v)?;
    }
    if patch.contains_key("parent_id") {
        check_no_cycle(w, id, &new["parent_id"])?;
        if new["parent_id"] != old["parent_id"] {
            let last = last_sibling_key(w, &project_id, &new["parent_id"])?;
            new.insert("sort_key".into(), Value::String(sortkey::between(last.as_deref(), None)));
        }
    }
    check_dates(&new)?;
    let old_cat = category(&statuses, old["status"].as_str().unwrap_or_default());
    let new_cat = category(&statuses, new["status"].as_str().unwrap_or_default());
    check_review_gate(w, &proj, old_cat.as_deref(), new_cat.as_deref(), &new)?;
    follow_status(old_cat.as_deref(), new_cat.as_deref(), &mut new, patch.contains_key("completed_at"));

    let changes = fields::diff(fields::TASK, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, "task", fields::TASK, id, &changes, &w.at)?;
    w.event("task", id, Some(&project_id), "updated", &changes)?;
    Ok(())
}

/// The task and all its subtasks, parents first.
pub(crate) fn with_descendants(w: &W<'_>, id: &str) -> Result<Vec<String>> {
    let mut stmt = w.tx.prepare(
        "WITH RECURSIVE sub(id, depth) AS (
           SELECT id, 0 FROM task WHERE id = ?1
           UNION ALL SELECT t.id, sub.depth + 1 FROM task t JOIN sub ON t.parent_id = sub.id
         ) SELECT id FROM sub ORDER BY depth",
    )?;
    let ids = stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(ids)
}

/// Deletes the task and its subtasks (soft), as one batch.
pub fn delete(w: &mut W<'_>, id: &str) -> Result<()> {
    require_workspace(w)?;
    load(w, id)?;
    for tid in with_descendants(w, id)? {
        let old = load(w, &tid)?;
        if !old["deleted_at"].is_null() {
            continue;
        }
        let changes = vec![Change { field: "deleted_at".into(), old: Value::Null, new: Value::String(w.at.clone()) }];
        fields::apply(w.tx, "task", fields::TASK, &tid, &changes, &w.at)?;
        let pid = old["project_id"].as_str().unwrap_or_default().to_string();
        w.event("task", &tid, Some(&pid), "deleted", &changes)?;
    }
    Ok(())
}

/// Restores the task and the subtasks deleted with it.
pub fn restore(w: &mut W<'_>, id: &str) -> Result<()> {
    require_workspace(w)?;
    let root = load(w, id)?;
    let Some(when) = root["deleted_at"].as_str().map(str::to_string) else {
        return Ok(());
    };
    if let Some(p) = root["parent_id"].as_str()
        && !load(w, p)?["deleted_at"].is_null()
    {
        return Err(Error::Refused("Restore its parent task first".into()));
    }
    for tid in with_descendants(w, id)? {
        let old = load(w, &tid)?;
        if old["deleted_at"].as_str() != Some(when.as_str()) {
            continue;
        }
        let changes = vec![Change { field: "deleted_at".into(), old: old["deleted_at"].clone(), new: Value::Null }];
        fields::apply(w.tx, "task", fields::TASK, &tid, &changes, &w.at)?;
        let pid = old["project_id"].as_str().unwrap_or_default().to_string();
        w.event("task", &tid, Some(&pid), "restored", &changes)?;
    }
    Ok(())
}

/// Moves a task, with its subtasks, to another project. Each moved task gets
/// a new key there and two events in one batch: `left_project` under the old
/// project and `moved` under the new one, so both Activity feeds show it.
pub fn move_to_project(w: &mut W<'_>, id: &str, to_project: &str) -> Result<()> {
    require_workspace(w)?;
    let root = load(w, id)?;
    if !root["deleted_at"].is_null() {
        return Err(Error::Refused("Restore the task before moving it".into()));
    }
    let from_project = root["project_id"].as_str().unwrap_or_default().to_string();
    if from_project == to_project {
        return Err(invalid("The task is already in that project"));
    }
    for pid in [from_project.as_str(), to_project] {
        crate::features::server::roles::check_action(
            w.tx,
            w.actor_id.as_deref(),
            crate::features::server::roles::Action::MoveTask,
            Some(pid),
        )?;
    }
    let target = project::load(w, to_project)?;
    if !target["deleted_at"].is_null() {
        return Err(Error::Refused("That project is deleted".into()));
    }
    let target_statuses = project::statuses(&target);
    let source_statuses = project::statuses(&project::load(w, &from_project)?);

    // Deleted subtasks move too, still deleted, so a later restore puts them
    // back under their parent in the project it now lives in.
    for tid in with_descendants(w, id)? {
        let old = load(w, &tid)?;
        let mut new = old.clone();
        new.insert("project_id".into(), Value::String(to_project.to_string()));
        new.insert("number".into(), Value::from(next_number(w, to_project)?));
        // Keep the status if the target has it; else the first of the same kind.
        let status = old["status"].as_str().unwrap_or_default();
        if category(&target_statuses, status).is_none() {
            let cat = category(&source_statuses, status);
            let mapped = target_statuses
                .iter()
                .find(|(_, c)| Some(c) == cat.as_ref())
                .or(target_statuses.first())
                .map(|(s, _)| s.clone())
                .ok_or_else(|| invalid("the target project has no statuses"))?;
            new.insert("status".into(), Value::String(mapped));
        }
        if old["labels"].as_array().is_some_and(|a| !a.is_empty()) {
            let carried = label::carry_over(w, &old["labels"], to_project)?;
            new.insert("labels".into(), carried);
        }
        if tid == id {
            // The moved task becomes a top-level task at the end of the list.
            new.insert("parent_id".into(), Value::Null);
            let last = last_sibling_key(w, to_project, &Value::Null)?;
            new.insert("sort_key".into(), Value::String(sortkey::between(last.as_deref(), None)));
        }
        let changes = fields::diff(fields::TASK, &old, &new);
        fields::apply(w.tx, "task", fields::TASK, &tid, &changes, &w.at)?;
        w.event("task", &tid, Some(&from_project), "left_project", &changes)?;
        w.event("task", &tid, Some(to_project), "moved", &changes)?;
        // Keep comments' project_id in sync with their moved task so guest
        // live-event filtering and revert checks see the new project.
        let comment_ids: Vec<String> = {
            let mut stmt =
                w.tx.prepare("SELECT id FROM comment WHERE task_id = ?1 AND project_id <> ?2 ORDER BY created_at, id")?;
            stmt.query_map(rusqlite::params![&tid, to_project], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        for cid in comment_ids {
            if let Some(c_old) = fields::read(w.tx, "comment", fields::COMMENT, &cid)? {
                let mut c_new = c_old.clone();
                c_new.insert("project_id".into(), Value::String(to_project.to_string()));
                let c_changes = fields::diff(fields::COMMENT, &c_old, &c_new);
                if !c_changes.is_empty() {
                    fields::apply(w.tx, "comment", fields::COMMENT, &cid, &c_changes, &w.at)?;
                    w.event("comment", &cid, Some(to_project), "updated", &c_changes)?;
                }
            }
        }
    }
    Ok(())
}
