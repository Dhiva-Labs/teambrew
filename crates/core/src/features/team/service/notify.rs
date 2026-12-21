//! In-app notifications (plan, section 8). They are made from the log, not
//! by the commands, so a change from any process (the app, `teambrew mcp`,
//! an import) notifies the same way. The live pump and the notification
//! reads call [`process`]; [`reminders`] adds "due tomorrow" and "overdue".
//! Notifications are not content: they are never logged or synced.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::Value;

use crate::clock;
use crate::db::Store;
use crate::error::Result;

/// Each kind, with the words its switch shows.
pub const KINDS: &[(&str, &str)] = &[
    ("assigned", "You were assigned a task"),
    ("mentioned", "You were mentioned in a comment"),
    ("comment", "Someone commented on a task you watch"),
    ("dates_moved", "Someone else moved the dates of your task"),
    ("due_tomorrow", "A task of yours is due tomorrow"),
    ("overdue", "A task of yours is overdue"),
    ("overwritten", "An offline change overwrote your edit"),
    ("nudged", "A lead nudged you about a task"),
    ("review_requested", "A task is ready for your review"),
    ("reviewed", "Your task was approved, or sent back with changes"),
    ("request", "Someone asks you to approve a change (you lead the project)"),
    ("request_decided", "Your request was approved or declined"),
    ("blocked", "A task in a project you lead is blocked"),
    ("team_overdue", "A task in a project you lead is overdue"),
];

pub fn is_kind(k: &str) -> bool {
    KINDS.iter().any(|(x, _)| *x == k)
}

/// The SQL test for "this task is not in a done status".
pub const NOT_DONE: &str = "NOT EXISTS (SELECT 1 FROM json_each(p.statuses) s
    WHERE json_extract(s.value, '$.id') = t.status AND json_extract(s.value, '$.category') = 'done')";

struct Ev {
    seq: i64,
    id: String,
    at: String,
    project_id: Option<String>,
    actor_id: Option<String>,
    via: String,
    agent: Option<String>,
    entity_type: String,
    entity_id: String,
    action: String,
    changes: Vec<Value>,
    /// Set on events an import brought in (the moves slice): history, which
    /// never notifies anyone.
    imported: bool,
}

impl Ev {
    fn change(&self, field: &str) -> Option<(&Value, &Value)> {
        self.changes.iter().find(|c| c["field"] == field).map(|c| (&c["old"], &c["new"]))
    }
    /// A person's own change in the app never notifies them; a change an AI
    /// or the API made in their name does.
    fn by_self(&self, uid: &str) -> bool {
        self.actor_id.as_deref() == Some(uid) && self.agent.is_none() && !matches!(self.via.as_str(), "mcp" | "api")
    }
}

fn enabled(tx: &Transaction<'_>, uid: &str, kind: &str) -> Result<bool> {
    let live: Option<i64> = tx
        .query_row("SELECT 1 FROM user WHERE id = ?1 AND deleted_at IS NULL AND disabled = 0", [uid], |r| r.get(0))
        .optional()?;
    if live.is_none() {
        return Ok(false);
    }
    let on: Option<bool> = tx
        .query_row("SELECT enabled FROM notification_setting WHERE user_id = ?1 AND kind = ?2", [uid, kind], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(on.unwrap_or(true))
}

/// The SQL test for "person `uid` may see task `t`": anyone but a guest, or
/// a guest who is a member of the task's project now (plan, section 8). The
/// caller binds `uid` and joins the task as `t`.
pub const MAY_SEE: &str = "(NOT EXISTS (SELECT 1 FROM user g WHERE g.id = {uid} AND g.role = 'guest')
    OR EXISTS (SELECT 1 FROM membership m WHERE m.user_id = {uid} AND m.project_id = t.project_id
               AND m.deleted_at IS NULL))";

/// Whether `uid` may see `task_id` now. A notification shows the task's key
/// and title, so nobody is notified about a task they can't see.
fn may_see(tx: &Transaction<'_>, uid: &str, task_id: &str) -> Result<bool> {
    let sql = format!("SELECT 1 FROM task t WHERE t.id = ?2 AND {}", MAY_SEE.replace("{uid}", "?1"));
    Ok(tx.query_row(&sql, [uid, task_id], |r| r.get::<_, i64>(0)).optional()?.is_some())
}

