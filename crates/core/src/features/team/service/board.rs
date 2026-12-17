//! The Board's moves (a card to another column, or up and down its column)
//! and watching a task. Status changes go through `service::task::update`, so
//! the result date follows the status as it does everywhere else.

use serde_json::{Map, Value, json};

use crate::error::{Error, Result, invalid};
use crate::service::{Change, W, fields, require_workspace, sortkey, task};

fn sort_key_of(w: &W<'_>, project_id: &str, id: &str) -> Result<String> {
    let t = fields::read(w.tx, "task", fields::TASK, id)?.ok_or(Error::NotFound("task"))?;
    if t["project_id"].as_str() != Some(project_id) {
        return Err(invalid("Cards can only be placed next to cards of the same project"));
    }
    Ok(t["sort_key"].as_str().unwrap_or_default().to_string())
}

/// Puts a task in `status` (when given), right after the task `after`, or
/// right before `before`, or at the end. Sort keys are unique only among
/// siblings, so the new key is computed against every task of the project:
/// it lands strictly between `after` and the next key above it.
pub fn place(w: &mut W<'_>, id: &str, status: Option<&str>, after: Option<&str>, before: Option<&str>) -> Result<()> {
    require_workspace(w)?;
    let cur = fields::read(w.tx, "task", fields::TASK, id)?.ok_or(Error::NotFound("task"))?;
    if !cur["deleted_at"].is_null() {
        return Err(Error::Refused("Restore the task before moving it".into()));
    }
    let project_id = cur["project_id"].as_str().unwrap_or_default().to_string();
    if let Some(s) = status
        && cur["status"].as_str() != Some(s)
    {
        let patch: Map<String, Value> = json!({ "status": s }).as_object().cloned().expect("object");
        task::update(w, id, &patch)?;
    }
    let after = after.filter(|a| *a != id);
    let before = before.filter(|b| *b != id);
    // Tasks that share `after`'s key but sort after it (the Board breaks ties
    // by number) must follow the moved card; they get keys after it.
    let mut followers: Vec<(String, Value)> = Vec::new();
    let key = match (after, before) {
        (Some(a), _) => {
            let ak = sort_key_of(w, &project_id, a)?;
            let next: Option<String> = w.tx.query_row(
                "SELECT min(sort_key) FROM task WHERE project_id = ?1 AND sort_key > ?2 AND id <> ?3",
                rusqlite::params![project_id, ak, id],
                |r| r.get(0),
            )?;
            let mut stmt = w.tx.prepare(
                "SELECT id, sort_key FROM task WHERE project_id = ?1 AND sort_key = ?2 AND id <> ?3 AND id <> ?4
                   AND number > (SELECT number FROM task WHERE id = ?4) ORDER BY number",
            )?;
            followers = stmt
                .query_map(rusqlite::params![project_id, ak, id, a], |r| {
                    Ok((r.get::<_, String>(0)?, Value::String(r.get::<_, String>(1)?)))
                })?
                .collect::<rusqlite::Result<_>>()?;
            sortkey::between(Some(&ak), next.as_deref())
        }
        (None, Some(b)) => {
            let bk = sort_key_of(w, &project_id, b)?;
            let prev: Option<String> = w.tx.query_row(
                "SELECT max(sort_key) FROM task WHERE project_id = ?1 AND sort_key < ?2 AND id <> ?3",
                rusqlite::params![project_id, bk, id],
                |r| r.get(0),
            )?;
            sortkey::between(prev.as_deref(), Some(&bk))
        }
        (None, None) => {
            if status.is_some() {
                // A column change alone keeps the card's place.
                return Ok(());
            }
            let last: Option<String> = w.tx.query_row(
                "SELECT max(sort_key) FROM task WHERE project_id = ?1 AND id <> ?2",
                [&project_id, id],
                |r| r.get(0),
            )?;
            sortkey::between(last.as_deref(), None)
        }
    };
    let old = cur["sort_key"].clone();
    if old.as_str() == Some(key.as_str()) {
        return Ok(());
    }
    // Nothing else lies between `after` and the next key up, so the
    // followers stay in the same order against everything else.
    let next_up: Option<String> = match after {
        Some(_) => w.tx.query_row(
            "SELECT min(sort_key) FROM task WHERE project_id = ?1 AND sort_key > ?2",
            rusqlite::params![project_id, key],
            |r| r.get(0),
        )?,
        None => None,
    };
    let changes = vec![Change { field: "sort_key".into(), old, new: Value::String(key.clone()) }];
    fields::apply(w.tx, "task", fields::TASK, id, &changes, &w.at)?;
    w.event("task", id, Some(&project_id), "updated", &changes)?;
    let mut prev = key;
    for (fid, fold) in followers {
        let k = sortkey::between(Some(&prev), next_up.as_deref());
        let changes = vec![Change { field: "sort_key".into(), old: fold, new: Value::String(k.clone()) }];
        fields::apply(w.tx, "task", fields::TASK, &fid, &changes, &w.at)?;
        w.event("task", &fid, Some(&project_id), "updated", &changes)?;
        prev = k;
    }
    Ok(())
}

/// Adds `user_id` to the task's watchers, or takes them off (a set: adding
/// twice or removing someone absent changes nothing).
pub fn set_watching(w: &mut W<'_>, id: &str, user_id: &str, watching: bool) -> Result<()> {
    require_workspace(w)?;
    let cur = fields::read(w.tx, "task", fields::TASK, id)?.ok_or(Error::NotFound("task"))?;
    let mut list: Vec<Value> = cur["watchers"].as_array().cloned().unwrap_or_default();
    let present = list.iter().any(|v| v.as_str() == Some(user_id));
    if present == watching {
        return Ok(());
    }
    if watching {
        list.push(Value::String(user_id.to_string()));
    } else {
        list.retain(|v| v.as_str() != Some(user_id));
    }
    let patch: Map<String, Value> = json!({ "watchers": list }).as_object().cloned().expect("object");
    task::update(w, id, &patch)
}
