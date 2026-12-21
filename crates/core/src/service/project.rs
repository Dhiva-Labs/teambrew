//! Projects: create, edit, delete (soft) and restore.

use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{W, fields, require_workspace, sortkey};
use crate::clock;
use crate::error::{Error, Result, invalid};

pub const PROJECT_STATUSES: &[&str] = &["planned", "active", "on_hold", "done", "archived"];

/// The status columns a new project starts with. `category` drives the
/// result date: entering a "done" status sets completed_at.
pub fn default_statuses() -> Value {
    json!([
        { "id": "planned", "name": "Planned", "category": "todo" },
        { "id": "in_progress", "name": "In progress", "category": "active" },
        { "id": "done", "name": "Done", "category": "done" }
    ])
}

#[derive(Debug, Deserialize)]
pub struct NewProject {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub colour: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

pub const PROJECT_COLOURS: &[&str] = &["#3A63C9", "#E59A5B", "#23756B", "#B9A2EA", "#B3261E", "#5E5A52"];

pub fn check_key(key: &str) -> Result<()> {
    let ok = (2..=6).contains(&key.len())
        && key.starts_with(|c: char| c.is_ascii_uppercase())
        && key.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    if !ok {
        return Err(invalid("A project key is 2 to 6 capital letters or digits, starting with a letter"));
    }
    Ok(())
}

fn check_colour(c: &str) -> Result<()> {
    let ok = c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|x| x.is_ascii_hexdigit());
    if !ok {
        return Err(invalid("A colour is #RRGGBB"));
    }
    Ok(())
}

fn check_text(v: &str, what: &str, max: usize, required: bool) -> Result<()> {
    if required && v.trim().is_empty() {
        return Err(invalid(format!("{what} is required")));
    }
    if v.chars().count() > max {
        return Err(invalid(format!("{what} is longer than {max} characters")));
    }
    Ok(())
}

fn key_taken(w: &W<'_>, key: &str, except: Option<&str>) -> Result<bool> {
    let other: Option<String> = w
        .tx
        .query_row("SELECT id FROM project WHERE workspace_id = ?1 AND key = ?2", [&w.workspace_id, key], |r| r.get(0))
        .optional()?;
    Ok(matches!(other, Some(id) if Some(id.as_str()) != except))
}

pub fn create(w: &mut W<'_>, input: &NewProject) -> Result<String> {
    require_workspace(w)?;
    let key = input.key.trim().to_ascii_uppercase();
    check_key(&key)?;
    check_text(&input.name, "Name", 120, true)?;
    if key_taken(w, &key, None)? {
        return Err(Error::Conflict(format!("The key {key} is already used by another project")));
    }
    let colour = input.colour.clone().unwrap_or_else(|| PROJECT_COLOURS[0].to_string());
    check_colour(&colour)?;
    let status = input.status.clone().unwrap_or_else(|| "active".into());
    if !PROJECT_STATUSES.contains(&status.as_str()) {
        return Err(invalid("unknown project status"));
    }
    let description = input.description.clone().unwrap_or_default();
    check_text(&description, "Description", 20_000, false)?;
    let last: Option<String> =
        w.tx.query_row("SELECT max(sort_key) FROM project WHERE workspace_id = ?1", [&w.workspace_id], |r| r.get(0))?;
    let id = clock::new_id();
    let row: Map<String, Value> = json!({
        "key": key,
        "name": input.name.trim(),
        "colour": colour,
        "status": status,
        "lead_id": w.actor_id,
        "description": description,
        "statuses": default_statuses(),
        "sort_key": sortkey::between(last.as_deref(), None),
        "auto_schedule": false,
    })
    .as_object()
    .cloned()
    .expect("object");
    fields::insert(
        w.tx,
        "project",
        fields::PROJECT,
        &row,
        &[
            ("id", id.clone().into()),
            ("workspace_id", w.workspace_id.clone().into()),
            ("created_at", w.at.clone().into()),
            ("updated_at", w.at.clone().into()),
        ],
    )?;
    w.event("project", &id, Some(&id), "created", &fields::created(fields::PROJECT, &row))?;
    Ok(id)
}

pub(crate) fn load(w: &W<'_>, id: &str) -> Result<Map<String, Value>> {
    fields::read(w.tx, "project", fields::PROJECT, id)?.ok_or(Error::NotFound("project"))
}

/// Fields a person may edit directly.
const EDITABLE: &[&str] =
    &["key", "name", "colour", "description", "status", "lead_id", "auto_schedule", "require_review"];

