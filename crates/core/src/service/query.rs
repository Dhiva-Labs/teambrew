//! Reads, on the read pool. Nothing here writes.

use rusqlite::{Connection, OptionalExtension, Row};
use serde::Serialize;
use serde_json::Value;

use crate::error::{Error, Result};

#[derive(Debug, Serialize)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub timezone: String,
    pub working_days: String,
}

#[derive(Debug, Serialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub colour: String,
    pub role: String,
}

#[derive(Debug, Serialize)]
pub struct Project {
    pub id: String,
    pub key: String,
    pub name: String,
    pub colour: String,
    pub status: String,
    pub lead_id: Option<String>,
    pub description: String,
    pub statuses: Value,
    pub deleted_at: Option<String>,
    pub auto_schedule: bool,
    pub open_tasks: i64,
    pub tasks: i64,
    /// Tasks enter a done status only once their reviewer approves.
    pub require_review: bool,
}

#[derive(Debug, Serialize)]
pub struct Task {
    pub id: String,
    /// WEB-42. A task made in an offline copy's working copy has no key yet
    /// (S2): here it holds the provisional key, and answers carry null.
    #[serde(serialize_with = "confirmed_key")]
    pub key: String,
    pub project_id: String,
    pub project_key: String,
    /// Below 1 only in a working copy (a placeholder); answers carry null.
    #[serde(serialize_with = "confirmed_number")]
    pub number: i64,
    pub parent_id: Option<String>,
    pub title: String,
    pub description: String,
    pub status: String,
    pub priority: String,
    pub planned_start: Option<String>,
    pub planned_end: Option<String>,
    pub deadline: Option<String>,
    pub actual_start: Option<String>,
    pub completed_at: Option<String>,
    pub estimate_hours: Option<f64>,
    pub progress: i64,
    pub milestone: bool,
    pub labels: Value,
    pub assignee_id: Option<String>,
    pub watchers: Value,
    pub sort_key: String,
    pub created_at: String,
    pub updated_at: String,
    pub deleted_at: Option<String>,
    /// S2: "WEB-•3f2a" for a task made offline and not yet synced (the last
    /// four hex digits of its id); null once the authority gave it a key.
    pub provisional_key: Option<String>,
    /// Who reviews the task, and where its review is (ready, approved,
    /// changes; null when none was asked for).
    pub reviewer_id: Option<String>,
    pub review_state: Option<String>,
    /// Why the task is blocked; null when it is not.
    pub blocked_reason: Option<String>,
}

/// The mark in a provisional key (S2; docs/dev/SYNC.md, 12.8).
pub const PROVISIONAL_MARK: char = '\u{2022}';

fn confirmed_key<S: serde::Serializer>(key: &str, s: S) -> std::result::Result<S::Ok, S::Error> {
    if key.contains(PROVISIONAL_MARK) { s.serialize_none() } else { s.serialize_str(key) }
}

fn confirmed_number<S: serde::Serializer>(n: &i64, s: S) -> std::result::Result<S::Ok, S::Error> {
    if *n < 1 { s.serialize_none() } else { s.serialize_i64(*n) }
}

#[derive(Debug, Serialize)]
pub struct Event {
    pub seq: i64,
    pub id: String,
    pub at: String,
    pub project_id: Option<String>,
    pub actor_id: Option<String>,
    pub actor_name: Option<String>,
    pub via: String,
    pub agent: Option<String>,
    pub entity_type: String,
    pub entity_id: String,
    /// What the entity is called now, for display: a task's key and title.
    pub entity_key: Option<String>,
    pub entity_title: Option<String>,
    pub action: String,
    pub changes: Value,
    pub batch_id: Option<String>,
    /// When an import brought this event in (moves slice); None for native events.
    /// Every query that builds an Event selects `e.imported_at` for this
    /// (as EVENT_SQL does), never a fixed None: History and the audit log
    /// mark imported events from it (plan, section 5).
    pub imported_at: Option<String>,
}

pub fn workspace(c: &Connection) -> Result<Option<Workspace>> {
    Ok(c.query_row("SELECT id, name, timezone, working_days FROM workspace LIMIT 1", [], |r| {
        Ok(Workspace { id: r.get(0)?, name: r.get(1)?, timezone: r.get(2)?, working_days: r.get(3)? })
    })
    .optional()?)
}

pub fn owner(c: &Connection) -> Result<Option<Person>> {
    Ok(c.query_row(
        "SELECT id, name, colour, role FROM user WHERE role = 'owner' AND deleted_at IS NULL ORDER BY created_at LIMIT 1",
        [],
        |r| Ok(Person { id: r.get(0)?, name: r.get(1)?, colour: r.get(2)?, role: r.get(3)? }),
    )
    .optional()?)
}

