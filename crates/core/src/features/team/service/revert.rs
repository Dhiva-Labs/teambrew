//! History's "Revert event N" (plan, section 5 and D22): one event, or its
//! whole batch, undone by a new command. Nothing in the log is edited; the
//! inverse is new events in a new batch, and `revert_link` records what it
//! reverted.
//!
//! - created (and imported, commented): the row is deleted (soft). A task's
//!   subtasks go with it, as "Delete task" does.
//! - deleted: restored. restored: deleted again.
//! - updated (and reverted, assigned): each field goes back to its old value.
//!   Labels and watchers go back as sets: what the event added is taken off,
//!   what it removed is put back, and later changes to other members stay.
//!   A row deleted since is not edited: restore it first.
//! - moved / left_project: the task (and the subtasks moved with it) goes
//!   back to its old project, written as a move again: two events each.
//!
//! Each entity's own rules apply to what a revert puts back: no live task
//! under a deleted parent, no assignee or mention who may not see the
//! project, unique keys and names.
//!
//! Before writing, every field is checked: if its current value is no longer
//! the one the event set, that is a conflict. So is each live subtask that
//! undoing a task's creation or restore would delete but the reverted events
//! did not make or bring back. With `confirm` false and any conflict,
//! nothing is written and the conflicts are returned.

use std::collections::HashSet;

use rusqlite::OptionalExtension;
use serde_json::{Map, Value, json};

use crate::error::{Error, Result, invalid};
use crate::features::team::RevertOutcome;
use crate::service::fields::{self, Col};
use crate::service::{Change, W, label, project, require_workspace, task};

/// Logged but never undoable (plan, section 5).
const NOT_UNDOABLE: &[&str] = &[
    "user_access",
    "credential",
    "session",
    "api_token",
    "invite",
    "reset_link",
    "feed_token",
    "device",
    "two_factor",
    "google_link",
    "google_drive",
    "drive_file",
];

/// Fields that revert as sets.
const SET_FIELDS: &[&str] = &["labels", "watchers"];

#[derive(Clone, Debug)]
struct Ev {
    seq: i64,
    id: String,
    entity_type: String,
    entity_id: String,
    project_id: Option<String>,
    action: String,
    changes: Vec<Change>,
    batch_id: Option<String>,
    origin_event_id: Option<String>,
    /// True when an earlier non-copied event already wrote this entity (e.g. a
    /// repeat merge-import that updated an existing row with action `imported`).
    has_prior_local: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Create,
    Delete,
    Restore,
    Move,
    Update,
}

fn kind(e: &Ev) -> Kind {
    match e.action.as_str() {
        "created" | "commented" => Kind::Create,
        "imported" => {
            if e.has_prior_local || e.changes.iter().any(|c| !c.old.is_null()) {
                Kind::Update
            } else {
                Kind::Create
            }
        }
        "deleted" => Kind::Delete,
        "restored" => Kind::Restore,
        "moved" | "left_project" => Kind::Move,
        _ => Kind::Update,
    }
}

fn cols_of(entity_type: &str) -> Option<Vec<Col>> {
    match entity_type {
        "user" => Some(fields::USER.to_vec()),
        "workspace" | "project" | "task" | "label" | "membership" | "dependency" | "comment" | "holiday"
        | "baseline" => Some(fields::logged_columns(entity_type)),
        _ => None,
    }
}

const EVENT_COLS: &str = "seq, id, entity_type, entity_id, project_id, action, changes, batch_id, origin_event_id, \
    EXISTS(SELECT 1 FROM activity_event p WHERE p.entity_type = activity_event.entity_type \
           AND p.entity_id = activity_event.entity_id AND p.origin_event_id IS NULL AND p.seq < activity_event.seq)";

