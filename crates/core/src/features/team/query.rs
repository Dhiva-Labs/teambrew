//! The team slice's reads, on the read pool. Nothing here writes.

use rusqlite::{Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::service::notify::{self, NOT_DONE};
use crate::error::Result;
use crate::service::query::{self, Event, Task};

#[derive(Debug, Serialize)]
pub struct PersonRow {
    pub id: String,
    pub name: String,
    pub colour: String,
    pub email: Option<String>,
    pub role: String,
    pub can_sign_in: bool,
    pub disabled: bool,
    pub deleted_at: Option<String>,
    /// Their own timezone; None follows the workspace's.
    pub timezone: Option<String>,
    /// Open tasks assigned to them.
    pub open_tasks: i64,
    /// Their job title, team or department, and who they report to.
    pub job_title: Option<String>,
    pub team: Option<String>,
    pub manager_id: Option<String>,
    /// How many people report to them.
    pub reports: i64,
    /// How many projects they lead.
    pub leads: i64,
    /// Their own "What they can see", or None for the workspace default.
    pub visibility: Option<serde_json::Value>,
    /// "Can see: …", written out (features/server/roles.rs, `can_see`).
    pub can_see: String,
}

/// Everyone in the workspace, removed people too when asked.
pub fn people(c: &Connection, include_deleted: bool) -> Result<Vec<PersonRow>> {
    let sql = format!(
        "SELECT u.id, u.name, u.colour, u.email, u.role, u.can_sign_in, u.disabled, u.deleted_at, u.timezone,
           (SELECT count(*) FROM task t JOIN project p ON p.id = t.project_id
             WHERE t.assignee_id = u.id AND t.deleted_at IS NULL AND p.deleted_at IS NULL AND {NOT_DONE}),
           u.job_title, u.team, u.manager_id,
           (SELECT count(*) FROM user r WHERE r.manager_id = u.id AND r.deleted_at IS NULL),
           u.visibility
         FROM user u {} ORDER BY u.deleted_at IS NOT NULL, lower(u.name)",
        if include_deleted { "" } else { "WHERE u.deleted_at IS NULL" }
    );
    let mut stmt = c.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        Ok(PersonRow {
            id: r.get(0)?,
            name: r.get(1)?,
            colour: r.get(2)?,
            email: r.get(3)?,
            role: r.get(4)?,
            can_sign_in: r.get::<_, i64>(5)? != 0,
            disabled: r.get::<_, i64>(6)? != 0,
            deleted_at: r.get(7)?,
            timezone: r.get(8)?,
            open_tasks: r.get(9)?,
            job_title: r.get(10)?,
            team: r.get(11)?,
            manager_id: r.get(12)?,
            reports: r.get(13)?,
            leads: 0,
            visibility: r.get::<_, Option<String>>(14)?.and_then(|s| serde_json::from_str(&s).ok()),
            can_see: String::new(),
        })
    })?;
    let mut out: Vec<PersonRow> = rows.collect::<rusqlite::Result<_>>()?;
    for p in &mut out {
        p.leads = crate::features::server::roles::led_projects(c, &p.id)?.len() as i64;
        p.can_see = crate::features::server::roles::can_see(c, &p.id, &p.role)?;
    }
    Ok(out)
}

#[derive(Debug, Serialize)]
pub struct Comment {
    pub id: String,
    pub task_id: String,
    pub author_id: Option<String>,
    pub author_name: Option<String>,
    pub author_colour: Option<String>,
    /// Markdown, with mentions as `<@id>`.
    pub body: String,
    /// The body as safe HTML (the server slice's renderer), mentions as names.
    pub body_html: String,
    pub mentions: Value,
    pub created_at: String,
    pub updated_at: String,
}

/// Replaces each `<@id>` with `@Name`.
pub fn with_names(c: &Connection, body: &str) -> Result<String> {
    let mut out = body.to_string();
    for id in super::service::comments::mentions(body) {
        let name: Option<String> =
            c.query_row("SELECT name FROM user WHERE id = ?1", [&id], |r| r.get(0)).optional()?;
        out = out.replace(&format!("<@{id}>"), &format!("@{}", name.unwrap_or_else(|| "someone".into())));
    }
    Ok(out)
}

