//! Comments on a task: markdown with @mentions stored by id, as `<@id>`
//! (plan, section 4: references are stored by id and shown by name).

use rusqlite::OptionalExtension;
use serde_json::{Map, Value, json};

use crate::clock;
use crate::error::{Error, Result, invalid};
use crate::service::{Change, W, fields, require_workspace};

pub const MAX_BODY: usize = 20_000;

/// The person ids mentioned in `body`, in order, without repeats.
pub fn mentions(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = body;
    while let Some(i) = rest.find("<@") {
        let after = &rest[i + 2..];
        match after.find('>') {
            Some(j) if j <= 64 && after[..j].chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && j > 0 => {
                let id = after[..j].to_string();
                if !out.contains(&id) {
                    out.push(id);
                }
                rest = &after[j + 1..];
            }
            _ => rest = after,
        }
    }
    out
}

fn check_body(w: &W<'_>, body: &str) -> Result<(String, Value)> {
    let t = body.trim();
    if t.is_empty() {
        return Err(invalid("A comment can't be empty"));
    }
    if t.chars().count() > MAX_BODY {
        return Err(invalid(format!("A comment is at most {MAX_BODY} characters")));
    }
    let ids = mentions(t);
    for id in &ids {
        let ok: Option<i64> = w
            .tx
            .query_row("SELECT 1 FROM user WHERE id = ?1 AND deleted_at IS NULL", [id], |r| r.get(0))
            .optional()?;
        if ok.is_none() {
            return Err(invalid("A mentioned person is not in this workspace"));
        }
    }
    Ok((t.to_string(), Value::Array(ids.into_iter().map(Value::String).collect())))
}

fn load(w: &W<'_>, id: &str) -> Result<Map<String, Value>> {
    fields::read(w.tx, "comment", fields::COMMENT, id)?.ok_or(Error::NotFound("comment"))
}

fn check_author(w: &W<'_>, c: &Map<String, Value>) -> Result<()> {
    if c["author_id"].as_str() != w.actor_id.as_deref() {
        return Err(Error::Refused("Only the person who wrote a comment can change it".into()));
    }
    Ok(())
}

pub fn add(w: &mut W<'_>, task_id: &str, body: &str) -> Result<String> {
    require_workspace(w)?;
    let task = fields::read(w.tx, "task", fields::TASK, task_id)?.ok_or(Error::NotFound("task"))?;
    if !task["deleted_at"].is_null() {
        return Err(Error::Refused("Restore the task before commenting on it".into()));
    }
    let (body, mentioned) = check_body(w, body)?;
    let project_id = task["project_id"].as_str().unwrap_or_default().to_string();
    let mut row: Map<String, Value> =
        json!({ "project_id": project_id, "task_id": task_id, "body": body, "mentions": mentioned })
            .as_object()
            .cloned()
            .expect("object");
    if let Some(a) = &w.actor_id {
        row.insert("author_id".into(), Value::String(a.clone()));
    }
    let id = clock::new_id();
    fields::insert(
        w.tx,
        "comment",
        fields::COMMENT,
        &row,
        &[
            ("id", id.clone().into()),
            ("workspace_id", w.workspace_id.clone().into()),
            ("created_at", w.at.clone().into()),
            ("updated_at", w.at.clone().into()),
        ],
    )?;
    w.event("comment", &id, Some(&project_id), "commented", &fields::created(fields::COMMENT, &row))?;
    Ok(id)
}

pub fn edit(w: &mut W<'_>, id: &str, body: &str) -> Result<()> {
    require_workspace(w)?;
    let old = load(w, id)?;
    if !old["deleted_at"].is_null() {
        return Err(Error::Refused("That comment is deleted".into()));
    }
    check_author(w, &old)?;
    let (body, mentioned) = check_body(w, body)?;
    let mut new = old.clone();
    new.insert("body".into(), Value::String(body));
    new.insert("mentions".into(), mentioned);
    let changes = fields::diff(fields::COMMENT, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, "comment", fields::COMMENT, id, &changes, &w.at)?;
    let pid = old["project_id"].as_str().unwrap_or_default().to_string();
    w.event("comment", id, Some(&pid), "updated", &changes)?;
    Ok(())
}

pub fn delete(w: &mut W<'_>, id: &str) -> Result<()> {
    require_workspace(w)?;
    let old = load(w, id)?;
    if !old["deleted_at"].is_null() {
        return Ok(());
    }
    check_author(w, &old)?;
    let changes = vec![Change { field: "deleted_at".into(), old: Value::Null, new: Value::String(w.at.clone()) }];
    fields::apply(w.tx, "comment", fields::COMMENT, id, &changes, &w.at)?;
    let pid = old["project_id"].as_str().unwrap_or_default().to_string();
    w.event("comment", id, Some(&pid), "deleted", &changes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_mentions_by_id() {
        let b = "<@0193-a> hi <@0193-b> and <@0193-a> again, not <@ x> or <@>";
        assert_eq!(super::mentions(b), vec!["0193-a", "0193-b"]);
    }
}