pub fn people(c: &Connection) -> Result<Vec<Person>> {
    let mut stmt = c.prepare("SELECT id, name, colour, role FROM user WHERE deleted_at IS NULL ORDER BY name")?;
    let rows =
        stmt.query_map([], |r| Ok(Person { id: r.get(0)?, name: r.get(1)?, colour: r.get(2)?, role: r.get(3)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

const PROJECT_SQL: &str =
    "SELECT p.id, p.key, p.name, p.colour, p.status, p.lead_id, p.description, p.statuses, p.deleted_at, p.auto_schedule,
    (SELECT count(*) FROM task t WHERE t.project_id = p.id AND t.deleted_at IS NULL AND t.completed_at IS NULL),
    (SELECT count(*) FROM task t WHERE t.project_id = p.id AND t.deleted_at IS NULL),
    coalesce(p.require_review, 0)
  FROM project p";

fn project_row(r: &Row<'_>) -> rusqlite::Result<Project> {
    let statuses: String = r.get(7)?;
    Ok(Project {
        id: r.get(0)?,
        key: r.get(1)?,
        name: r.get(2)?,
        colour: r.get(3)?,
        status: r.get(4)?,
        lead_id: r.get(5)?,
        description: r.get(6)?,
        statuses: serde_json::from_str(&statuses).unwrap_or(Value::Null),
        deleted_at: r.get(8)?,
        auto_schedule: r.get::<_, i64>(9)? != 0,
        open_tasks: r.get(10)?,
        tasks: r.get(11)?,
        require_review: r.get::<_, i64>(12)? != 0,
    })
}

pub fn projects(c: &Connection, include_deleted: bool) -> Result<Vec<Project>> {
    let sql = format!(
        "{PROJECT_SQL} {} ORDER BY p.sort_key",
        if include_deleted { "" } else { "WHERE p.deleted_at IS NULL" }
    );
    let mut stmt = c.prepare(&sql)?;
    let rows = stmt.query_map([], project_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A project by id or by key.
pub fn project(c: &Connection, id_or_key: &str) -> Result<Project> {
    c.query_row(&format!("{PROJECT_SQL} WHERE p.id = ?1 OR p.key = ?1"), [id_or_key], project_row)
        .optional()?
        .ok_or(Error::NotFound("project"))
}

fn task_sql() -> String {
    "SELECT t.id, CASE WHEN t.number > 0 THEN p.key || '-' || t.number ELSE p.key || '-\u{2022}' || substr(t.id, -4) END,
        t.project_id, p.key, t.number, t.parent_id, t.title, t.description,
        t.status, t.priority, t.planned_start, t.planned_end, t.deadline, t.actual_start, t.completed_at,
        t.estimate_hours, t.progress, t.milestone, t.labels, t.sort_key, t.created_at, t.updated_at, t.deleted_at,
        t.assignee_id, t.watchers, t.reviewer_id, t.review_state, t.blocked_reason
     FROM task t JOIN project p ON p.id = t.project_id"
        .to_string()
}

fn task_row(r: &Row<'_>) -> rusqlite::Result<Task> {
    let labels: String = r.get(18)?;
    let watchers: String = r.get(24)?;
    let key: String = r.get(1)?;
    let number: i64 = r.get(4)?;
    Ok(Task {
        id: r.get(0)?,
        provisional_key: (number < 1).then(|| key.clone()),
        key,
        project_id: r.get(2)?,
        project_key: r.get(3)?,
        number,
        parent_id: r.get(5)?,
        title: r.get(6)?,
        description: r.get(7)?,
        status: r.get(8)?,
        priority: r.get(9)?,
        planned_start: r.get(10)?,
        planned_end: r.get(11)?,
        deadline: r.get(12)?,
        actual_start: r.get(13)?,
        completed_at: r.get(14)?,
        estimate_hours: r.get(15)?,
        progress: r.get(16)?,
        milestone: r.get::<_, i64>(17)? != 0,
        labels: serde_json::from_str(&labels).unwrap_or(Value::Array(Vec::new())),
        assignee_id: r.get(23)?,
        watchers: serde_json::from_str(&watchers).unwrap_or(Value::Array(Vec::new())),
        sort_key: r.get(19)?,
        created_at: r.get(20)?,
        updated_at: r.get(21)?,
        deleted_at: r.get(22)?,
        reviewer_id: r.get(25)?,
        review_state: r.get(26)?,
        blocked_reason: r.get(27)?,
    })
}

/// A project's tasks, in list order (parents before their subtasks is the
/// UI's job; this is sort_key order).
pub fn tasks(c: &Connection, project_id: &str, include_deleted: bool) -> Result<Vec<Task>> {
    let sql = format!(
        "{} WHERE t.project_id = ?1 {} ORDER BY t.sort_key, t.number",
        task_sql(),
        if include_deleted { "" } else { "AND t.deleted_at IS NULL" }
    );
    let mut stmt = c.prepare(&sql)?;
    let rows = stmt.query_map([project_id], task_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A task by id, or by key such as WEB-12.
pub fn task(c: &Connection, id_or_key: &str) -> Result<Task> {
    let by_key = id_or_key
        .rsplit_once('-')
        .and_then(|(k, n)| n.parse::<i64>().ok().map(|n| (k.to_string(), n)))
        .filter(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
    let found = match by_key {
        Some((key, n)) => c
            .query_row(
                &format!("{} WHERE p.key = ?1 AND t.number = ?2", task_sql()),
                rusqlite::params![key, n],
                task_row,
            )
            .optional()?,
        None => None,
    };
    match found {
        Some(t) => Ok(t),
        None => c
            .query_row(&format!("{} WHERE t.id = ?1", task_sql()), [id_or_key], task_row)
            .optional()?
            .ok_or(Error::NotFound("task")),
    }
}

const EVENT_SQL: &str = "SELECT e.seq, e.id, e.at, e.project_id, e.actor_id, u.name, e.via, e.agent, e.entity_type,
    e.entity_id, CASE WHEN e.entity_type = 'task' AND t.number > 0 THEN p.key || '-' || t.number
                      WHEN e.entity_type = 'task' THEN p.key || '-\u{2022}' || substr(t.id, -4) END,
    CASE WHEN e.entity_type = 'task' THEN t.title WHEN e.entity_type = 'project' THEN pp.name
         WHEN e.entity_type = 'label' THEN l.name END,
    e.action, e.changes, e.batch_id, e.imported_at
  FROM activity_event e
  LEFT JOIN user u ON u.id = e.actor_id
  LEFT JOIN task t ON e.entity_type = 'task' AND t.id = e.entity_id
  LEFT JOIN project p ON p.id = t.project_id
  LEFT JOIN project pp ON e.entity_type = 'project' AND pp.id = e.entity_id
  LEFT JOIN label l ON e.entity_type = 'label' AND l.id = e.entity_id";

fn event_row(r: &Row<'_>) -> rusqlite::Result<Event> {
    let changes: String = r.get(13)?;
    let actor_id: Option<String> = r.get(4)?;
    let mut actor_name: Option<String> = r.get(5)?;
    if actor_name.is_none() && actor_id.as_deref() == Some(super::SERVER_ADMIN) {
        actor_name = Some("Server admin".into());
    }
    Ok(Event {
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
        imported_at: r.get(15)?,
    })
}

/// One task's History, newest first.
pub fn task_history(c: &Connection, task_id: &str) -> Result<Vec<Event>> {
    let mut stmt =
        c.prepare(&format!("{EVENT_SQL} WHERE e.entity_type = 'task' AND e.entity_id = ?1 ORDER BY e.seq DESC"))?;
    let rows = stmt.query_map([task_id], event_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A project's Activity feed, newest first, `limit` events before `before`.
pub fn project_activity(c: &Connection, project_id: &str, before: Option<i64>, limit: i64) -> Result<Vec<Event>> {
    let mut stmt =
        c.prepare(&format!("{EVENT_SQL} WHERE e.project_id = ?1 AND e.seq < ?2 ORDER BY e.seq DESC LIMIT ?3"))?;
    let rows =
        stmt.query_map(rusqlite::params![project_id, before.unwrap_or(i64::MAX), limit.clamp(1, 500)], event_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug, Serialize)]
pub struct Label {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub colour: String,
    pub deleted_at: Option<String>,
}

/// A project's labels, deleted ones included (old tasks and events still
/// name them).
pub fn labels(c: &Connection, project_id: &str) -> Result<Vec<Label>> {
    let mut stmt = c.prepare(
        "SELECT id, project_id, name, colour, deleted_at FROM label WHERE project_id = ?1 ORDER BY deleted_at IS NOT NULL, name",
    )?;
    let rows = stmt.query_map([project_id], |r| {
        Ok(Label { id: r.get(0)?, project_id: r.get(1)?, name: r.get(2)?, colour: r.get(3)?, deleted_at: r.get(4)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The newest seq in the log, or 0.
pub fn head(c: &Connection) -> Result<i64> {
    Ok(c.query_row("SELECT coalesce(max(seq), 0) FROM activity_event", [], |r| r.get(0))?)
}
