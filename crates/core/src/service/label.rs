//! A project's labels. Tasks hold label ids; deleting a label (soft) takes
//! it off its tasks in the same batch, one task event each.

use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Change, W, fields, project, require_workspace};
use crate::clock;
use crate::error::{Error, Result, invalid};

pub const LABEL_COLOURS: &[&str] = &["#DCD3EC", "#CFE0D8", "#F1D4C2", "#CBDDF0", "#E8D9C4", "#FBE3CF"];

#[derive(Debug, Deserialize)]
pub struct NewLabel {
    pub name: String,
    #[serde(default)]
    pub colour: Option<String>,
}

fn clean(name: &str) -> Result<String> {
    let t = name.trim();
    if t.is_empty() || t.chars().count() > 40 {
        return Err(invalid("A label name is 1 to 40 characters"));
    }
    if t.chars().any(char::is_control) {
        return Err(invalid("A label name has no control characters"));
    }
    Ok(t.to_string())
}

fn check_colour(c: &str) -> Result<()> {
    if c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|x| x.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(invalid("A colour is #RRGGBB"))
    }
}

/// A live label of `project_id` with this name, case-insensitively.
pub(crate) fn find_by_name(w: &W<'_>, project_id: &str, name: &str) -> Result<Option<String>> {
    Ok(w.tx
        .query_row(
            "SELECT id FROM label WHERE project_id = ?1 AND deleted_at IS NULL AND lower(name) = lower(?2)",
            [project_id, name],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn load(w: &W<'_>, id: &str) -> Result<Map<String, Value>> {
    fields::read(w.tx, "label", fields::LABEL, id)?.ok_or(Error::NotFound("label"))
}

pub fn create(w: &mut W<'_>, project_id: &str, input: &NewLabel) -> Result<String> {
    require_workspace(w)?;
    let proj = project::load(w, project_id)?;
    if !proj["deleted_at"].is_null() {
        return Err(Error::Refused("That project is deleted".into()));
    }
    let name = clean(&input.name)?;
    if find_by_name(w, project_id, &name)?.is_some() {
        return Err(Error::Conflict(format!("This project already has a label called {name}")));
    }
    let n: i64 = w.tx.query_row("SELECT count(*) FROM label WHERE project_id = ?1", [project_id], |r| r.get(0))?;
    let colour = input.colour.clone().unwrap_or_else(|| LABEL_COLOURS[n as usize % LABEL_COLOURS.len()].to_string());
    check_colour(&colour)?;
    let id = clock::new_id();
    let row: Map<String, Value> = json!({ "project_id": project_id, "name": name, "colour": colour })
        .as_object()
        .cloned()
        .expect("object");
    fields::insert(
        w.tx,
        "label",
        fields::LABEL,
        &row,
        &[
            ("id", id.clone().into()),
            ("workspace_id", w.workspace_id.clone().into()),
            ("created_at", w.at.clone().into()),
            ("updated_at", w.at.clone().into()),
        ],
    )?;
    w.event("label", &id, Some(project_id), "created", &fields::created(fields::LABEL, &row))?;
    Ok(id)
}

pub fn update(w: &mut W<'_>, id: &str, patch: &Map<String, Value>) -> Result<()> {
    require_workspace(w)?;
    let old = load(w, id)?;
    if !old["deleted_at"].is_null() {
        return Err(Error::Refused("That label is deleted".into()));
    }
    let project_id = old["project_id"].as_str().unwrap_or_default().to_string();
    let mut new = old.clone();
    for (k, v) in patch {
        match k.as_str() {
            "name" => {
                let name = clean(v.as_str().ok_or_else(|| invalid("name must be text"))?)?;
                if find_by_name(w, &project_id, &name)?.is_some_and(|other| other != id) {
                    return Err(Error::Conflict(format!("This project already has a label called {name}")));
                }
                new.insert(k.clone(), Value::String(name));
            }
            "colour" => {
                let c = v.as_str().ok_or_else(|| invalid("colour must be text"))?;
                check_colour(c)?;
                new.insert(k.clone(), v.clone());
            }
            other => return Err(invalid(format!("{other} cannot be changed here"))),
        }
    }
    let changes = fields::diff(fields::LABEL, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, "label", fields::LABEL, id, &changes, &w.at)?;
    w.event("label", id, Some(&project_id), "updated", &changes)?;
    Ok(())
}

/// Deletes the label and takes it off every task that has it.
pub fn delete(w: &mut W<'_>, id: &str) -> Result<()> {
    require_workspace(w)?;
    let old = load(w, id)?;
    if !old["deleted_at"].is_null() {
        return Ok(());
    }
    let project_id = old["project_id"].as_str().unwrap_or_default().to_string();
    let tagged: Vec<String> = {
        let mut stmt = w.tx.prepare(
            "SELECT t.id FROM task t, json_each(t.labels) j WHERE t.project_id = ?1 AND j.value = ?2",
        )?;
        stmt.query_map([&project_id, id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    for tid in tagged {
        let t = fields::read(w.tx, "task", fields::TASK, &tid)?.ok_or(Error::NotFound("task"))?;
        let labels: Vec<Value> = t["labels"].as_array().cloned().unwrap_or_default();
        let kept: Vec<Value> = labels.iter().filter(|v| v.as_str() != Some(id)).cloned().collect();
        let changes = vec![Change { field: "labels".into(), old: Value::Array(labels), new: Value::Array(kept) }];
        fields::apply(w.tx, "task", fields::TASK, &tid, &changes, &w.at)?;
        w.event("task", &tid, Some(&project_id), "updated", &changes)?;
    }
    let changes = vec![Change { field: "deleted_at".into(), old: Value::Null, new: Value::String(w.at.clone()) }];
    fields::apply(w.tx, "label", fields::LABEL, id, &changes, &w.at)?;
    w.event("label", id, Some(&project_id), "deleted", &changes)?;
    Ok(())
}

/// Checks a task's label list: live labels of its project, no repeats.
pub(crate) fn check_task_labels(w: &W<'_>, project_id: &str, v: &Value) -> Result<Value> {
    let arr = v.as_array().ok_or_else(|| invalid("labels is a list of label ids"))?;
    let mut out: Vec<Value> = Vec::new();
    for item in arr {
        let id = item.as_str().ok_or_else(|| invalid("labels is a list of label ids"))?;
        let ok: Option<String> = w
            .tx
            .query_row(
                "SELECT id FROM label WHERE id = ?1 AND project_id = ?2 AND deleted_at IS NULL",
                [id, project_id],
                |r| r.get(0),
            )
            .optional()?;
        if ok.is_none() {
            return Err(invalid("a label is not one of this project's labels"));
        }
        if !out.iter().any(|o| o.as_str() == Some(id)) {
            out.push(Value::String(id.to_string()));
        }
    }
    Ok(Value::Array(out))
}

/// The labels a moved task carries into `to_project`: matched by name, and
/// created there when missing (each a label event in the same batch).
pub(crate) fn carry_over(w: &mut W<'_>, labels: &Value, to_project: &str) -> Result<Value> {
    let mut out = Vec::new();
    for item in labels.as_array().cloned().unwrap_or_default() {
        let Some(id) = item.as_str() else { continue };
        let Some(old) = fields::read(w.tx, "label", fields::LABEL, id)? else { continue };
        let name = old["name"].as_str().unwrap_or_default().to_string();
        let target = match find_by_name(w, to_project, &name)? {
            Some(t) => t,
            None => create(w, to_project, &NewLabel { name, colour: old["colour"].as_str().map(str::to_string) })?,
        };
        if !out.iter().any(|o: &Value| o.as_str() == Some(target.as_str())) {
            out.push(Value::String(target));
        }
    }
    Ok(Value::Array(out))
}