pub fn update(w: &mut W<'_>, id: &str, patch: &Map<String, Value>) -> Result<()> {
    require_workspace(w)?;
    let old = load(w, id)?;
    if !old["deleted_at"].is_null() {
        return Err(Error::Refused("Restore the project before editing it".into()));
    }
    let mut new = old.clone();
    for (k, v) in patch {
        if !EDITABLE.contains(&k.as_str()) {
            return Err(invalid(format!("{k} cannot be changed here")));
        }
        match k.as_str() {
            "key" => {
                let key = v.as_str().ok_or_else(|| invalid("key must be text"))?.trim().to_ascii_uppercase();
                check_key(&key)?;
                if key_taken(w, &key, Some(id))? {
                    return Err(Error::Conflict(format!("The key {key} is already used by another project")));
                }
                new.insert(k.clone(), Value::String(key));
            }
            "name" => {
                let s = v.as_str().ok_or_else(|| invalid("name must be text"))?;
                check_text(s, "Name", 120, true)?;
                new.insert(k.clone(), Value::String(s.trim().to_string()));
            }
            "colour" => {
                let s = v.as_str().ok_or_else(|| invalid("colour must be text"))?;
                check_colour(s)?;
                new.insert(k.clone(), v.clone());
            }
            "description" => {
                let s = v.as_str().ok_or_else(|| invalid("description must be text"))?;
                check_text(s, "Description", 20_000, false)?;
                new.insert(k.clone(), v.clone());
            }
            "status" => {
                let s = v.as_str().ok_or_else(|| invalid("status must be text"))?;
                if !PROJECT_STATUSES.contains(&s) {
                    return Err(invalid("unknown project status"));
                }
                new.insert(k.clone(), v.clone());
            }
            "lead_id" => {
                if let Some(uid) = v.as_str() {
                    let found: Option<String> =
                        w.tx.query_row("SELECT id FROM user WHERE id = ?1 AND deleted_at IS NULL", [uid], |r| r.get(0))
                            .optional()?;
                    if found.is_none() {
                        return Err(invalid("the lead must be a person in this workspace"));
                    }
                } else if !v.is_null() {
                    return Err(invalid("lead_id must be text or null"));
                }
                new.insert(k.clone(), v.clone());
            }
            "auto_schedule" => {
                let b = v.as_bool().ok_or_else(|| invalid("auto_schedule is true or false"))?;
                new.insert(k.clone(), Value::Bool(b));
            }
            "require_review" => {
                let b = v.as_bool().ok_or_else(|| invalid("require_review is true or false"))?;
                new.insert(k.clone(), Value::Bool(b));
            }
            _ => unreachable!(),
        }
    }
    let changes = fields::diff(fields::PROJECT, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, "project", fields::PROJECT, id, &changes, &w.at)?;
    w.event("project", id, Some(id), "updated", &changes)?;
    if let Some(c) = changes.iter().find(|c| c.field == "lead_id") {
        named_lead(w, id, c.new.as_str())?;
    }
    Ok(())
}

/// Keeps Members to a lead named through the project, so the header and
/// Members never disagree. A row that says otherwise becomes a lead row;
/// someone with no row, named while others have lead rows, is given one
/// (it was asked for). A guest with no row is never let in this way: the
/// name goes back to Members. Naming nobody leaves the name to Members.
fn named_lead(w: &mut W<'_>, project_id: &str, lead: Option<&str>) -> Result<()> {
    use crate::features::server::roles::ProjectRole;
    use crate::features::server::service::{set_membership, sync_lead};
    let pid = project_id.to_string();
    let Some(lead) = lead.map(str::to_string) else { return sync_lead(w, &pid, None) };
    let role: String = w.tx.query_row("SELECT role FROM user WHERE id = ?1", [&lead], |r| r.get(0))?;
    let row: Option<String> =
        w.tx.query_row(
            "SELECT role FROM membership WHERE project_id = ?1 AND user_id = ?2 AND deleted_at IS NULL",
            [&pid, &lead],
            |r| r.get(0),
        )
        .optional()?;
    let other_leads = w
        .tx
        .query_row(
            "SELECT 1 FROM membership WHERE project_id = ?1 AND role = 'lead' AND deleted_at IS NULL AND user_id != ?2 LIMIT 1",
            [&pid, &lead],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    match row {
        Some(r) if r != "lead" => set_membership(w, &pid, &lead, Some(ProjectRole::Lead)),
        None if role == "guest" => sync_lead(w, &pid, Some(&lead)),
        None if other_leads => set_membership(w, &pid, &lead, Some(ProjectRole::Lead)),
        _ => Ok(()),
    }
}

pub fn set_deleted(w: &mut W<'_>, id: &str, deleted: bool) -> Result<()> {
    require_workspace(w)?;
    let old = load(w, id)?;
    let is_deleted = !old["deleted_at"].is_null();
    if is_deleted == deleted {
        return Ok(());
    }
    let new_value = if deleted { Value::String(w.at.clone()) } else { Value::Null };
    let changes = vec![super::Change { field: "deleted_at".into(), old: old["deleted_at"].clone(), new: new_value }];
    fields::apply(w.tx, "project", fields::PROJECT, id, &changes, &w.at)?;
    w.event("project", id, Some(id), if deleted { "deleted" } else { "restored" }, &changes)?;
    Ok(())
}

/// The status entries of a project, as stored.
pub(crate) fn statuses(project: &Map<String, Value>) -> Vec<(String, String)> {
    project["statuses"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| Some((s.get("id")?.as_str()?.to_string(), s.get("category")?.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}
