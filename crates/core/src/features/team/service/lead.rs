//! Team roles and a lead's follow-ups (docs/dev/PLAN-reports-roles.md,
//! parts A and C): a project's members, the workspace's permissions for the
//! sensitive actions, "Ask the lead" requests and nudges.
//!
//! Members and permissions are content (`membership`, `workspace`) and are
//! written like every other content change. Requests and nudges live in the
//! slice's own tables (`access_request`, `follow_up`), which are not content,
//! but every change to them is still logged, as `access_request` and
//! `follow_up` events. An approved request runs as the approver's command:
//! the change itself and the request's "approved" are one batch, so History
//! shows who asked and who approved.

use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::clock;
use crate::error::{Error, Result, invalid};
use crate::features::server::roles::{self, Action, ProjectRole};
use crate::service::{Change, W, fields, require_workspace, task};

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn project_id_of(w: &W<'_>, id_or_key: &str) -> Result<String> {
    w.tx.query_row(
        "SELECT id FROM project WHERE (id = ?1 OR key = ?1) AND deleted_at IS NULL LIMIT 1",
        [id_or_key],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(Error::NotFound("project"))
}

/// The actor as a principal; None for the system (which is not limited).
fn principal(w: &W<'_>) -> Result<Option<roles::Principal>> {
    let Some(id) = w.actor_id.clone() else { return Ok(None) };
    if id == crate::service::SERVER_ADMIN {
        return Ok(None);
    }
    let actor = crate::service::Actor { user_id: Some(id), via: crate::service::Via::System, agent: None };
    match roles::principal_for(w.tx, &actor)? {
        Some(p) => Ok(Some(p)),
        None => Err(Error::Forbidden("Sign in first.".into())),
    }
}

fn require_lead(w: &W<'_>, project_id: &str, message: &str) -> Result<()> {
    if let Some(p) = principal(w)?
        && roles::project_role(w.tx, &p, project_id)? != Some(ProjectRole::Lead)
    {
        return Err(Error::Forbidden(message.into()));
    }
    Ok(())
}

// --- Members ---

/// Gives a person a role in a project (lead, editor, commenter or viewer),
/// or takes them off it (None). Only the project's lead (owners and admins
/// lead every project) sets roles.
pub fn set_member(w: &mut W<'_>, project: &str, user_id: &str, role: Option<&str>) -> Result<()> {
    require_workspace(w)?;
    let pid = project_id_of(w, project)?;
    require_lead(w, &pid, "Only the project lead can change who is in this project.")?;
    let role = match role {
        None => None,
        Some(r) => Some(ProjectRole::parse(r).ok_or_else(|| invalid("A role is lead, editor, commenter or viewer"))?),
    };
    let found: Option<String> =
        w.tx.query_row("SELECT role FROM user WHERE id = ?1 AND deleted_at IS NULL", [user_id], |r| r.get(0))
            .optional()?;
    let Some(ws_role) = found else { return Err(Error::NotFound("person")) };
    if ws_role == "owner" && role.is_some_and(|r| r < ProjectRole::Lead) {
        return Err(invalid("The workspace owner leads every project"));
    }
    crate::features::server::service::set_membership(w, &pid, user_id, role)
}

// --- Permissions ---

/// Changes who may do the sensitive actions. `patch` maps an action to a
/// list of who (editor, lead, manager, admin), or to null for its default.
/// Owners and admins only.
pub fn set_permissions(w: &mut W<'_>, patch: &Map<String, Value>) -> Result<()> {
    require_workspace(w)?;
    if let Some(p) = principal(w)? {
        roles::require_workspace(&p, roles::WsRole::Admin).map_err(|d| Error::Forbidden(d.0))?;
    }
    let ws = w.workspace_id.clone();
    let old = fields::read(w.tx, "workspace", fields::WORKSPACE, &ws)?.ok_or(Error::NotFound("workspace"))?;
    let mut set: Map<String, Value> = old.get("permissions").and_then(Value::as_object).cloned().unwrap_or_default();
    for (k, v) in patch {
        let action = Action::parse(k).ok_or_else(|| invalid(format!("{k} is not one of the sensitive actions")))?;
        match v {
            Value::Null => {
                set.remove(action.key());
            }
            Value::Array(list) => {
                let mut who: Vec<Value> = Vec::new();
                for x in list {
                    let s = x.as_str().ok_or_else(|| invalid("Say who as a list: editor, lead, manager, admin"))?;
                    if !roles::WHO.iter().any(|(w, _)| *w == s) {
                        return Err(invalid(format!("{s} is not editor, lead, manager or admin")));
                    }
                    if !who.contains(x) {
                        who.push(x.clone());
                    }
                }
                // Back to the default: keep no override.
                let default: Vec<Value> = action.default_who().iter().map(|s| json!(s)).collect();
                let same = who.len() == default.len() && who.iter().all(|x| default.contains(x));
                if same {
                    set.remove(action.key());
                } else {
                    set.insert(action.key().into(), Value::Array(who));
                }
            }
            _ => return Err(invalid("Say who as a list: editor, lead, manager, admin")),
        }
    }
    let mut new = old.clone();
    new.insert("permissions".into(), if set.is_empty() { Value::Null } else { Value::Object(set) });
    let changes = fields::diff(fields::WORKSPACE, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, "workspace", fields::WORKSPACE, &ws, &changes, &w.at)?;
    w.event("workspace", &ws, None, "updated", &changes)?;
    Ok(())
}

// --- Requests ("Ask the lead") ---

pub const REQUEST_KINDS: &[&str] = &["assign", "move"];

#[derive(Debug, Deserialize)]
pub struct NewRequest {
    pub kind: String,
    /// The task, by key or id.
    pub task: String,
    /// assign: {"assignee_id": id or null}; move: {"project_id": id or key}.
    #[serde(default)]
    pub payload: Map<String, Value>,
    #[serde(default)]
    pub note: Option<String>,
}

const REQUEST_COLS: &[&str] =
    &["project_id", "task_id", "kind", "payload", "note", "requested_by", "status", "decided_by", "decided_at"];

fn request_row(w: &W<'_>, id: &str) -> Result<Map<String, Value>> {
    w.tx.query_row(
        "SELECT project_id, task_id, kind, payload, note, requested_by, status, decided_by, decided_at
         FROM access_request WHERE id = ?1",
        [id],
        |r| {
            let mut m = Map::new();
            for (i, name) in REQUEST_COLS.iter().enumerate() {
                let v = if *name == "payload" {
                    let s: String = r.get(i)?;
                    serde_json::from_str(&s).unwrap_or(Value::Object(Map::new()))
                } else {
                    r.get::<_, Option<String>>(i)?.map(Value::String).unwrap_or(Value::Null)
                };
                m.insert(name.to_string(), v);
            }
            Ok(m)
        },
    )
    .optional()?
    .ok_or(Error::NotFound("request"))
}

fn changes_between(old: &Map<String, Value>, new: &Map<String, Value>) -> Vec<Change> {
    REQUEST_COLS
        .iter()
        .filter_map(|k| {
            let o = old.get(*k).cloned().unwrap_or(Value::Null);
            let n = new.get(*k).cloned().unwrap_or(Value::Null);
            (o != n).then(|| Change { field: k.to_string(), old: o, new: n })
        })
        .collect()
}

/// Checks what a request asks for, and gives it back in its stored form.
fn clean_payload(w: &W<'_>, kind: &str, task_row: &Map<String, Value>, p: &Map<String, Value>) -> Result<Value> {
    let pid = task_row["project_id"].as_str().unwrap_or_default();
    match kind {
        "assign" => {
            let to = p.get("assignee_id").cloned().unwrap_or(Value::Null);
            match &to {
                Value::Null => {}
                Value::String(uid) => task::check_person(w, uid, pid)?,
                _ => return Err(invalid("assignee_id must be a person's id or null")),
            }
            if task_row.get("assignee_id") == Some(&to) {
                return Err(invalid("The task is already assigned that way"));
            }
            Ok(json!({ "assignee_id": to }))
        }
        "move" => {
            let to = p.get("project_id").and_then(Value::as_str).ok_or_else(|| invalid("Say which project"))?;
            let to = project_id_of(w, to)?;
            if to == pid {
                return Err(invalid("The task is already in that project"));
            }
            Ok(json!({ "project_id": to }))
        }
        _ => Err(invalid("A request is to assign or to move a task")),
    }
}

/// Asks the people who may do it for a change the actor may not make. They
/// are notified, and approve it in one click.
pub fn ask(w: &mut W<'_>, input: &NewRequest) -> Result<String> {
    require_workspace(w)?;
    if !REQUEST_KINDS.contains(&input.kind.as_str()) {
        return Err(invalid("A request is to assign or to move a task"));
    }
    let Some(me) = w.actor_id.clone() else { return Err(Error::Refused("Set up the workspace first.".into())) };
    let tid = crate::service::query::task(w.tx, &input.task)?.id;
    roles::check_task(w.tx, &actor_of(&me), &tid, ProjectRole::Editor)?;
    let row = task::load(w, &tid)?;
    if !row["deleted_at"].is_null() {
        return Err(Error::Refused("Restore the task first".into()));
    }
    let payload = clean_payload(w, &input.kind, &row, &input.payload)?;
    let pid = row["project_id"].as_str().unwrap_or_default().to_string();
    let open: Option<String> =
        w.tx.query_row(
            "SELECT id FROM access_request WHERE task_id = ?1 AND kind = ?2 AND requested_by = ?3 AND status = 'open'",
            rusqlite::params![tid, input.kind, me],
            |r| r.get(0),
        )
        .optional()?;
    if open.is_some() {
        return Err(Error::Conflict("You already asked for this; it is waiting for the lead.".into()));
    }
    let note = match input.note.as_deref().map(str::trim) {
        Some(n) if n.chars().count() > 500 => return Err(invalid("A note is at most 500 characters")),
        Some(n) if !n.is_empty() => Value::String(n.to_string()),
        _ => Value::Null,
    };
    let id = clock::new_id();
    w.tx.execute(
        "INSERT INTO access_request (id, workspace_id, project_id, task_id, kind, payload, note, requested_by, status,
           created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'open', ?9, ?9)",
        rusqlite::params![id, w.workspace_id, pid, tid, input.kind, payload.to_string(), note.as_str(), me, w.at],
    )?;
    let new = request_row(w, &id)?;
    let changes = changes_between(&Map::new(), &new);
    w.event("access_request", &id, Some(&pid), "created", &changes)?;
    Ok(id)
}