#[allow(clippy::too_many_arguments)]
fn add(
    tx: &Transaction<'_>,
    uid: &str,
    kind: &str,
    seq: Option<i64>,
    task_id: &str,
    project_id: Option<&str>,
    actor_id: Option<&str>,
    reference: &str,
    at: &str,
) -> Result<usize> {
    if !enabled(tx, uid, kind)? || !may_see(tx, uid, task_id)? {
        return Ok(0);
    }
    Ok(tx.execute(
        "INSERT OR IGNORE INTO notification (id, user_id, kind, event_seq, task_id, project_id, actor_id, ref, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![clock::new_id(), uid, kind, seq, task_id, project_id, actor_id, reference, at],
    )?)
}

/// Inserts a direct in-app notification inside a command transaction (used by
/// S2 offline edits for `overwritten` notices).
pub fn insert_direct(
    w: &mut crate::service::W<'_>,
    uid: &str,
    kind: &str,
    task_id: &str,
    event_seq: i64,
) -> Result<()> {
    let project_id: Option<String> =
        w.tx.query_row("SELECT project_id FROM task WHERE id = ?1", [task_id], |r| r.get(0)).optional()?;
    let reference = format!("{kind}:{task_id}:{event_seq}");
    let _ = add(
        w.tx,
        uid,
        kind,
        Some(event_seq),
        task_id,
        project_id.as_deref(),
        w.actor_id.as_deref(),
        &reference,
        &w.at,
    )?;
    Ok(())
}