fn ev_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Ev> {
    let changes: String = r.get(6)?;
    Ok(Ev {
        seq: r.get(0)?,
        id: r.get(1)?,
        entity_type: r.get(2)?,
        entity_id: r.get(3)?,
        project_id: r.get(4)?,
        action: r.get(5)?,
        changes: serde_json::from_str(&changes).unwrap_or_default(),
        batch_id: r.get(7)?,
        origin_event_id: r.get(8)?,
        has_prior_local: r.get(9)?,
    })
}

fn load_event(w: &W<'_>, reference: &str) -> Result<Ev> {
    let found = if !reference.is_empty() && reference.chars().all(|c| c.is_ascii_digit()) {
        let seq: i64 = reference.parse().map_err(|_| invalid("no such event"))?;
        w.tx.query_row(&format!("SELECT {EVENT_COLS} FROM activity_event WHERE seq = ?1"), [seq], ev_row).optional()?
    } else {
        w.tx.query_row(&format!("SELECT {EVENT_COLS} FROM activity_event WHERE id = ?1"), [reference], ev_row)
            .optional()?
    };
    found.ok_or(Error::NotFound("event"))
}

fn batch_events(w: &W<'_>, batch_id: &str) -> Result<Vec<Ev>> {
    let mut stmt =
        w.tx.prepare(&format!("SELECT {EVENT_COLS} FROM activity_event WHERE batch_id = ?1 ORDER BY seq DESC"))?;
    let rows = stmt.query_map([batch_id], ev_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A row's logged columns, with their values.
type RowWithCols = (Vec<Col>, Map<String, Value>);

fn read_row(w: &W<'_>, e: &Ev) -> Result<Option<RowWithCols>> {
    let Some(cols) = cols_of(&e.entity_type) else { return Ok(None) };
    Ok(fields::read(w.tx, &e.entity_type, &cols, &e.entity_id)?.map(|row| (cols, row)))
}

/// The project an event about this row belongs under now. A comment's is
/// its task's, which may have moved since.
fn project_of(w: &W<'_>, e: &Ev, row: &Map<String, Value>) -> Result<Option<String>> {
    if e.entity_type == "comment" {
        return super::comments::project_now(w, row);
    }
    Ok(project_of_row(e, row))
}

fn project_of_row(e: &Ev, row: &Map<String, Value>) -> Option<String> {
    if let Some(p) = row.get("project_id").and_then(Value::as_str) {
        return Some(p.to_string());
    }
    if e.entity_type == "project" {
        return Some(e.entity_id.clone());
    }
    e.project_id.clone()
}

fn ids(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// Who last changed `field` of the entity after `seq`, for the warning.
fn changed_by(w: &W<'_>, e: &Ev, field: &str) -> Result<Option<(i64, Option<String>)>> {
    let mut stmt = w.tx.prepare(
        "SELECT a.seq, u.name, a.changes FROM activity_event a LEFT JOIN user u ON u.id = a.actor_id
         WHERE a.entity_type = ?1 AND a.entity_id = ?2 AND a.seq > ?3 ORDER BY a.seq DESC",
    )?;
    let mut rows = stmt.query(rusqlite::params![e.entity_type, e.entity_id, e.seq])?;
    while let Some(r) = rows.next()? {
        let changes: String = r.get(2)?;
        let list: Vec<Change> = serde_json::from_str(&changes).unwrap_or_default();
        if list.iter().any(|c| c.field == field) {
            return Ok(Some((r.get(0)?, r.get(1)?)));
        }
    }
    Ok(None)
}

fn task_key(w: &W<'_>, e: &Ev) -> Result<Option<String>> {
    if e.entity_type != "task" {
        return Ok(None);
    }
    Ok(w.tx
        .query_row(
            "SELECT p.key || '-' || t.number FROM task t JOIN project p ON p.id = t.project_id WHERE t.id = ?1",
            [&e.entity_id],
            |r| r.get(0),
        )
        .optional()?)
}

fn conflict(w: &W<'_>, e: &Ev, field: &str, expected: &Value, current: &Value, restore_to: Value) -> Result<Value> {
    let by = changed_by(w, e, field)?;
    Ok(json!({
        "event_seq": e.seq,
        "entity_type": e.entity_type,
        "entity_id": e.entity_id,
        "entity_key": task_key(w, e)?,
        "field": field,
        "expected": expected,
        "current": current,
        "restore_to": restore_to,
        "changed_in": by.as_ref().map(|b| b.0),
        "changed_by": by.and_then(|b| b.1),
    }))
}

/// The live subtasks that undoing the creation (or restore) of task `e`
/// deletes with it, as "Delete task" does, but that the reverted events did
/// not make or bring back: added later, by anyone, or in the same batch when
/// only the one event is reverted. Each is a conflict, so no subtask goes
/// without a warning.
fn subtask_conflicts(w: &W<'_>, e: &Ev, removing: &HashSet<String>, seen: &mut HashSet<String>) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for sid in task::with_descendants(w, &e.entity_id)?.into_iter().skip(1) {
        if removing.contains(&sid) || !seen.insert(sid.clone()) {
            continue;
        }
        let Some(t) = fields::read(w.tx, "task", fields::TASK, &sid)? else { continue };
        if !t["deleted_at"].is_null() {
            continue;
        }
        let key: Option<String> =
            w.tx.query_row(
                "SELECT p.key || '-' || t.number FROM task t JOIN project p ON p.id = t.project_id WHERE t.id = ?1",
                [&sid],
                |r| r.get(0),
            )
            .optional()?;
        let last: Option<(i64, Option<String>)> =
            w.tx.query_row(
                "SELECT a.seq, u.name FROM activity_event a LEFT JOIN user u ON u.id = a.actor_id
                 WHERE a.entity_type = 'task' AND a.entity_id = ?1 ORDER BY a.seq DESC LIMIT 1",
                [&sid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        out.push(json!({
            "event_seq": e.seq,
            "entity_type": "task",
            "entity_id": sid,
            "entity_key": key,
            "field": "subtask",
            "expected": Value::Null,
            "current": t["title"],
            "restore_to": "deleted",
            "changed_in": last.as_ref().map(|l| l.0),
            "changed_by": last.and_then(|l| l.1),
        }));
    }
    Ok(out)
}

/// Fields whose current value is no longer the one the events set. For a
/// field that several of the events touch, only the latest one counts.
/// Undoing a task's creation or restore also lists the subtasks it would
/// delete that these events did not make or bring back.
fn conflicts(w: &W<'_>, evs: &[Ev]) -> Result<Vec<Value>> {
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let removing: HashSet<String> = evs
        .iter()
        .filter(|e| e.entity_type == "task" && matches!(kind(e), Kind::Create | Kind::Restore))
        .map(|e| e.entity_id.clone())
        .collect();
    let mut subtasks_seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for e in evs {
        let Some((_, row)) = read_row(w, e)? else { continue };
        let k = kind(e);
        let live = row.get("deleted_at").unwrap_or(&Value::Null).is_null();
        if matches!(k, Kind::Create | Kind::Restore) && live && e.entity_type == "task" {
            out.extend(subtask_conflicts(w, e, &removing, &mut subtasks_seen)?);
        }
        if matches!(k, Kind::Delete | Kind::Restore) {
            continue;
        }
        if k == Kind::Create && !live {
            continue;
        }
        for c in &e.changes {
            let key = (e.entity_type.clone(), e.entity_id.clone(), c.field.clone());
            if !seen.insert(key) || SET_FIELDS.contains(&c.field.as_str()) {
                continue;
            }
            if k == Kind::Create && matches!(c.field.as_str(), "sort_key" | "deleted_at") {
                continue;
            }
            let Some(cur) = row.get(&c.field) else { continue };
            if cur != &c.new {
                let to = if k == Kind::Create { json!("deleted") } else { c.old.clone() };
                out.push(conflict(w, e, &c.field, &c.new, cur, to)?);
            }
        }
    }
    Ok(out)
}

/// Sets or clears deleted_at on one row, as a deleted or restored event.
fn set_deleted_row(w: &mut W<'_>, e: &Ev, deleted: bool) -> Result<()> {
    let Some((cols, row)) = read_row(w, e)? else { return Err(Error::NotFound("row")) };
    if !cols.iter().any(|c| c.name == "deleted_at") {
        return Err(Error::Refused(format!("A {} can't be deleted or restored", e.entity_type)));
    }
    let cur = row["deleted_at"].clone();
    if cur.is_null() != deleted {
        return Ok(());
    }
    let new = if deleted { Value::String(w.at.clone()) } else { Value::Null };
    let changes = vec![Change { field: "deleted_at".into(), old: cur, new }];
    fields::apply(w.tx, &e.entity_type, &cols, &e.entity_id, &changes, &w.at)?;
    let pid = project_of(w, e, &row)?;
    w.event(&e.entity_type, &e.entity_id, pid.as_deref(), if deleted { "deleted" } else { "restored" }, &changes)?;
    Ok(())
}

fn remove(w: &mut W<'_>, e: &Ev) -> Result<()> {
    match e.entity_type.as_str() {
        "workspace" => Err(Error::Refused("The workspace itself can't be removed".into())),
        "task" => task::delete(w, &e.entity_id),
        "project" => project::set_deleted(w, &e.entity_id, true),
        "label" => label::delete(w, &e.entity_id),
        "user" => super::people::set_deleted(w, &e.entity_id, true),
        _ => set_deleted_row(w, e, true),
    }
}

/// `restoring` holds the tasks this revert brings back, so a subtask may come
/// back with its parent but never under a parent that stays deleted.
fn bring_back(w: &mut W<'_>, e: &Ev, whole_batch: bool, restoring: &HashSet<String>) -> Result<()> {
    match e.entity_type.as_str() {
        // One event: as "Restore task" does, with the subtasks deleted with
        // it. A whole batch restores each of its rows itself, under the same
        // rule: its parent must be live or come back in this batch.
        "task" if !whole_batch => task::restore(w, &e.entity_id),
        "task" => {
            let t = fields::read(w.tx, "task", fields::TASK, &e.entity_id)?.ok_or(Error::NotFound("task"))?;
            if let Some(p) = t["parent_id"].as_str()
                && !restoring.contains(p)
            {
                let parent = fields::read(w.tx, "task", fields::TASK, p)?;
                if parent.is_none_or(|x| !x["deleted_at"].is_null()) {
                    return Err(Error::Refused("Restore its parent task first".into()));
                }
            }
            set_deleted_row(w, e, false)
        }
        "project" => project::set_deleted(w, &e.entity_id, false),
        "user" => super::people::set_deleted(w, &e.entity_id, false),
        "label" => {
            let l = fields::read(w.tx, "label", fields::LABEL, &e.entity_id)?.ok_or(Error::NotFound("label"))?;
            let pid = l["project_id"].as_str().unwrap_or_default();
            let name = l["name"].as_str().unwrap_or_default();
            if l["deleted_at"].is_null() {
                return Ok(());
            }
            let clash: Option<String> =
                w.tx.query_row(
                    "SELECT id FROM label WHERE project_id = ?1 AND deleted_at IS NULL AND lower(name) = lower(?2)",
                    [pid, name],
                    |r| r.get(0),
                )
                .optional()?;
            if clash.is_some() {
                return Err(Error::Conflict(format!("This project already has another label called {name}")));
            }
            set_deleted_row(w, e, false)
        }
        _ => set_deleted_row(w, e, false),
    }
}

fn check_task_row(w: &W<'_>, id: &str, row: &Map<String, Value>, moving: &HashSet<String>) -> Result<()> {
    let pid = row["project_id"].as_str().unwrap_or_default();
    if let Some(parent) = row["parent_id"].as_str() {
        if parent == id {
            return Err(invalid("A task cannot be its own parent"));
        }
        let p =
            fields::read(w.tx, "task", fields::TASK, parent)?.ok_or_else(|| invalid("The old parent task is gone"))?;
        if p["project_id"].as_str() != Some(pid) && !moving.contains(parent) {
            return Err(Error::Refused("The old parent task is now in another project".into()));
        }
        // No task may become its own ancestor.
        let mut cur = Some(parent.to_string());
        let mut steps = 0;
        while let Some(c) = cur {
            if c == id {
                return Err(Error::Refused("Reverting would make the task a subtask of itself".into()));
            }
            steps += 1;
            if steps > 1000 {
                break;
            }
            cur = w.tx.query_row("SELECT parent_id FROM task WHERE id = ?1", [&c], |r| r.get(0)).optional()?.flatten();
        }
    }
    if let (Some(start), Some(end)) = (row["planned_start"].as_str(), row["planned_end"].as_str())
        && end < start
    {
        return Err(Error::Refused(format!(
            "Reverting would put the planned end ({end}) before the planned start ({start}); change one of them first"
        )));
    }
    if let Some(s) = row["status"].as_str() {
        let proj = fields::read(w.tx, "project", fields::PROJECT, pid)?.ok_or(Error::NotFound("project"))?;
        let ok = proj["statuses"].as_array().is_some_and(|a| a.iter().any(|x| x["id"].as_str() == Some(s)));
        if !ok {
            return Err(Error::Refused(format!("The status {s} no longer exists in this project")));
        }
    }
    Ok(())
}

/// The entity's own rules for the values a revert puts back, as its edit
/// command checks them. Values that are not changing are not checked.
fn check_rules(w: &W<'_>, e: &Ev, row: &Map<String, Value>, new: &Map<String, Value>) -> Result<()> {
    let changed = |f: &str| new.get(f).is_some_and(|v| row.get(f) != Some(v));
    match e.entity_type.as_str() {
        "task" => {
            check_task_row(w, &e.entity_id, new, &HashSet::new())?;
            if changed("parent_id")
                && new.get("deleted_at").is_none_or(Value::is_null)
                && let Some(p) = new["parent_id"].as_str()
                && fields::read(w.tx, "task", fields::TASK, p)?.is_some_and(|t| !t["deleted_at"].is_null())
            {
                return Err(Error::Refused("The old parent task is deleted; restore it first".into()));
            }
            if changed("assignee_id")
                && let Some(uid) = new["assignee_id"].as_str()
            {
                task::check_person(w, uid, new["project_id"].as_str().unwrap_or_default())
                    .map_err(|err| Error::Refused(format!("Reverting can't assign the task: {err}")))?;
            }
        }
        "project" => {
            if changed("key")
                && let Some(k) = new["key"].as_str()
            {
                let taken: Option<String> = w
                    .tx
                    .query_row("SELECT id FROM project WHERE key = ?1 AND id <> ?2", [k, &e.entity_id], |r| r.get(0))
                    .optional()?;
                if taken.is_some() {
                    return Err(Error::Conflict(format!("The key {k} is now used by another project")));
                }
            }
        }
        "label" => {
            if changed("name")
                && new.get("deleted_at").is_none_or(Value::is_null)
                && let (Some(name), Some(pid)) = (new["name"].as_str(), new["project_id"].as_str())
                && label::find_by_name(w, pid, name)?.is_some_and(|other| other != e.entity_id)
            {
                return Err(Error::Conflict(format!("This project already has a label called {name}")));
            }
        }
        "user" => {
            super::people::check_may_change(w, &e.entity_id)?;
            if changed("email") && new.get("deleted_at").is_none_or(Value::is_null) {
                super::people::clean_email(w, &new["email"], Some(&e.entity_id))?;
            }
        }
        "comment" if changed("mentions") => {
            let pid = super::comments::project_now(w, row)?;
            super::comments::check_mentions(
                w,
                &ids(&new["mentions"]),
                &ids(&row["mentions"]),
                pid.as_deref().unwrap_or_default(),
            )?;
        }
        _ => {}
    }
    Ok(())
}

/// Why a revert won't edit a deleted row, as each row's own edit refuses.
fn restore_first(w: &W<'_>, e: &Ev) -> Result<String> {
    Ok(match (e.entity_type.as_str(), task_key(w, e)?) {
        ("user", _) => "Restore this person before reverting a change to them".into(),
        (_, Some(key)) => format!("Restore {key} before reverting a change to it"),
        (t, None) => format!("Restore the {t} before reverting a change to it"),
    })
}

/// Puts back the old values of an update. A deleted row is not edited (its
/// own edit command refuses too) unless the event itself was made while the
/// row was already deleted, such as a label taken off a deleted task: that
/// is undone on it as it was made. `moving` is set when a move is reverted,
/// which takes deleted subtasks along as the move did.
fn update_back(w: &mut W<'_>, e: &Ev, moving: bool) -> Result<()> {
    let Some((cols, row)) = read_row(w, e)? else { return Err(Error::NotFound("row")) };
    let mut new = row.clone();
    for c in &e.changes {
        if !cols.iter().any(|x| x.name == c.field) {
            continue;
        }
        let value = if SET_FIELDS.contains(&c.field.as_str()) {
            let (old, set) = (ids(&c.old), ids(&c.new));
            let added: Vec<&String> = set.iter().filter(|x| !old.contains(x)).collect();
            let mut out: Vec<String> = ids(&row[&c.field]).into_iter().filter(|x| !added.contains(&x)).collect();
            for x in old.iter().filter(|x| !set.contains(x)) {
                if !out.contains(x) {
                    out.push(x.clone());
                }
            }
            if c.field == "watchers" {
                // Only people who may still watch the task come back.
                let pid = row["project_id"].as_str().unwrap_or_default().to_string();
                let now = ids(&row["watchers"]);
                let mut kept = Vec::new();
                for x in out {
                    if now.contains(&x) || task::person_problem(w, &x, &pid)?.is_none() {
                        kept.push(x);
                    }
                }
                out = kept;
            }
            if c.field == "labels" {
                // Only labels still live in the task's project come back.
                let pid = row["project_id"].as_str().unwrap_or_default().to_string();
                let mut kept = Vec::new();
                for l in out {
                    let ok: Option<i64> =
                        w.tx.query_row(
                            "SELECT 1 FROM label WHERE id = ?1 AND project_id = ?2 AND deleted_at IS NULL",
                            [&l, &pid],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if ok.is_some() {
                        kept.push(l);
                    }
                }
                out = kept;
            }
            Value::Array(out.into_iter().map(Value::String).collect())
        } else {
            c.old.clone()
        };
        new.insert(c.field.clone(), value);
    }
    // Deleted now, and still after the revert: refused if it was deleted
    // after the event, so the event was made on a live row.
    if !moving
        && !row.get("deleted_at").unwrap_or(&Value::Null).is_null()
        && !new.get("deleted_at").unwrap_or(&Value::Null).is_null()
        && changed_by(w, e, "deleted_at")?.is_some()
    {
        return Err(Error::Refused(restore_first(w, e)?));
    }
    check_rules(w, e, &row, &new)?;
    let changes = fields::diff(&cols, &row, &new);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, &e.entity_type, &cols, &e.entity_id, &changes, &w.at)?;
    let pid = project_of(w, e, &new)?;
    w.event(&e.entity_type, &e.entity_id, pid.as_deref(), "reverted", &changes)?;
    // New planned dates push successors, as any date change does (contract,
    // docs/dev/SLICES.md); the pushes land in this same batch.
    if e.entity_type == "task" && changes.iter().any(|c| c.field == "planned_start" || c.field == "planned_end") {
        crate::features::schedule::push_from(w, &e.entity_id)?;
    }
    Ok(())
}

/// Moves a task back to the project it left, with its old key, status,
/// labels, parent and place.
fn move_back(w: &mut W<'_>, e: &Ev, moving: &HashSet<String>) -> Result<()> {
    let row = fields::read(w.tx, "task", fields::TASK, &e.entity_id)?.ok_or(Error::NotFound("task"))?;
    let mut new = row.clone();
    for c in &e.changes {
        if fields::TASK.iter().any(|x| x.name == c.field) && c.field != "deleted_at" {
            new.insert(c.field.clone(), c.old.clone());
        }
    }
    let from = row["project_id"].as_str().unwrap_or_default().to_string();
    let to = new["project_id"].as_str().unwrap_or_default().to_string();
    if from == to {
        return update_back(w, &Ev { action: "updated".into(), ..e.clone() }, true);
    }
    let target = fields::read(w.tx, "project", fields::PROJECT, &to)?.ok_or(Error::NotFound("project"))?;
    if !target["deleted_at"].is_null() {
        return Err(Error::Refused("The project it came from is deleted; restore it first".into()));
    }
    // The old key comes back unless another task holds that number now.
    let taken: Option<String> =
        w.tx.query_row(
            "SELECT id FROM task WHERE project_id = ?1 AND number = ?2 AND id <> ?3",
            rusqlite::params![to, new["number"].as_i64().unwrap_or(0), e.entity_id],
            |r| r.get(0),
        )
        .optional()?;
    if taken.is_some() || new["number"].is_null() {
        let n: i64 = w.tx.query_row(
            "UPDATE project SET next_task_number = next_task_number + 1 WHERE id = ?1 RETURNING next_task_number - 1",
            [&to],
            |r| r.get(0),
        )?;
        new.insert("number".into(), Value::from(n));
    }
    let statuses: Vec<String> = target["statuses"]
        .as_array()
        .map(|a| a.iter().filter_map(|s| s["id"].as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    if !new["status"].as_str().is_some_and(|s| statuses.iter().any(|x| x == s))
        && let Some(first) = statuses.first()
    {
        new.insert("status".into(), Value::String(first.clone()));
    }
    let mut kept = Vec::new();
    for l in ids(&new["labels"]) {
        let ok: Option<i64> = w
            .tx
            .query_row("SELECT 1 FROM label WHERE id = ?1 AND project_id = ?2 AND deleted_at IS NULL", [&l, &to], |r| {
                r.get(0)
            })
            .optional()?;
        if ok.is_some() {
            kept.push(Value::String(l));
        }
    }
    new.insert("labels".into(), Value::Array(kept));
    if let Some(p) = new["parent_id"].as_str().map(str::to_string) {
        let parent = fields::read(w.tx, "task", fields::TASK, &p)?;
        let fine =
            parent.as_ref().is_some_and(|t| t["project_id"].as_str() == Some(to.as_str()) || moving.contains(&p));
        if !fine {
            new.insert("parent_id".into(), Value::Null);
        } else if new["deleted_at"].is_null() && parent.is_some_and(|t| !t["deleted_at"].is_null()) {
            // Never a live task under a deleted one, as update and restore keep it.
            return Err(Error::Refused("The old parent task is deleted; restore it first".into()));
        }
    }
    check_task_row(w, &e.entity_id, &new, moving)?;
    let changes = fields::diff(fields::TASK, &row, &new);
    fields::apply(w.tx, "task", fields::TASK, &e.entity_id, &changes, &w.at)?;
    w.event("task", &e.entity_id, Some(&from), "left_project", &changes)?;
    w.event("task", &e.entity_id, Some(&to), "moved", &changes)?;
    Ok(())
}

pub fn revert(w: &mut W<'_>, reference: &str, batch: bool, confirm: bool) -> Result<RevertOutcome> {
    require_workspace(w)?;
    let target = load_event(w, reference)?;
    // When reverting the whole batch of a project merge-import, hand it to
    // the merge-import engine so it undoes the import cleanly (newest first,
    // placeholder checks, import_batch record).
    if batch
        && let Some(b) = target.batch_id.as_deref()
        && crate::features::merge_import::service::is_import_batch(w.tx, b)?
    {
        let u = crate::features::merge_import::service::undo_import(w, b, confirm)?;
        return Ok(if u.undone {
            RevertOutcome {
                reverted: true,
                conflicts: u.conflicts,
                batch_id: Some(w.batch_id.clone()),
                message: (!u.kept_people.is_empty()).then(|| {
                    format!(
                        "The import was undone. Kept {} because rows made here still name them.",
                        u.kept_people.join(", ")
                    )
                }),
            }
        } else {
            RevertOutcome {
                reverted: false,
                conflicts: u.conflicts,
                batch_id: None,
                message: Some("Some values have changed since this import. Nothing was changed yet.".into()),
            }
        });
    }
    let mut evs = match (&target.batch_id, batch, kind(&target)) {
        (Some(b), true, _) => batch_events(w, b)?,
        // A move is reverted whole: the task and the subtasks that went with it.
        (Some(b), false, Kind::Move) => batch_events(w, b)?.into_iter().filter(|e| kind(e) == Kind::Move).collect(),
        _ => vec![target.clone()],
    };
    // Copied events from a project merge-import must belong to a live import
    // and only name rows that came from that source.
    for e in evs.iter().filter(|e| e.origin_event_id.is_some()) {
        crate::features::merge_import::service::check_imported_event(w.tx, &e.id)?;
    }
    let mut skipped = 0;
    evs.retain(|e| {
        let keep = !NOT_UNDOABLE.contains(&e.entity_type.as_str())
            && cols_of(&e.entity_type).is_some()
            && !(e.entity_type == "workspace" && kind(e) == Kind::Create);
        if !keep {
            skipped += 1;
        }
        keep
    });
    if evs.is_empty() {
        return Err(Error::Refused(
            "Sign-in and access changes are logged but can't be reverted, and nor can setting up the workspace.".into(),
        ));
    }
    // A move is two events with the same changes: revert it once per task.
    let mut moved_once: HashSet<String> = HashSet::new();
    evs.retain(|e| kind(e) != Kind::Move || moved_once.insert(e.entity_id.clone()));
    let moving: HashSet<String> = moved_once;

    // Only its author changes a comment, a revert included.
    for e in evs.iter().filter(|e| e.entity_type == "comment") {
        if let Some(c) = fields::read(w.tx, "comment", fields::COMMENT, &e.entity_id)? {
            super::comments::check_author(w, &c)?;
        }
    }
    let restoring: HashSet<String> = evs
        .iter()
        .filter(|e| e.entity_type == "task" && kind(e) == Kind::Delete)
        .map(|e| e.entity_id.clone())
        .collect();

    let found = conflicts(w, &evs)?;
    if !found.is_empty() && !confirm {
        return Ok(RevertOutcome {
            reverted: false,
            conflicts: found,
            batch_id: None,
            message: Some("Some values have changed since this event. Nothing was changed yet.".into()),
        });
    }
    for e in &evs {
        match kind(e) {
            Kind::Create | Kind::Restore => remove(w, e)?,
            Kind::Delete => bring_back(w, e, batch, &restoring)?,
            Kind::Move => move_back(w, e, &moving)?,
            Kind::Update => update_back(w, e, false)?,
        }
    }
    if w.events.is_empty() {
        return Ok(RevertOutcome {
            reverted: false,
            conflicts: found,
            batch_id: None,
            message: Some("Nothing to revert: everything is already as it was before.".into()),
        });
    }
    w.tx.execute(
        "INSERT INTO revert_link (batch_id, source_event_id, whole_batch, created_at) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![w.batch_id, target.id, batch, w.at],
    )?;
    Ok(RevertOutcome {
        reverted: true,
        conflicts: found,
        batch_id: Some(w.batch_id.clone()),
        message: (skipped > 0)
            .then(|| format!("{skipped} sign-in or access change(s) in the batch were left as they are.")),
    })
}
