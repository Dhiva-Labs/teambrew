//! Every write of the calendar slice, inside `Service::command`: feed links
//! (feed_token events, never the secret), the workspace's Google Calendar
//! policy (a workspace event with old and new values), CSV import (task and
//! label events, one batch) and Google link changes (google_link events,
//! never the token). Pushing to Google is not logged (plan, section 5).

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::events::status_info;
use crate::error::{Error, Result, invalid};
use crate::service::label::{self, NewLabel};
use crate::service::task::{self, NewTask};
use crate::service::{Change, W, fields, require_workspace};

fn ch(field: &str, old: Value, new: Value) -> Change {
    Change { field: field.into(), old, new }
}

// ---- Feed links ----

/// What a new feed link command answers. The secret itself never enters a
/// command's answer, because answers are kept as op receipts.
#[derive(Debug, Serialize, Deserialize)]
pub struct NewFeed {
    pub id: String,
    pub token_hash: String,
}

/// Makes a subscribe link for `user_id` (with `project_id`, that project's
/// tasks; without, the person's own), revoking the one it replaces.
pub fn feed_create(w: &mut W<'_>, user_id: &str, project_id: Option<&str>, token_hash: &str) -> Result<NewFeed> {
    require_workspace(w)?;
    if let Some(pid) = project_id {
        let live: Option<i64> =
            w.tx.query_row("SELECT 1 FROM project WHERE id = ?1 AND deleted_at IS NULL", [pid], |r| r.get(0))
                .optional()?;
        if live.is_none() {
            return Err(Error::NotFound("project"));
        }
    }
    let old: Vec<String> = {
        let mut s =
            w.tx.prepare("SELECT id FROM feed_token WHERE user_id = ?1 AND project_id IS ?2 AND revoked_at IS NULL")?;
        s.query_map(params![user_id, project_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    for id in old {
        revoke_one(w, &id)?;
    }
    let id = crate::clock::new_id();
    w.tx.execute(
        "INSERT INTO feed_token (id, workspace_id, user_id, project_id, token_hash, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, w.workspace_id, user_id, project_id, token_hash, w.at],
    )?;
    let at = w.at.clone();
    w.event(
        "feed_token",
        &id,
        None,
        "created",
        &[
            ch("user_id", Value::Null, json!(user_id)),
            ch("project_id", Value::Null, json!(project_id)),
            ch("created_at", Value::Null, json!(at)),
        ],
    )?;
    Ok(NewFeed { id, token_hash: token_hash.to_string() })
}

fn revoke_one(w: &mut W<'_>, id: &str) -> Result<()> {
    let at = w.at.clone();
    w.tx.execute("UPDATE feed_token SET revoked_at = ?1 WHERE id = ?2", params![at, id])?;
    w.event("feed_token", id, None, "deleted", &[ch("revoked_at", Value::Null, json!(at))])?;
    Ok(())
}

/// Revokes one of `user_id`'s links.
pub fn feed_revoke(w: &mut W<'_>, user_id: &str, id: &str) -> Result<()> {
    let found: Option<Option<String>> =
        w.tx.query_row("SELECT revoked_at FROM feed_token WHERE id = ?1 AND user_id = ?2", params![id, user_id], |r| {
            r.get(0)
        })
        .optional()?;
    match found {
        None => Err(Error::NotFound("calendar link")),
        Some(Some(_)) => Ok(()),
        Some(None) => revoke_one(w, id),
    }
}

/// Revokes every live subscribe link of one person (offboarding), or of
/// everyone with `None` ("Revoke every API token and calendar link", the
/// lost-or-stolen revoke). Answers how many it ended.
pub fn feed_revoke_every(w: &mut W<'_>, user_id: Option<&str>) -> Result<usize> {
    let ids: Vec<String> = {
        let mut s = w.tx.prepare(
            "SELECT id FROM feed_token WHERE revoked_at IS NULL AND (?1 IS NULL OR user_id = ?1) ORDER BY created_at, id",
        )?;
        s.query_map(params![user_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    for id in &ids {
        revoke_one(w, id)?;
    }
    Ok(ids.len())
}

/// Revokes any project feed links belonging to `user_id` for projects they
/// no longer have membership in (when made a guest or removed from a project).
pub fn feed_revoke_inaccessible(w: &mut W<'_>, user_id: &str) -> Result<usize> {
    let role: Option<String> =
        w.tx.query_row("SELECT role FROM user WHERE id = ?1", [user_id], |r| r.get(0)).optional()?;
    if role.as_deref() != Some("guest") {
        return Ok(0);
    }
    let ids: Vec<String> = {
        let mut s = w.tx.prepare(
            "SELECT f.id FROM feed_token f
              WHERE f.user_id = ?1 AND f.revoked_at IS NULL AND f.project_id IS NOT NULL
                AND NOT EXISTS (
                    SELECT 1 FROM membership m
                     WHERE m.user_id = f.user_id AND m.project_id = f.project_id AND m.deleted_at IS NULL
                )
              ORDER BY f.created_at, f.id",
        )?;
        s.query_map([user_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    for id in &ids {
        revoke_one(w, id)?;
    }
    Ok(ids.len())
}

/// Notes that a feed was read. Not a command: feed_token is not content and
/// a read is not a change to the workspace.
pub fn feed_used(tx: &rusqlite::Transaction<'_>, id: &str, at: &str) -> Result<()> {
    tx.execute(
        "UPDATE feed_token SET last_used_at = ?1 WHERE id = ?2 AND (last_used_at IS NULL OR last_used_at < ?3)",
        params![at, id, minus_a_minute(at)],
    )?;
    Ok(())
}

fn minus_a_minute(at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(at)
        .map(|t| (t - chrono::Duration::seconds(60)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|_| at.to_string())
}

// ---- The Google Calendar policy (D23) ----

pub const POLICIES: &[&str] = &["off", "my_tasks", "members_choose"];

/// Sets the workspace's policy and domain. NULL policy means "my_tasks".
pub fn set_policy(w: &mut W<'_>, policy: &str, domain: Option<&str>) -> Result<()> {
    require_workspace(w)?;
    if !POLICIES.contains(&policy) {
        return Err(invalid("The policy is off, my_tasks or members_choose"));
    }
    let domain = domain.map(|d| d.trim().trim_start_matches('@').to_ascii_lowercase()).filter(|d| !d.is_empty());
    if let Some(d) = &domain
        && (!d.contains('.') || d.len() > 253 || !d.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'))
    {
        return Err(invalid("The domain looks like example.com"));
    }
    let ws = w.workspace_id.clone();
    let old = fields::read(w.tx, "workspace", fields::WORKSPACE, &ws)?.ok_or(Error::NotFound("workspace"))?;
    let mut new = old.clone();
    new.insert("google_calendar".into(), json!(policy));
    new.insert("google_domain".into(), json!(domain));
    let changes = fields::diff(fields::WORKSPACE, &old, &new);
    if changes.is_empty() {
        return Ok(());
    }
    fields::apply(w.tx, "workspace", fields::WORKSPACE, &ws, &changes, &w.at.clone())?;
    w.event("workspace", &ws, None, "updated", &changes)?;
    Ok(())
}

// ---- CSV import ----

/// The task fields a CSV column can fill.
pub const IMPORT_FIELDS: &[&str] = &[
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
    "labels",
    "assignee",
];

/// The most rows one import takes.
pub const MAX_IMPORT_ROWS: usize = 5000;

/// One row, resolved against the project: the task to create, the labels
/// to make first, or what is wrong with it.
#[derive(Debug)]
pub struct Resolved {
    pub task: NewTask,
    pub new_labels: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Problem {
    /// The row number as a spreadsheet shows it (the header is row 1).
    pub row: usize,
    pub message: String,
}

fn parse_date(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(d) = super::util::date(s) {
        return Some(d.format("%Y-%m-%d").to_string());
    }
    for f in ["%d %b %Y", "%d %B %Y", "%b %d, %Y", "%B %d, %Y", "%Y/%m/%d"] {
        if let Ok(d) = chrono::NaiveDate::parse_from_str(s, f) {
            return Some(d.format("%Y-%m-%d").to_string());
        }
    }
    None
}

/// Resolves one CSV row (cells by column) with `mapping` (field by column).
pub fn resolve_row(
    c: &Connection,
    project: &Map<String, Value>,
    mapping: &[Option<String>],
    cells: &[String],
) -> std::result::Result<Resolved, String> {
    let pid = project["id"].as_str().unwrap_or_default();
    let statuses: Vec<(String, String, String)> = project["statuses"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|s| {
                    (
                        s["id"].as_str().unwrap_or_default().to_string(),
                        s["name"].as_str().unwrap_or_default().to_string(),
                        s["category"].as_str().unwrap_or("todo").to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let mut title = String::new();
    let mut rest = Map::new();
    let mut new_labels = Vec::new();
    let mut label_ids: Vec<Value> = Vec::new();
    for (i, field) in mapping.iter().enumerate() {
        let Some(field) = field.as_deref() else { continue };
        let raw = cells.get(i).map(|s| s.trim()).unwrap_or("");
        // Crewline's own exports guard formulas with a leading apostrophe.
        let raw = match raw.strip_prefix('\'') {
            Some(rest) if rest.starts_with(['=', '+', '-', '@']) => rest,
            _ => raw,
        };
        if raw.is_empty() {
            continue;
        }
        match field {
            "title" => title = raw.to_string(),
            "description" => {
                rest.insert("description".into(), json!(raw));
            }
            "status" => {
                let l = raw.to_lowercase();
                let found = statuses
                    .iter()
                    .find(|(id, name, _)| id.to_lowercase() == l || name.to_lowercase() == l)
                    .or_else(|| {
                        let cat = match l.as_str() {
                            "done" | "complete" | "completed" | "closed" | "finished" => "done",
                            "in progress" | "doing" | "active" | "started" => "active",
                            "to do" | "todo" | "open" | "not started" | "planned" | "new" => "todo",
                            _ => return None,
                        };
                        statuses.iter().find(|s| s.2 == cat)
                    })
                    .ok_or_else(|| format!("\"{raw}\" is not a status of this project"))?;
                rest.insert("status".into(), json!(found.0));
            }
            "priority" => {
                let p = match raw.to_lowercase().as_str() {
                    "low" => "low",
                    "normal" | "medium" | "none" => "normal",
                    "high" => "high",
                    "urgent" | "highest" | "critical" => "urgent",
                    _ => return Err(format!("\"{raw}\" is not a priority (low, normal, high or urgent)")),
                };
                rest.insert("priority".into(), json!(p));
            }
            "planned_start" | "planned_end" | "deadline" | "actual_start" | "completed_at" => {
                let d = parse_date(raw).ok_or_else(|| format!("\"{raw}\" is not a date (use YYYY-MM-DD)"))?;
                rest.insert(field.into(), json!(d));
            }
            "estimate_hours" => {
                let n: f64 = raw
                    .trim_end_matches(['h', 'H'])
                    .trim()
                    .parse()
                    .map_err(|_| format!("\"{raw}\" is not a number of hours"))?;
                if !(0.0..=100_000.0).contains(&n) {
                    return Err(format!("\"{raw}\" is not a number of hours"));
                }
                rest.insert("estimate_hours".into(), json!(n));
            }
            "progress" => {
                let n: i64 =
                    raw.trim_end_matches('%').trim().parse().map_err(|_| format!("\"{raw}\" is not a percentage"))?;
                if !(0..=100).contains(&n) {
                    return Err(format!("\"{raw}\" is not a percentage from 0 to 100"));
                }
                rest.insert("progress".into(), json!(n));
            }
            "milestone" => {
                let b = matches!(raw.to_lowercase().as_str(), "yes" | "y" | "true" | "1" | "x");
                rest.insert("milestone".into(), json!(b));
            }
            "labels" => {
                for name in raw.split([',', ';']).map(str::trim).filter(|s| !s.is_empty()) {
                    let id: Option<String> = c
                        .query_row(
                            "SELECT id FROM label WHERE project_id = ?1 AND deleted_at IS NULL AND lower(name) = lower(?2)",
                            params![pid, name],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?;
                    match id {
                        Some(id) => label_ids.push(json!(id)),
                        None if name.chars().count() <= 40 => {
                            if !new_labels.iter().any(|n: &String| n.eq_ignore_ascii_case(name)) {
                                new_labels.push(name.to_string());
                            }
                        }
                        None => return Err(format!("the label \"{name}\" is longer than 40 characters")),
                    }
                }
            }
            "assignee" => {
                let id: Option<String> = c
                    .query_row(
                        "SELECT id FROM user WHERE deleted_at IS NULL AND disabled = 0
                           AND (lower(name) = lower(?1) OR lower(email) = lower(?1)) LIMIT 1",
                        [raw],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                let id = id.ok_or_else(|| format!("nobody called \"{raw}\" is in this workspace"))?;
                rest.insert("assignee_id".into(), json!(id));
            }
            other => return Err(format!("{other} cannot be imported")),
        }
    }
    if title.is_empty() {
        return Err("it has no title".into());
    }
    if title.chars().count() > 500 {
        return Err("its title is longer than 500 characters".into());
    }
    if let (Some(s), Some(e)) = (rest.get("planned_start"), rest.get("planned_end"))
        && e.as_str() < s.as_str()
    {
        return Err("its planned end is before its planned start".into());
    }
    if !label_ids.is_empty() || !new_labels.is_empty() {
        rest.insert("labels".into(), Value::Array(label_ids));
    }
    Ok(Resolved { task: NewTask { title, rest }, new_labels })
}

/// What an import did.
#[derive(Debug, Serialize, Deserialize)]
pub struct ImportResult {
    pub created: usize,
    pub skipped: Vec<Problem>,
    pub task_ids: Vec<String>,
    pub batch_id: String,
    /// The first event of the batch: revert it with `batch: true` to undo
    /// the whole import (the team slice's revert).
    pub event_id: Option<String>,
}

/// Imports `rows` (cells by column, after the header) into a project as one
/// batch. Rows with problems are skipped and listed.
pub fn import(
    w: &mut W<'_>,
    project_id: &str,
    mapping: &[Option<String>],
    rows: &[Vec<String>],
) -> Result<ImportResult> {
    require_workspace(w)?;
    if rows.len() > MAX_IMPORT_ROWS {
        return Err(invalid(format!("One import takes at most {MAX_IMPORT_ROWS} rows")));
    }
    if !mapping.iter().flatten().any(|f| f == "title") {
        return Err(invalid("Choose which column holds the title"));
    }
    for f in mapping.iter().flatten() {
        if !IMPORT_FIELDS.contains(&f.as_str()) {
            return Err(invalid(format!("{f} cannot be imported")));
        }
    }
    let project = fields::read(w.tx, "project", fields::PROJECT, project_id)?.ok_or(Error::NotFound("project"))?;
    if !project["deleted_at"].is_null() {
        return Err(Error::Refused("Restore the project before importing into it".into()));
    }
    let mut pmap = project.clone();
    pmap.insert("id".into(), json!(project_id));
    let mut skipped = Vec::new();
    let mut task_ids = Vec::new();
    for (i, cells) in rows.iter().enumerate() {
        if cells.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let resolved = match resolve_row(w.tx, &pmap, mapping, cells) {
            Ok(r) => r,
            Err(message) => {
                skipped.push(Problem { row: i + 2, message });
                continue;
            }
        };
        let Resolved { mut task, new_labels } = resolved;
        for name in new_labels {
            let id = match label::find_by_name(w, project_id, &name)? {
                Some(id) => id,
                None => label::create(w, project_id, &NewLabel { name: name.clone(), colour: None })?,
            };
            if let Some(Value::Array(list)) = task.rest.get_mut("labels")
                && !list.contains(&json!(id))
            {
                list.push(json!(id));
            }
        }
        let has_dates = task.rest.contains_key("planned_start") || task.rest.contains_key("planned_end");
        // A row the preview passed but the task rules refuse stops the whole
        // import, so nothing is half written.
        let id = task::create(w, project_id, &task).map_err(|e| match e {
            Error::Invalid(m) => invalid(format!("Row {}: {m}", i + 2)),
            other => other,
        })?;
        if has_dates {
            crate::features::schedule::push_from(w, &id)?;
        }
        task_ids.push(id);
    }
    if task_ids.is_empty() {
        return Err(invalid("No rows could be imported"));
    }
    let event_id = match w.events.first() {
        Some(seq) => Some(w.tx.query_row("SELECT id FROM activity_event WHERE seq = ?1", [seq], |r| r.get(0))?),
        None => None,
    };
    Ok(ImportResult { created: task_ids.len(), skipped, task_ids, batch_id: w.batch_id.clone(), event_id })
}

/// The project row as `resolve_row` wants it, for a preview.
pub fn project_for_import(c: &Connection, project_id: &str) -> Result<Map<String, Value>> {
    let mut m = c
        .query_row("SELECT statuses, deleted_at FROM project WHERE id = ?1", [project_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .optional()?
        .map(|(s, d)| {
            let mut m = Map::new();
            m.insert("statuses".into(), serde_json::from_str(&s).unwrap_or(Value::Null));
            m.insert("deleted_at".into(), json!(d));
            m
        })
        .ok_or(Error::NotFound("project"))?;
    m.insert("id".into(), json!(project_id));
    Ok(m)
}

// ---- Google links (D23): google_link events, never the token ----

/// A new or reconnected link, as the confirm step hands it over.
#[derive(Debug)]
pub struct LinkInput<'a> {
    pub user_id: &'a str,
    pub google_email: &'a str,
    /// The ID token's hd claim (a Google Workspace domain), if any.
    pub google_hd: Option<&'a str>,
    pub selection: &'a str,
    pub projects: &'a [String],
    pub refresh_token_enc: &'a str,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LinkSaved {
    pub id: String,
    /// The encrypted token this link held before, so the caller can revoke
    /// it at Google after the command (Reconnect revokes the previous token).
    pub previous_token: Option<String>,
    pub reconnected: bool,
}

pub fn check_selection(selection: &str, projects: &[String]) -> Result<()> {
    match selection {
        "mine" if projects.is_empty() => Ok(()),
        "mine" => Err(invalid("My tasks takes no projects")),
        "projects" if projects.is_empty() => Err(invalid("Choose at least one project")),
        "projects" if projects.len() > 200 => Err(invalid("Choose at most 200 projects")),
        "projects" => Ok(()),
        _ => Err(invalid("What goes is mine or projects")),
    }
}

/// Saves a link after the person confirmed "Connect <address>?".
pub fn link_save(w: &mut W<'_>, input: &LinkInput<'_>) -> Result<LinkSaved> {
    require_workspace(w)?;
    check_selection(input.selection, input.projects)?;
    let projects = serde_json::to_string(input.projects)?;
    let found: Option<(String, String, String, String, String, Option<String>)> =
        w.tx.query_row(
            "SELECT id, google_email, selection, projects, status, refresh_token FROM google_link WHERE user_id = ?1",
            [input.user_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()?;
    match found {
        Some((id, email, sel, projs, status, prev)) => {
            // Reconnect: same calendar_id, a fresh token, a full check.
            w.tx.execute(
                "UPDATE google_link SET google_email = ?1, selection = ?2, projects = ?3, refresh_token = ?4,
                   status = 'active', paused_reason = NULL, last_error = NULL, check_requested = 1,
                   last_seq = NULL, last_event_id = NULL, google_hd = ?7, updated_at = ?5 WHERE id = ?6",
                params![
                    input.google_email,
                    input.selection,
                    projects,
                    input.refresh_token_enc,
                    w.at,
                    id,
                    input.google_hd
                ],
            )?;
            let mut changes = vec![];
            for (f, o, n) in [
                ("google_email", email.as_str(), input.google_email),
                ("selection", sel.as_str(), input.selection),
                ("projects", projs.as_str(), projects.as_str()),
                ("status", status.as_str(), "active"),
            ] {
                if o != n {
                    let parse =
                        |s: &str| if f == "projects" { serde_json::from_str(s).unwrap_or(json!(s)) } else { json!(s) };
                    changes.push(ch(f, parse(o), parse(n)));
                }
            }
            changes.push(ch("token", json!("previous"), json!("replaced")));
            w.event("google_link", &id, None, "updated", &changes)?;
            Ok(LinkSaved { id, previous_token: prev, reconnected: true })
        }
        None => {
            let id = crate::clock::new_id();
            w.tx.execute(
                "INSERT INTO google_link (id, workspace_id, user_id, google_email, selection, projects, refresh_token,
                   status, check_requested, created_at, updated_at, google_hd)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', 1, ?8, ?8, ?9)",
                params![
                    id,
                    w.workspace_id,
                    input.user_id,
                    input.google_email,
                    input.selection,
                    projects,
                    input.refresh_token_enc,
                    w.at,
                    input.google_hd
                ],
            )?;
            w.event(
                "google_link",
                &id,
                None,
                "created",
                &[
                    ch("user_id", Value::Null, json!(input.user_id)),
                    ch("google_email", Value::Null, json!(input.google_email)),
                    ch("selection", Value::Null, json!(input.selection)),
                    ch("projects", Value::Null, json!(input.projects)),
                    ch("status", Value::Null, json!("active")),
                ],
            )?;
            Ok(LinkSaved { id, previous_token: None, reconnected: false })
        }
    }
}

/// Changes what goes to Google ("My tasks" or "All tasks in these projects").
pub fn link_selection(w: &mut W<'_>, link_id: &str, selection: &str, projects: &[String]) -> Result<()> {
    check_selection(selection, projects)?;
    let (sel, projs): (String, String) =
        w.tx.query_row("SELECT selection, projects FROM google_link WHERE id = ?1", [link_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?
        .ok_or(Error::NotFound("Google link"))?;
    let new_projs = serde_json::to_string(projects)?;
    if sel == selection && projs == new_projs {
        return Ok(());
    }
    w.tx.execute(
        "UPDATE google_link SET selection = ?1, projects = ?2, check_requested = 1, updated_at = ?3 WHERE id = ?4",
        params![selection, new_projs, w.at, link_id],
    )?;
    let mut changes = vec![];
    if sel != selection {
        changes.push(ch("selection", json!(sel), json!(selection)));
    }
    if projs != new_projs {
        changes.push(ch("projects", serde_json::from_str(&projs).unwrap_or(Value::Null), json!(projects)));
    }
    w.event("google_link", link_id, None, "updated", &changes)?;
    Ok(())
}

/// A status change of a link: active, reconnect, paused (with why), or
/// disconnecting (with why it was disconnected: Disconnect waits for Google).
pub fn link_status(w: &mut W<'_>, link_id: &str, status: &str, reason: Option<&str>) -> Result<bool> {
    assert!(matches!(status, "active" | "reconnect" | "paused" | "disconnecting"), "unknown link status {status}");
    let found: Option<(String, Option<String>)> =
        w.tx.query_row("SELECT status, paused_reason FROM google_link WHERE id = ?1", [link_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let Some((old, old_reason)) = found else { return Ok(false) };
    if old == status && old_reason.as_deref() == reason {
        return Ok(false);
    }
    w.tx.execute(
        "UPDATE google_link SET status = ?1, paused_reason = ?2, updated_at = ?3 WHERE id = ?4",
        params![status, reason, w.at, link_id],
    )?;
    let mut changes = vec![ch("status", json!(old), json!(status))];
    if old_reason.as_deref() != reason {
        changes.push(ch("paused_reason", json!(old_reason), json!(reason)));
    }
    w.event("google_link", link_id, None, "updated", &changes)?;
    Ok(true)
}

/// Forgets a link (after Disconnect did what it could at Google). The
/// token goes with the row; the event says only that it was removed.
pub fn link_forget(w: &mut W<'_>, link_id: &str, why: &str) -> Result<()> {
    let found: Option<(String, String)> =
        w.tx.query_row("SELECT google_email, status FROM google_link WHERE id = ?1", [link_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let Some((email, status)) = found else { return Ok(()) };
    w.tx.execute("DELETE FROM google_event WHERE link_id = ?1", [link_id])?;
    w.tx.execute("DELETE FROM google_link WHERE id = ?1", [link_id])?;
    w.event(
        "google_link",
        link_id,
        None,
        "deleted",
        &[
            ch("google_email", json!(email), Value::Null),
            ch("status", json!(status), Value::Null),
            ch("reason", Value::Null, json!(why)),
        ],
    )?;
    Ok(())
}

/// "Make the calendar again": only for a link paused because its calendar
/// was deleted in Google. The next push makes a new calendar and fills it.
pub fn link_recreate(w: &mut W<'_>, link_id: &str) -> Result<()> {
    let found: Option<(String, Option<String>)> =
        w.tx.query_row("SELECT status, paused_reason FROM google_link WHERE id = ?1", [link_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    match found {
        None => return Err(Error::NotFound("Google link")),
        Some((status, reason)) if status == "paused" && reason.as_deref() == Some("calendar_deleted") => {}
        Some(_) => {
            return Err(Error::Refused(
                "Make the calendar again is only for a calendar that was deleted in Google".into(),
            ));
        }
    }
    w.tx.execute("UPDATE google_link SET calendar_id = NULL WHERE id = ?1", [link_id])?;
    w.tx.execute("DELETE FROM google_event WHERE link_id = ?1", [link_id])?;
    link_status(w, link_id, "active", None)?;
    link_request_check(w, link_id)
}

/// The link's own state for the next push: a full check is wanted.
pub fn link_request_check(w: &mut W<'_>, link_id: &str) -> Result<()> {
    w.tx.execute("UPDATE google_link SET check_requested = 1 WHERE id = ?1", [link_id])?;
    Ok(())
}

/// The category of a task's status, for the report.
pub fn category(statuses_json: &str, status: &str) -> String {
    status_info(statuses_json, status).1
}