fn actor_of(id: &str) -> crate::service::Actor {
    crate::service::Actor { user_id: Some(id.to_string()), via: crate::service::Via::System, agent: None }
}

/// Approves (and makes) or declines a request. Only someone who may make
/// the change decides it.
pub fn decide(w: &mut W<'_>, id: &str, approve: bool) -> Result<()> {
    require_workspace(w)?;
    let old = request_row(w, id)?;
    if old["status"] != "open" {
        return Err(Error::Conflict("That request was already decided.".into()));
    }
    let kind = old["kind"].as_str().unwrap_or_default().to_string();
    let tid = old["task_id"].as_str().unwrap_or_default().to_string();
    let pid = old["project_id"].as_str().unwrap_or_default().to_string();
    let payload = old["payload"].as_object().cloned().unwrap_or_default();
    let me = w.actor_id.clone();
    // The task may have moved since: check where it is now.
    let now_pid = task::load(w, &tid)?["project_id"].as_str().unwrap_or_default().to_string();
    match kind.as_str() {
        "assign" => roles::check_action(w.tx, me.as_deref(), Action::Assign, Some(&now_pid))?,
        "move" => {
            let to = payload.get("project_id").and_then(Value::as_str).unwrap_or_default().to_string();
            for p in [now_pid.as_str(), to.as_str()] {
                roles::check_action(w.tx, me.as_deref(), Action::MoveTask, Some(p))?;
                if let Some(m) = &me {
                    roles::check_project(w.tx, &actor_of(m), p, ProjectRole::Editor)?;
                }
            }
        }
        _ => return Err(invalid("Unknown request")),
    }
    if approve {
        match kind.as_str() {
            "assign" => task::update(w, &tid, &obj(json!({ "assignee_id": payload.get("assignee_id") })))?,
            "move" => {
                let to = payload.get("project_id").and_then(Value::as_str).unwrap_or_default().to_string();
                task::move_to_project(w, &tid, &to)?;
            }
            _ => {}
        }
    }
    let status = if approve { "approved" } else { "declined" };
    w.tx.execute(
        "UPDATE access_request SET status = ?2, decided_by = ?3, decided_at = ?4, updated_at = ?4 WHERE id = ?1",
        rusqlite::params![id, status, me, w.at],
    )?;
    let new = request_row(w, id)?;
    let changes = changes_between(&old, &new);
    w.event("access_request", id, Some(&pid), "updated", &changes)?;
    Ok(())
}

