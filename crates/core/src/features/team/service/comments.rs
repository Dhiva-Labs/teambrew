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

/// Every id in `ids` that is not in `known` must be a person still in the
/// workspace who may see `project_id`: a guest only if they are a member of
/// it (plan, section 8), as for assigning and watching. A mention notifies,
/// and a notification shows the task's key and title. A mention already in
/// the comment may name someone removed since: it stays, and the comment can
/// still be edited around it.
pub(crate) fn check_mentions(w: &W<'_>, ids: &[String], known: &[String], project_id: &str) -> Result<()> {
    for id in ids.iter().filter(|id| !known.contains(id)) {
        let role: Option<String> =
            w.tx.query_row("SELECT role FROM user WHERE id = ?1 AND deleted_at IS NULL", [id], |r| r.get(0))
                .optional()?;
        match role.as_deref() {
            None => return Err(invalid("A mentioned person is not in this workspace")),
            Some("guest") => {
                let member: Option<i64> =
                    w.tx.query_row(
                        "SELECT 1 FROM membership WHERE user_id = ?1 AND project_id = ?2 AND deleted_at IS NULL",
                        [id, project_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if member.is_none() {
                    return Err(invalid("A mentioned guest is not a member of this project"));
                }
            }
            Some(_) => {}
        }
    }
    Ok(())
}

fn check_body(w: &W<'_>, body: &str, known: &[String], project_id: &str) -> Result<(String, Value)> {
    let t = body.trim();
    if t.is_empty() {
        return Err(invalid("A comment can't be empty"));
    }
    if t.chars().count() > MAX_BODY {
        return Err(invalid(format!("A comment is at most {MAX_BODY} characters")));
    }
    let ids = mentions(t);
    check_mentions(w, &ids, known, project_id)?;
    Ok((t.to_string(), Value::Array(ids.into_iter().map(Value::String).collect())))
}

/// The project a comment's events go under: its task's project now, since
/// the task may have moved since the comment was written.
pub(crate) fn project_now(w: &W<'_>, c: &Map<String, Value>) -> Result<Option<String>> {
    let from_task: Option<String> = match c.get("task_id").and_then(Value::as_str) {
        Some(t) => w.tx.query_row("SELECT project_id FROM task WHERE id = ?1", [t], |r| r.get(0)).optional()?,
        None => None,
    };
    Ok(from_task.or_else(|| c.get("project_id").and_then(Value::as_str).map(str::to_string)))
}

fn load(w: &W<'_>, id: &str) -> Result<Map<String, Value>> {
    fields::read(w.tx, "comment", fields::COMMENT, id)?.ok_or(Error::NotFound("comment"))
}

pub(crate) fn check_author(w: &W<'_>, c: &Map<String, Value>) -> Result<()> {
    if c["author_id"].as_str() != w.actor_id.as_deref() {
        return Err(Error::Refused("Only the person who wrote a comment can change it".into()));
    }
    Ok(())
}

pub fn add(w: &mut W<'_>, task_id: &str, body: &str) -> Result<String> {
    add_with_id(w, None, task_id, body)
}

/// Like [`add`], using a device-chosen id (for S2 offline edits).
pub fn add_with_id(w: &mut W<'_>, chosen_id: Option<&str>, task_id: &str, body: &str) -> Result<String> {
    require_workspace(w)?;
    let task = fields::read(w.tx, "task", fields::TASK, task_id)?.ok_or(Error::NotFound("task"))?;
    if !task["deleted_at"].is_null() {
        return Err(Error::Refused("Restore the task before commenting on it".into()));
    }
    let project_id = task["project_id"].as_str().unwrap_or_default().to_string();
    let (body, mentioned) = check_body(w, body, &[], &project_id)?;
    let mut row: Map<String, Value> =
        json!({ "project_id": project_id, "task_id": task_id, "body": body, "mentions": mentioned })
            .as_object()
            .cloned()
            .expect("object");
    if let Some(a) = &w.actor_id {
        row.insert("author_id".into(), Value::String(a.clone()));
    }
    let id = chosen_id.map(str::to_string).unwrap_or_else(clock::new_id);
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
    let known: Vec<String> = old["mentions"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let pid = project_now(w, &old)?;
    let (body, mentioned) = check_body(w, body, &known, pid.as_deref().unwrap_or_default())?;
    let mut new = old.clone();
    new.insert("body".into(), Value::String(body));
    new.insert("mentions".into(), mentioned);
    let changes = fields::diff(fields::COMMENT, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, "comment", fields::COMMENT, id, &changes, &w.at)?;
    w.event("comment", id, pid.as_deref(), "updated", &changes)?;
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
    let pid = project_now(w, &old)?;
    w.event("comment", id, pid.as_deref(), "deleted", &changes)?;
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