fn task_people(tx: &Transaction<'_>, task_id: &str) -> Result<(Option<String>, Vec<String>)> {
    let row: Option<(Option<String>, String)> = tx
        .query_row("SELECT assignee_id, watchers FROM task WHERE id = ?1", [task_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(match row {
        Some((a, w)) => (a, serde_json::from_str::<Vec<String>>(&w).unwrap_or_default()),
        None => (None, Vec::new()),
    })
}

fn ids(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// Who leads a project: its lead rows, and the person named its lead when
/// no row says otherwise. With nobody there, the workspace's owner.
pub fn project_leads(tx: &rusqlite::Connection, project_id: &str) -> Result<Vec<String>> {
    let mut stmt = tx.prepare(
        "SELECT m.user_id FROM membership m JOIN user u ON u.id = m.user_id
          WHERE m.project_id = ?1 AND m.role = 'lead' AND m.deleted_at IS NULL AND u.deleted_at IS NULL
         UNION
         SELECT p.lead_id FROM project p JOIN user u ON u.id = p.lead_id
          WHERE p.id = ?1 AND u.deleted_at IS NULL AND NOT EXISTS (
            SELECT 1 FROM membership m WHERE m.project_id = p.id AND m.user_id = p.lead_id AND m.deleted_at IS NULL
              AND m.role <> 'lead')",
    )?;
    let mut out: Vec<String> = stmt.query_map([project_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    if out.is_empty()
        && let Some(o) = tx
            .query_row("SELECT id FROM user WHERE role = 'owner' AND deleted_at IS NULL LIMIT 1", [], |r| r.get(0))
            .optional()?
    {
        out.push(o);
    }
    Ok(out)
}

fn notify_event(tx: &Transaction<'_>, e: &Ev) -> Result<usize> {
    let mut n = 0;
    let note = |uid: &str, kind: &str, task: &str| -> Result<usize> {
        if e.by_self(uid) {
            return Ok(0);
        }
        add(tx, uid, kind, Some(e.seq), task, e.project_id.as_deref(), e.actor_id.as_deref(), &e.id, &e.at)
    };
    match e.entity_type.as_str() {
        "task" if e.action != "left_project" => {
            if let Some((_, Value::String(uid))) = e.change("assignee_id") {
                n += note(uid, "assigned", &e.entity_id)?;
            }
            if let Some((_, Value::String(state))) = e.change("review_state") {
                let (assignee, _) = task_people(tx, &e.entity_id)?;
                if state == "ready" {
                    let reviewer: Option<String> = tx
                        .query_row("SELECT reviewer_id FROM task WHERE id = ?1", [&e.entity_id], |r| r.get(0))
                        .optional()?
                        .flatten();
                    if let Some(uid) = reviewer {
                        n += note(&uid, "review_requested", &e.entity_id)?;
                    }
                } else if let Some(uid) = assignee {
                    n += note(&uid, "reviewed", &e.entity_id)?;
                }
            }
            if let Some((Value::Null, Value::String(_))) = e.change("blocked_reason")
                && let Some(pid) = e.project_id.as_deref()
            {
                for uid in project_leads(tx, pid)? {
                    n += note(&uid, "blocked", &e.entity_id)?;
                }
            }
            let dates = ["planned_start", "planned_end", "deadline"].iter().any(|f| e.change(f).is_some());
            if dates && matches!(e.action.as_str(), "updated" | "reverted") {
                let (assignee, _) = task_people(tx, &e.entity_id)?;
                if let Some(uid) = assignee {
                    n += note(&uid, "dates_moved", &e.entity_id)?;
                }
            }
        }
        "comment" => {
            let task_id: Option<String> =
                tx.query_row("SELECT task_id FROM comment WHERE id = ?1", [&e.entity_id], |r| r.get(0)).optional()?;
            let Some(task_id) = task_id else { return Ok(0) };
            let (old, new) = match e.change("mentions") {
                Some((o, n)) => (ids(o), ids(n)),
                None => (Vec::new(), Vec::new()),
            };
            let fresh: Vec<&String> = new.iter().filter(|u| !old.contains(u)).collect();
            for uid in &fresh {
                n += note(uid, "mentioned", &task_id)?;
            }
            if matches!(e.action.as_str(), "commented" | "created") {
                let (_, watchers) = task_people(tx, &task_id)?;
                for uid in watchers.iter().filter(|u| !new.contains(u)) {
                    n += note(uid, "comment", &task_id)?;
                }
            }
        }
        "follow_up" if e.action == "created" => {
            if let (Some((_, Value::String(task))), Some((_, Value::String(to)))) =
                (e.change("task_id"), e.change("to_user"))
            {
                n += note(to, "nudged", task)?;
            }
        }
        "access_request" => {
            let task = match e.change("task_id") {
                Some((_, Value::String(t))) => Some(t.clone()),
                _ => tx
                    .query_row("SELECT task_id FROM access_request WHERE id = ?1", [&e.entity_id], |r| r.get(0))
                    .optional()?
                    .flatten(),
            };
            let Some(task) = task else { return Ok(n) };
            if e.action == "created"
                && let Some(pid) = e.project_id.as_deref()
            {
                for uid in project_leads(tx, pid)? {
                    n += note(&uid, "request", &task)?;
                }
            } else if let Some((_, Value::String(status))) = e.change("status")
                && matches!(status.as_str(), "approved" | "declined")
            {
                let by: Option<String> = tx
                    .query_row("SELECT requested_by FROM access_request WHERE id = ?1", [&e.entity_id], |r| r.get(0))
                    .optional()?;
                if let Some(uid) = by {
                    n += note(&uid, "request_decided", &task)?;
                }
            }
        }
        _ => {}
    }
    Ok(n)
}

fn head(tx: &Transaction<'_>) -> Result<(i64, Option<String>)> {
    Ok(tx
        .query_row("SELECT seq, id FROM activity_event ORDER BY seq DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .unwrap_or((0, None)))
}

fn set_cursor(tx: &Transaction<'_>, seq: i64, id: Option<&str>) -> Result<()> {
    tx.execute(
        "INSERT INTO team_cursor (name, seq, event_id) VALUES ('notify', ?1, ?2)
         ON CONFLICT(name) DO UPDATE SET seq = excluded.seq, event_id = excluded.event_id",
        rusqlite::params![seq, id],
    )?;
    Ok(())
}

/// The most events one write transaction reads.
const PAGE: usize = 2000;

/// Reads the log past the notifier's cursor, to its end, and adds the
/// notifications it causes. Returns how many were added. Safe to call from
/// anywhere, any number of times: each page of the log is read in one write
/// transaction, so a long backlog never holds the write lock for long.
pub fn process(store: &Store) -> Result<usize> {
    let mut added = 0;
    loop {
        let (n, read) = process_page(store)?;
        added += n;
        if read < PAGE {
            return Ok(added);
        }
    }
}

/// One page of [`process`]: (notifications added, events read).
fn process_page(store: &Store) -> Result<(usize, usize)> {
    store.write(|tx| {
        let cursor: Option<(i64, Option<String>)> = tx
            .query_row("SELECT seq, event_id FROM team_cursor WHERE name = 'notify'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let Some((seq, id)) = cursor else {
            let (h, hid) = head(tx)?;
            set_cursor(tx, h, hid.as_deref())?;
            return Ok((0, 0));
        };
        if seq > 0 {
            let there: Option<String> =
                tx.query_row("SELECT id FROM activity_event WHERE seq = ?1", [seq], |r| r.get(0)).optional()?;
            if there.is_none() || there != id {
                // The log was replaced (a restore): start again from its end.
                let (h, hid) = head(tx)?;
                set_cursor(tx, h, hid.as_deref())?;
                return Ok((0, 0));
            }
        }
        let evs: Vec<Ev> = {
            let mut stmt = tx.prepare(
                "SELECT seq, id, at, project_id, actor_id, via, agent, entity_type, entity_id, action, changes,
                        imported_at IS NOT NULL OR import_batch_id IS NOT NULL OR action = 'imported'
                 FROM activity_event WHERE seq > ?1 ORDER BY seq LIMIT ?2",
            )?;
            stmt.query_map([seq, PAGE as i64], |r| {
                let changes: String = r.get(10)?;
                Ok(Ev {
                    seq: r.get(0)?,
                    id: r.get(1)?,
                    at: r.get(2)?,
                    project_id: r.get(3)?,
                    actor_id: r.get(4)?,
                    via: r.get(5)?,
                    agent: r.get(6)?,
                    entity_type: r.get(7)?,
                    entity_id: r.get(8)?,
                    action: r.get(9)?,
                    changes: serde_json::from_str(&changes).unwrap_or_default(),
                    imported: r.get(11)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        let mut n = 0;
        for e in evs.iter().filter(|e| !e.imported) {
            n += notify_event(tx, e)?;
        }
        if let Some(last) = evs.last() {
            set_cursor(tx, last.seq, Some(&last.id))?;
        }
        Ok((n, evs.len()))
    })
}

/// "Due tomorrow" and "overdue" for each assigned, open task, once per due
/// date. The due date is the deadline, or else the planned end.
pub fn reminders(store: &Store, today: chrono::NaiveDate) -> Result<usize> {
    let tomorrow = (today + chrono::Duration::days(1)).format("%Y-%m-%d").to_string();
    let today = today.format("%Y-%m-%d").to_string();
    let now = clock::now();
    store.write(|tx| {
        let due: Vec<(String, String, String, String)> = {
            let mut stmt = tx.prepare(&format!(
                "SELECT t.id, t.project_id, t.assignee_id, coalesce(t.deadline, t.planned_end) AS due
                 FROM task t JOIN project p ON p.id = t.project_id
                 WHERE t.deleted_at IS NULL AND p.deleted_at IS NULL AND t.assignee_id IS NOT NULL
                   AND coalesce(t.deadline, t.planned_end) IS NOT NULL
                   AND coalesce(t.deadline, t.planned_end) <= ?1 AND {NOT_DONE}"
            ))?;
            stmt.query_map([&tomorrow], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut n = 0;
        for (task, project, uid, date) in due {
            let kind = if date == tomorrow {
                "due_tomorrow"
            } else if date < today {
                "overdue"
            } else {
                continue;
            };
            n += add(tx, &uid, kind, None, &task, Some(&project), None, &date, &now)?;
            if kind == "overdue" {
                tell_leads(tx, &uid, &task, &project, &date, &now)?;
            }
        }
        Ok(n)
    })
}

/// "Due tomorrow" and "overdue" for each assigned, open task at `now`, using
/// each person's timezone, else the workspace's, else UTC
/// (`features::release_ops::when::person_zone`).
pub fn reminders_at(store: &Store, now: chrono::DateTime<chrono::Utc>) -> Result<usize> {
    let at = clock::now();
    store.write(|tx| {
        let ws_tz: Option<String> = crate::service::query::workspace(tx)?.map(|w| w.timezone);
        let due: Vec<(String, String, String, String, Option<String>)> = {
            let mut stmt = tx.prepare(&format!(
                "SELECT t.id, t.project_id, t.assignee_id, substr(coalesce(t.deadline, t.planned_end), 1, 10), u.timezone
                 FROM task t JOIN project p ON p.id = t.project_id JOIN user u ON u.id = t.assignee_id
                 WHERE t.deleted_at IS NULL AND p.deleted_at IS NULL
                   AND u.deleted_at IS NULL AND u.disabled = 0
                   AND coalesce(t.deadline, t.planned_end) IS NOT NULL AND {NOT_DONE}"
            ))?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut n = 0;
        for (task, project, uid, raw_due, user_tz) in due {
            let Some(due_date) = crate::features::release_ops::when::date_part(&raw_due) else {
                continue;
            };
            let tz = crate::features::release_ops::when::person_zone(user_tz.as_deref(), ws_tz.as_deref());
            let today = now.with_timezone(&tz).date_naive();
            let tomorrow = today + chrono::Duration::days(1);
            let kind = if due_date == tomorrow {
                "due_tomorrow"
            } else if due_date < today {
                "overdue"
            } else {
                continue;
            };
            let date = due_date.format("%Y-%m-%d").to_string();
            n += add(tx, &uid, kind, None, &task, Some(&project), None, &date, &at)?;
            if kind == "overdue" {
                tell_leads(tx, &uid, &task, &project, &date, &at)?;
            }
        }
        Ok(n)
    })
}

/// One "due tomorrow" or "overdue" reminder from the scheduler
/// (`features::release_ops`), inside its write transaction. The same rules
/// as [`reminders`]: the person's switch, what they may see, and once per
/// task, kind and due date (`ref` is the due date), so the two never show
/// the same reminder twice. Returns how many rows it added (0 or 1).
pub fn remind(
    tx: &Transaction<'_>,
    uid: &str,
    kind: &str,
    task_id: &str,
    project_id: &str,
    due: &str,
) -> Result<usize> {
    if !matches!(kind, "due_tomorrow" | "overdue") {
        return Err(crate::error::invalid(format!("{kind} is not a reminder kind")));
    }
    let now = clock::now();
    let n = add(tx, uid, kind, None, task_id, Some(project_id), None, due, &now)?;
    if kind == "overdue" {
        // The lead hears once per task and due date too; not counted, so the
        // scheduler's "one row per person" stays true.
        tell_leads(tx, uid, task_id, project_id, due, &now)?;
    }
    Ok(n)
}

/// "Overdue" for the project's leads, once per task and due date, never
/// to the assignee themselves.
fn tell_leads(
    tx: &Transaction<'_>,
    assignee: &str,
    task_id: &str,
    project_id: &str,
    due: &str,
    at: &str,
) -> Result<usize> {
    let mut n = 0;
    for lead in project_leads(tx, project_id)?.into_iter().filter(|l| l != assignee) {
        n += add(tx, &lead, "team_overdue", None, task_id, Some(project_id), None, due, at)?;
    }
    Ok(n)
}

/// Marks some (or, with None, all) of a person's notifications read.
pub fn mark_read(store: &Store, uid: &str, ids: Option<&[String]>) -> Result<usize> {
    let now = clock::now();
    store.write(|tx| match ids {
        None => Ok(tx.execute(
            "UPDATE notification SET read_at = ?2 WHERE user_id = ?1 AND read_at IS NULL",
            rusqlite::params![uid, now],
        )?),
        Some(list) => {
            let mut n = 0;
            for id in list {
                n += tx.execute(
                    "UPDATE notification SET read_at = ?3 WHERE user_id = ?1 AND id = ?2 AND read_at IS NULL",
                    rusqlite::params![uid, id, now],
                )?;
            }
            Ok(n)
        }
    })
}

/// Turns one kind on or off for a person.
pub fn set_enabled(store: &Store, uid: &str, kind: &str, on: bool) -> Result<()> {
    let now = clock::now();
    store.write(|tx| {
        tx.execute(
            "INSERT INTO notification_setting (user_id, kind, enabled, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(user_id, kind) DO UPDATE SET enabled = excluded.enabled, updated_at = excluded.updated_at",
            rusqlite::params![uid, kind, on, now],
        )?;
        Ok(())
    })
}