/// A task's comments, oldest first.
pub fn comments(c: &Connection, task_id: &str) -> Result<Vec<Comment>> {
    let mut stmt = c.prepare(
        "SELECT m.id, m.task_id, m.author_id, u.name, u.colour, m.body, m.mentions, m.created_at, m.updated_at
         FROM comment m LEFT JOIN user u ON u.id = m.author_id
         WHERE m.task_id = ?1 AND m.deleted_at IS NULL ORDER BY m.created_at, m.id",
    )?;
    let rows: Vec<(Comment, String)> = stmt
        .query_map([task_id], |r| {
            let mentions: String = r.get(6)?;
            let body: String = r.get(5)?;
            Ok((
                Comment {
                    id: r.get(0)?,
                    task_id: r.get(1)?,
                    author_id: r.get(2)?,
                    author_name: r.get(3)?,
                    author_colour: r.get(4)?,
                    body: body.clone(),
                    body_html: String::new(),
                    mentions: serde_json::from_str(&mentions).unwrap_or(Value::Array(Vec::new())),
                    created_at: r.get(7)?,
                    updated_at: r.get(8)?,
                },
                body,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for (mut cm, body) in rows {
        cm.body_html = crate::features::server::markdown::to_safe_html(&with_names(c, &body)?);
        out.push(cm);
    }
    Ok(out)
}

/// Open tasks assigned to `uid` across every live project (My Work).
pub fn my_work(c: &Connection, uid: &str) -> Result<Vec<Task>> {
    let ids: Vec<String> = {
        let mut stmt = c.prepare(&format!(
            "SELECT t.id FROM task t JOIN project p ON p.id = t.project_id
             WHERE t.assignee_id = ?1 AND t.deleted_at IS NULL AND p.deleted_at IS NULL AND {NOT_DONE}
             ORDER BY coalesce(t.deadline, t.planned_end) IS NULL, coalesce(t.deadline, t.planned_end), p.sort_key, t.sort_key"
        ))?;
        stmt.query_map([uid], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    ids.iter().map(|id| query::task(c, id)).collect()
}

#[derive(Debug, Serialize)]
pub struct Notification {
    pub id: String,
    pub kind: String,
    pub task_id: String,
    pub task_key: Option<String>,
    pub task_title: Option<String>,
    pub project_id: Option<String>,
    pub actor_name: Option<String>,
    pub event_seq: Option<i64>,
    /// The due date, for a reminder.
    pub due: Option<String>,
    pub created_at: String,
    pub read_at: Option<String>,
}

/// A person's newest notifications.
pub fn notifications(c: &Connection, uid: &str, unread_only: bool, limit: i64) -> Result<Vec<Notification>> {
    let mut stmt = c.prepare(&format!(
        "SELECT n.id, n.kind, n.task_id, p.key || '-' || t.number, t.title, n.project_id, u.name, n.event_seq,
           CASE WHEN n.event_seq IS NULL THEN n.ref END, n.created_at, n.read_at
         FROM notification n
         LEFT JOIN task t ON t.id = n.task_id LEFT JOIN project p ON p.id = t.project_id
         LEFT JOIN user u ON u.id = n.actor_id
         WHERE n.user_id = ?1 AND {} {} ORDER BY n.created_at DESC, n.id DESC LIMIT ?2",
        notify::MAY_SEE.replace("{uid}", "?1"),
        if unread_only { "AND n.read_at IS NULL" } else { "" }
    ))?;
    let rows = stmt.query_map(rusqlite::params![uid, limit.clamp(1, 500)], |r| {
        Ok(Notification {
            id: r.get(0)?,
            kind: r.get(1)?,
            task_id: r.get(2)?,
            task_key: r.get(3)?,
            task_title: r.get(4)?,
            project_id: r.get(5)?,
            actor_name: r.get(6)?,
            event_seq: r.get(7)?,
            due: r.get(8)?,
            created_at: r.get(9)?,
            read_at: r.get(10)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Unread notifications, about tasks the person may still see: a guest
/// taken off a project no longer sees its tasks named in their bell.
pub fn unread_count(c: &Connection, uid: &str) -> Result<i64> {
    let sql = format!(
        "SELECT count(*) FROM notification n LEFT JOIN task t ON t.id = n.task_id
         WHERE n.user_id = ?1 AND n.read_at IS NULL AND {}",
        notify::MAY_SEE.replace("{uid}", "?1")
    );
    Ok(c.query_row(&sql, [uid], |r| r.get(0))?)
}

#[derive(Debug, Serialize)]
pub struct Setting {
    pub kind: &'static str,
    pub label: &'static str,
    pub enabled: bool,
}

pub fn settings(c: &Connection, uid: &str) -> Result<Vec<Setting>> {
    let mut out = Vec::new();
    for (kind, label) in notify::KINDS {
        let on: Option<bool> = c
            .query_row("SELECT enabled FROM notification_setting WHERE user_id = ?1 AND kind = ?2", [uid, kind], |r| {
                r.get(0)
            })
            .optional()?;
        out.push(Setting { kind, label, enabled: on.unwrap_or(true) });
    }
    Ok(out)
}

/// The audit page's filters. Every one is optional.
#[derive(Debug, Default, Deserialize)]
pub struct AuditFilter {
    pub person: Option<String>,
    pub project: Option<String>,
    #[serde(rename = "type")]
    pub entity_type: Option<String>,
    pub action: Option<String>,
    pub via: Option<String>,
    /// Only events that change this field (a column name, as `changes` has it).
    pub field: Option<String>,
    /// "1" or "true": only changes made by an AI (an agent, or via MCP).
    pub ai: Option<String>,
    /// The time range: a YYYY-MM-DD date, a UTC day, inclusive at both
    /// ends; or an RFC 3339 instant, `from` inclusive and `to` exclusive.
    /// The app sends instants: the start of the From day and the start of
    /// the day after To, where the person is, so the range matches the
    /// days its list is grouped under.
    pub from: Option<String>,
    pub to: Option<String>,
    pub before: Option<i64>,
    pub limit: Option<i64>,
    /// Only events in these projects (set by the handler for a guest, from
    /// the server slice's role rules; never from the query string).
    #[serde(skip)]
    pub within: Option<Vec<String>>,
    /// Entity types left out (set by the handler: sign-in and token events
    /// are the admins' to read on a team server).
    #[serde(skip)]
    pub hide_types: Vec<String>,
    /// Only events in these projects or made by these people: the reader's
    /// own "What they can see" for the audit log (set by the handler; never
    /// from the query string). None for the whole log.
    #[serde(skip)]
    pub reach: Option<(Vec<String>, Vec<String>)>,
    /// "1" or "true": only events that were undone, and the reverts that
    /// undid them.
    pub undone: Option<String>,
}

/// An event that a revert undid (alone or with its batch), or one written
/// by a revert.
const UNDONE_SQL: &str = "(EXISTS (SELECT 1 FROM revert_link r2 WHERE r2.source_event_id = e.id
        OR (r2.whole_batch = 1 AND r2.source_event_id IN (SELECT b.id FROM activity_event b WHERE b.batch_id = e.batch_id)))
    OR EXISTS (SELECT 1 FROM revert_link r3 WHERE r3.batch_id = e.batch_id))";

/// The log's account and access events (sessions, passwords, invites,
/// tokens, feed and Google links): an admin's to read, not a member's.
pub const ACCESS_TYPES: &[&str] = &[
    "credential",
    "session",
    "api_token",
    "invite",
    "reset_link",
    "feed_token",
    "device",
    "two_factor",
    "google_link",
    "instance",
    "google_drive",
];

/// One event of the audit log: the core's event, plus what it reverted and
/// its merge-import provenance when it was copied from a project bundle.
#[derive(Debug, Serialize)]
pub struct AuditEvent {
    #[serde(flatten)]
    pub event: Event,
    pub project_key: Option<String>,
    /// When this event's batch was a revert: the event it reverted.
    pub reverts_event_id: Option<String>,
    pub reverts_seq: Option<i64>,
    /// When a later revert undid this event's batch or this event.
    pub reverted_by_batch: Option<String>,
    /// Merge-import provenance ("Imported by X, originally recorded as Y").
    pub imported: Option<crate::features::merge_import::history::Provenance>,
}

const AUDIT_SQL: &str = "SELECT e.seq, e.id, e.at, e.project_id, e.actor_id, u.name, e.via, e.agent, e.entity_type,
    e.entity_id,
    CASE WHEN e.entity_type = 'task' THEN p.key || '-' || t.number
         WHEN e.entity_type = 'comment' THEN cp.key || '-' || ct.number END,
    CASE WHEN e.entity_type = 'task' THEN t.title WHEN e.entity_type = 'project' THEN pp.name
         WHEN e.entity_type = 'label' THEN l.name WHEN e.entity_type IN ('user', 'user_access') THEN eu.name
         WHEN e.entity_type = 'comment' THEN ct.title END,
    e.action, e.changes, e.batch_id, ep.key, rl.source_event_id, src.seq,
    (SELECT r2.batch_id FROM revert_link r2 WHERE r2.source_event_id = e.id
        OR (r2.whole_batch = 1 AND r2.source_event_id IN (SELECT b.id FROM activity_event b WHERE b.batch_id = e.batch_id))
      ORDER BY r2.created_at DESC LIMIT 1),
    e.imported_at
  FROM activity_event e
  LEFT JOIN user u ON u.id = e.actor_id
  LEFT JOIN task t ON e.entity_type = 'task' AND t.id = e.entity_id
  LEFT JOIN project p ON p.id = t.project_id
  LEFT JOIN project pp ON e.entity_type = 'project' AND pp.id = e.entity_id
  LEFT JOIN label l ON e.entity_type = 'label' AND l.id = e.entity_id
  LEFT JOIN user eu ON e.entity_type IN ('user', 'user_access') AND eu.id = e.entity_id
  LEFT JOIN comment cm ON e.entity_type = 'comment' AND cm.id = e.entity_id
  LEFT JOIN task ct ON ct.id = cm.task_id
  LEFT JOIN project cp ON cp.id = ct.project_id
  LEFT JOIN project ep ON ep.id = e.project_id
  LEFT JOIN revert_link rl ON rl.batch_id = e.batch_id
  LEFT JOIN activity_event src ON src.id = rl.source_event_id";

fn audit_row(r: &Row<'_>) -> rusqlite::Result<AuditEvent> {
    let changes: String = r.get(13)?;
    let actor_id: Option<String> = r.get(4)?;
    let mut actor_name: Option<String> = r.get(5)?;
    if actor_name.is_none() && actor_id.as_deref() == Some(crate::service::SERVER_ADMIN) {
        actor_name = Some("Server admin".into());
    }
    Ok(AuditEvent {
        event: Event {
            seq: r.get(0)?,
            id: r.get(1)?,
            at: r.get(2)?,
            project_id: r.get(3)?,
            actor_id,
            actor_name,
            via: r.get(6)?,
            agent: r.get(7)?,
            entity_type: r.get(8)?,
            entity_id: r.get(9)?,
            entity_key: r.get(10)?,
            entity_title: r.get(11)?,
            action: r.get(12)?,
            changes: serde_json::from_str(&changes).unwrap_or(Value::Null),
            batch_id: r.get(14)?,
            imported_at: r.get(19)?,
        },
        project_key: r.get(15)?,
        reverts_event_id: r.get(16)?,
        reverts_seq: r.get(17)?,
        reverted_by_batch: r.get(18)?,
        imported: None,
    })
}

/// Attaches merge-import provenance to audit rows, resolving authors to the
/// confirmed member or "AI (imported)".
fn attach_provenance(c: &Connection, rows: &mut [AuditEvent]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let seqs: Vec<i64> = rows.iter().map(|r| r.event.seq).collect();
    let mut prov = crate::features::merge_import::history::provenance(c, &seqs)?;
    for row in rows {
        if let Some(p) = prov.remove(&row.event.seq) {
            row.event.actor_id = p.actor_id.clone();
            row.event.actor_name = Some(p.actor_label.clone());
            row.imported = Some(p);
        }
    }
    Ok(())
}

fn yes(v: &Option<String>) -> bool {
    matches!(v.as_deref(), Some("1") | Some("true") | Some("yes"))
}

/// A from or to filter as text to compare with `e.at`: a date is a UTC day
/// (`to` takes in all of it), an instant is put in the log's own format.
fn bound(s: &str, end: bool) -> Option<String> {
    let s = s.trim();
    if crate::clock::is_date(s) {
        return Some(if end { format!("{s}T99") } else { s.to_string() });
    }
    let at = chrono::DateTime::parse_from_rfc3339(s).ok()?;
    Some(at.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// The WHERE clause and its parameters for `f`.
fn audit_where(c: &Connection, f: &AuditFilter) -> Result<(String, Vec<rusqlite::types::Value>)> {
    use rusqlite::types::Value as V;
    let mut clauses: Vec<String> = Vec::new();
    let mut params: Vec<V> = Vec::new();
    let mut push = |clause: &str, v: V| {
        params.push(v);
        clauses.push(clause.replace('?', &format!("?{}", params.len())));
    };
    if let Some(p) = f.person.as_deref().filter(|s| !s.is_empty()) {
        push("e.actor_id = ?", V::Text(p.into()));
    }
    if let Some(ids) = &f.within {
        let list = serde_json::to_string(ids)?;
        push("e.project_id IN (SELECT value FROM json_each(?))", V::Text(list));
    }
    if let Some((projects, people)) = &f.reach {
        let both = serde_json::json!({ "p": projects, "u": people }).to_string();
        push(
            "(e.project_id IN (SELECT value FROM json_each(?, '$.p')) OR e.actor_id IN (SELECT value FROM json_each(?, '$.u')))",
            V::Text(both),
        );
    }
    if !f.hide_types.is_empty() {
        let list = serde_json::to_string(&f.hide_types)?;
        push("e.entity_type NOT IN (SELECT value FROM json_each(?))", V::Text(list));
    }
    if let Some(p) = f.project.as_deref().filter(|s| !s.is_empty()) {
        let id = query::project(c, p).map(|x| x.id).unwrap_or_else(|_| p.to_string());
        push("e.project_id = ?", V::Text(id));
    }
    if let Some(t) = f.entity_type.as_deref().filter(|s| !s.is_empty()) {
        push("e.entity_type = ?", V::Text(t.into()));
    }
    if let Some(a) = f.action.as_deref().filter(|s| !s.is_empty()) {
        push("e.action = ?", V::Text(a.into()));
    }
    if let Some(v) = f.via.as_deref().filter(|s| !s.is_empty()) {
        push("e.via = ?", V::Text(v.into()));
    }
    if let Some(x) = f.field.as_deref().filter(|s| !s.is_empty()) {
        push(
            "EXISTS (SELECT 1 FROM json_each(e.changes) j WHERE json_extract(j.value, '$.field') = ?)",
            V::Text(x.into()),
        );
    }
    if let Some(at) = f.from.as_deref().and_then(|s| bound(s, false)) {
        push("e.at >= ?", V::Text(at));
    }
    if let Some(at) = f.to.as_deref().and_then(|s| bound(s, true)) {
        push("e.at < ?", V::Text(at));
    }
    if let Some(b) = f.before {
        push("e.seq < ?", V::Integer(b));
    }
    if yes(&f.ai) {
        clauses.push("(e.agent IS NOT NULL OR e.via = 'mcp')".into());
    }
    if yes(&f.undone) {
        clauses.push(UNDONE_SQL.into());
    }
    let sql = if clauses.is_empty() { String::new() } else { format!("WHERE {}", clauses.join(" AND ")) };
    Ok((sql, params))
}

/// The workspace audit log, newest first.
pub fn audit(c: &Connection, f: &AuditFilter) -> Result<Vec<AuditEvent>> {
    let (wh, mut params) = audit_where(c, f)?;
    params.push(rusqlite::types::Value::Integer(f.limit.unwrap_or(100).clamp(1, 500)));
    let sql = format!("{AUDIT_SQL} {wh} ORDER BY e.seq DESC LIMIT ?{}", params.len());
    let mut stmt = c.prepare(&sql)?;
    let mut rows: Vec<AuditEvent> =
        stmt.query_map(rusqlite::params_from_iter(params), audit_row)?.collect::<rusqlite::Result<_>>()?;
    attach_provenance(c, &mut rows)?;
    Ok(rows)
}

/// Events per day for the audit timeline: how many match `f` on each day
/// where the viewer is (`tz`), and of those how many an AI made and how
/// many were undone. Days with none are left out.
#[derive(Debug, Serialize)]
pub struct DayCount {
    pub day: String,
    pub events: i64,
    pub ai: i64,
    pub undone: i64,
}

pub fn days(c: &Connection, f: &AuditFilter, tz: chrono_tz::Tz) -> Result<Vec<DayCount>> {
    let (wh, params) = audit_where(c, f)?;
    let sql = format!("SELECT e.at, (e.agent IS NOT NULL OR e.via = 'mcp'), {UNDONE_SQL} FROM activity_event e {wh}");
    let mut stmt = c.prepare(&sql)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(params))?;
    let mut out: std::collections::BTreeMap<String, DayCount> = std::collections::BTreeMap::new();
    while let Some(r) = rows.next()? {
        let at: String = r.get(0)?;
        let Ok(t) = chrono::DateTime::parse_from_rfc3339(&at) else { continue };
        let day = t.with_timezone(&tz).format("%Y-%m-%d").to_string();
        let d = out.entry(day.clone()).or_insert(DayCount { day, events: 0, ai: 0, undone: 0 });
        d.events += 1;
        d.ai += r.get::<_, i64>(1)?;
        d.undone += r.get::<_, i64>(2)?;
    }
    Ok(out.into_values().collect())
}

/// Every event matching `f`, oldest first, for export (no limit).
pub fn export_rows(c: &Connection, f: &AuditFilter) -> Result<Vec<AuditEvent>> {
    let (wh, params) = audit_where(c, f)?;
    let sql = format!("{AUDIT_SQL} {wh} ORDER BY e.seq");
    let mut stmt = c.prepare(&sql)?;
    let mut rows: Vec<AuditEvent> =
        stmt.query_map(rusqlite::params_from_iter(params), audit_row)?.collect::<rusqlite::Result<_>>()?;
    attach_provenance(c, &mut rows)?;
    Ok(rows)
}

/// What one batch holds: its first events (oldest first) and how many it
/// has in all, so History can say what else a batch changed and offer
/// "Revert batch" for it.
#[derive(Debug, Serialize)]
pub struct BatchInfo {
    pub total: i64,
    pub events: Vec<AuditEvent>,
}

/// The most batches one request asks about, and the events listed per batch.
pub const MAX_BATCHES: usize = 200;
pub const EVENTS_PER_BATCH: i64 = 20;

/// Each batch in `ids` that has more than one event, with its first events.
pub fn batches(c: &Connection, ids: &[String]) -> Result<std::collections::BTreeMap<String, BatchInfo>> {
    let mut out = std::collections::BTreeMap::new();
    let mut count = c.prepare("SELECT count(*) FROM activity_event WHERE batch_id = ?1")?;
    let mut first = c.prepare(&format!("{AUDIT_SQL} WHERE e.batch_id = ?1 ORDER BY e.seq LIMIT ?2"))?;
    for id in ids.iter().take(MAX_BATCHES) {
        if out.contains_key(id) {
            continue;
        }
        let total: i64 = count.query_row([id], |r| r.get(0))?;
        if total < 2 {
            continue;
        }
        let mut events = first
            .query_map(rusqlite::params![id, EVENTS_PER_BATCH], audit_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        attach_provenance(c, &mut events)?;
        out.insert(id.clone(), BatchInfo { total, events });
    }
    Ok(out)
}

/// One CSV cell: quoted, and with a leading quote mark on anything a
/// spreadsheet would run as a formula.
fn cell(s: &str) -> String {
    let guarded = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s.to_string() };
    format!("\"{}\"", guarded.replace('"', "\"\""))
}

pub fn to_csv(rows: &[AuditEvent]) -> String {
    let mut out = String::from(
        "seq,event_id,at,project,actor,via,agent,entity_type,entity_id,entity,action,changes,batch_id,reverts_event_id\r\n",
    );
    for r in rows {
        let e = &r.event;
        let entity = match (&e.entity_key, &e.entity_title) {
            (Some(k), Some(t)) => format!("{k} {t}"),
            (Some(k), None) => k.clone(),
            (None, Some(t)) => t.clone(),
            (None, None) => String::new(),
        };
        let fields = [
            e.seq.to_string(),
            e.id.clone(),
            e.at.clone(),
            r.project_key.clone().unwrap_or_default(),
            e.actor_name.clone().unwrap_or_else(|| if e.actor_id.is_none() { "System".into() } else { String::new() }),
            e.via.clone(),
            e.agent.clone().unwrap_or_default(),
            e.entity_type.clone(),
            e.entity_id.clone(),
            entity,
            e.action.clone(),
            e.changes.to_string(),
            e.batch_id.clone().unwrap_or_default(),
            r.reverts_event_id.clone().unwrap_or_default(),
        ];
        out.push_str(&fields.iter().map(|f| cell(f)).collect::<Vec<_>>().join(","));
        out.push_str("\r\n");
    }
    out
}

pub fn to_json_lines(rows: &[AuditEvent]) -> Result<String> {
    let mut out = String::new();
    for r in rows {
        out.push_str(&serde_json::to_string(r)?);
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn csv_cells_are_quoted_and_defused() {
        assert_eq!(super::cell("a\"b"), "\"a\"\"b\"");
        assert_eq!(super::cell("=SUM(A1)"), "\"'=SUM(A1)\"");
        assert_eq!(super::cell("plain"), "\"plain\"");
    }
}