/// The person who asked takes a request back.
pub fn withdraw(w: &mut W<'_>, id: &str) -> Result<()> {
    require_workspace(w)?;
    let old = request_row(w, id)?;
    if old["requested_by"].as_str() != w.actor_id.as_deref() {
        return Err(Error::Forbidden("Only the person who asked can take a request back.".into()));
    }
    if old["status"] != "open" {
        return Err(Error::Conflict("That request was already decided.".into()));
    }
    let pid = old["project_id"].as_str().unwrap_or_default().to_string();
    w.tx.execute(
        "UPDATE access_request SET status = 'withdrawn', updated_at = ?2 WHERE id = ?1",
        rusqlite::params![id, w.at],
    )?;
    let new = request_row(w, id)?;
    w.event("access_request", id, Some(&pid), "updated", &changes_between(&old, &new))?;
    Ok(())
}

// --- Nudges ---

/// Whether the actor may follow up on a task: its project's lead, or the
/// manager of the person it is assigned to.
pub(crate) fn may_follow_up(c: &rusqlite::Connection, actor_id: Option<&str>, task_id: &str) -> Result<bool> {
    let Some(me) = actor_id else { return Ok(true) };
    if me == crate::service::SERVER_ADMIN {
        return Ok(true);
    }
    let Some(p) = roles::principal_for(c, &actor_of(me))? else { return Ok(false) };
    let (pid, assignee): (String, Option<String>) =
        c.query_row("SELECT project_id, assignee_id FROM task WHERE id = ?1", [task_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    if roles::project_role(c, &p, &pid)? == Some(ProjectRole::Lead) {
        return Ok(true);
    }
    let Some(a) = assignee else { return Ok(false) };
    let manager: Option<String> =
        c.query_row("SELECT manager_id FROM user WHERE id = ?1", [&a], |r| r.get(0)).optional()?.flatten();
    Ok(manager.as_deref() == Some(me) && roles::project_role(c, &p, &pid)?.is_some())
}

/// A one-click reminder to the person a task is assigned to. Logged, and
/// they are notified.
pub fn nudge(w: &mut W<'_>, task_ref: &str, note: Option<&str>) -> Result<String> {
    require_workspace(w)?;
    let t = crate::service::query::task(w.tx, task_ref)?;
    if t.deleted_at.is_some() {
        return Err(Error::Refused("Restore the task first".into()));
    }
    if !may_follow_up(w.tx, w.actor_id.as_deref(), &t.id)? {
        return Err(Error::Forbidden(
            "Only the project lead, or the manager of the person it is assigned to, can nudge.".into(),
        ));
    }
    let Some(to) = t.assignee_id.clone() else {
        return Err(invalid("Nobody is assigned to this task yet; assign someone first"));
    };
    if w.actor_id.as_deref() == Some(to.as_str()) {
        return Err(invalid("This task is yours"));
    }
    let note = match note.map(str::trim) {
        Some(n) if n.chars().count() > 500 => return Err(invalid("A note is at most 500 characters")),
        Some(n) if !n.is_empty() => Some(n.to_string()),
        _ => None,
    };
    let id = clock::new_id();
    w.tx.execute(
        "INSERT INTO follow_up (id, workspace_id, project_id, task_id, to_user, by_user, note, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![id, w.workspace_id, t.project_id, t.id, to, w.actor_id, note, w.at],
    )?;
    let mut changes = vec![
        Change { field: "task_id".into(), old: Value::Null, new: json!(t.id) },
        Change { field: "to_user".into(), old: Value::Null, new: json!(to) },
    ];
    if let Some(n) = &note {
        changes.push(Change { field: "note".into(), old: Value::Null, new: json!(n) });
    }
    w.event("follow_up", &id, Some(&t.project_id), "created", &changes)?;
    Ok(id)
}
