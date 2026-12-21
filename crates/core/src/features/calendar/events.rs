//! Section 8's one rule that turns tasks into calendar events, for the iCal
//! feed, "Export .ics" and Google Calendar:
//! - a person's set is the tasks assigned to them; a project's set is all
//!   of its tasks (guests' sets wait for the server slice's roles)
//! - a task with a planned start, a planned end or a deadline is one event,
//!   from planned start to planned end, or on the one date that is set; a
//!   task with only a deadline shows on that day as "Due: WEB-42 Title"
//! - all-day, ending the day after the planned end (RFC 5545's end is
//!   exclusive); marked free; no alarms
//! - titled "WEB-42 Title" or "Done: WEB-42 Title"; open tasks, and tasks
//!   done in the last 90 days
//! - the body holds the project, status, assignee and deadline, and a link
//!   where the workspace has an address; never the description or comments

use chrono::{Duration, NaiveDate};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::util;
use crate::error::Result;

/// Done tasks stay in calendars this long (plan, section 8; judgment).
pub const DONE_KEEP_DAYS: i64 = 90;

/// Whose tasks a calendar holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Set {
    /// The tasks assigned to one person.
    Person(String),
    /// Every task of one project.
    Project(String),
    /// Every task of these projects (Google's "All tasks in these projects").
    Projects(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalEvent {
    pub task_id: String,
    pub key: String,
    pub summary: String,
    pub start: NaiveDate,
    /// The day after the last day (exclusive, as RFC 5545 and Google want).
    pub end: NaiveDate,
    pub done: bool,
    pub description: String,
    /// Rises on each logged change that shows in the event: see
    /// `last_change`.
    pub sequence: i64,
    /// The last such change, UTC.
    pub last_modified: String,
    pub url: Option<String>,
}

/// What the event rule needs to know about one task.
struct Row {
    id: String,
    key: String,
    title: String,
    status: String,
    statuses: String,
    project_name: String,
    project_key: String,
    planned_start: Option<String>,
    planned_end: Option<String>,
    deadline: Option<String>,
    completed_at: Option<String>,
    assignee: Option<String>,
    updated_at: String,
    project_id: String,
    assignee_id: Option<String>,
}

const SELECT: &str = "SELECT t.id, p.key || '-' || t.number, t.title, t.status, p.statuses, p.name, p.key,
        t.planned_start, t.planned_end, t.deadline, t.completed_at, u.name, t.updated_at, t.project_id, t.assignee_id
   FROM task t JOIN project p ON p.id = t.project_id LEFT JOIN user u ON u.id = t.assignee_id
  WHERE t.deleted_at IS NULL AND p.deleted_at IS NULL AND p.status <> 'archived'
    AND (t.planned_start IS NOT NULL OR t.planned_end IS NOT NULL OR t.deadline IS NOT NULL)";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        key: r.get(1)?,
        title: r.get(2)?,
        status: r.get(3)?,
        statuses: r.get(4)?,
        project_name: r.get(5)?,
        project_key: r.get(6)?,
        planned_start: r.get(7)?,
        planned_end: r.get(8)?,
        deadline: r.get(9)?,
        completed_at: r.get(10)?,
        assignee: r.get(11)?,
        updated_at: r.get(12)?,
        project_id: r.get(13)?,
        assignee_id: r.get(14)?,
    })
}

/// The last logged change that shows in a task's event: the task's own
/// events, its project's key, name or statuses, and its assignee's name.
/// Answers that event's seq and time. The seq is the event's SEQUENCE: it
/// rises on each such change, whichever row changed, and never falls (a
/// change of project or assignee is itself a newer task event).
const LAST_CHANGE: &str = "SELECT seq, at FROM (
    SELECT seq, at FROM activity_event WHERE entity_type = 'task' AND entity_id = ?1
    UNION ALL
    SELECT seq, at FROM activity_event e WHERE entity_type = 'project' AND entity_id = ?2
       AND EXISTS (SELECT 1 FROM json_each(e.changes) j
                    WHERE json_extract(j.value, '$.field') IN ('key', 'name', 'statuses'))
    UNION ALL
    SELECT seq, at FROM activity_event e WHERE entity_type = 'user' AND entity_id = ?3
       AND EXISTS (SELECT 1 FROM json_each(e.changes) j WHERE json_extract(j.value, '$.field') = 'name')
  ) ORDER BY seq DESC LIMIT 1";

/// The status's name and category ("todo", "active", "done").
pub fn status_info(statuses_json: &str, status: &str) -> (String, String) {
    let v: Value = serde_json::from_str(statuses_json).unwrap_or(Value::Null);
    v.as_array()
        .and_then(|a| a.iter().find(|s| s["id"] == status))
        .map(|s| {
            (s["name"].as_str().unwrap_or(status).to_string(), s["category"].as_str().unwrap_or("todo").to_string())
        })
        .unwrap_or_else(|| (status.to_string(), "todo".to_string()))
}

fn set_clause(set: &Set) -> (String, Vec<String>) {
    match set {
        Set::Person(uid) => (
            " AND t.assignee_id = ?1 \
              AND (NOT EXISTS (SELECT 1 FROM user g WHERE g.id = ?1 AND g.role = 'guest') \
                   OR EXISTS (SELECT 1 FROM membership m WHERE m.user_id = ?1 AND m.project_id = t.project_id AND m.deleted_at IS NULL))"
                .into(),
            vec![uid.clone()],
        ),
        Set::Project(pid) => (" AND t.project_id = ?1".into(), vec![pid.clone()]),
        Set::Projects(list) => (
            " AND t.project_id IN (SELECT value FROM json_each(?1))".into(),
            vec![serde_json::to_string(list).unwrap_or_else(|_| "[]".into())],
        ),
    }
}

/// The events of a set, ordered by start date and key.
pub fn events(c: &Connection, set: &Set, today: NaiveDate, base_url: Option<&str>) -> Result<Vec<CalEvent>> {
    let (clause, args) = set_clause(set);
    let sql = format!("{SELECT}{clause} ORDER BY t.project_id, t.number");
    let mut stmt = c.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args.iter()), row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for r in rows {
        if let Some(e) = to_event(c, r, today, base_url)? {
            out.push(e);
        }
    }
    out.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.key.cmp(&b.key)));
    Ok(out)
}

/// One task's event within a set, or None when the task is not in it.
pub fn event_for_task(
    c: &Connection,
    set: &Set,
    task_id: &str,
    today: NaiveDate,
    base_url: Option<&str>,
) -> Result<Option<CalEvent>> {
    let (clause, mut args) = set_clause(set);
    args.push(task_id.to_string());
    let sql = format!("{SELECT}{clause} AND t.id = ?2");
    let found = c.query_row(&sql, rusqlite::params_from_iter(args.iter()), row).optional()?;
    match found {
        Some(r) => to_event(c, r, today, base_url),
        None => Ok(None),
    }
}

fn to_event(c: &Connection, r: Row, today: NaiveDate, base_url: Option<&str>) -> Result<Option<CalEvent>> {
    let (status_name, category) = status_info(&r.statuses, &r.status);
    let done = category == "done";
    if done
        && let Some(fin) = r.completed_at.as_deref().and_then(util::date)
        && fin < today - Duration::days(DONE_KEEP_DAYS)
    {
        return Ok(None);
    }
    let ps = r.planned_start.as_deref().and_then(util::date);
    let pe = r.planned_end.as_deref().and_then(util::date);
    let dl = r.deadline.as_deref().and_then(util::date);
    let (start, last, only_deadline) = match (ps, pe, dl) {
        (Some(s), Some(e), _) => (s.min(e), s.max(e), false),
        (Some(d), None, _) | (None, Some(d), _) => (d, d, false),
        (None, None, Some(d)) => (d, d, true),
        (None, None, None) => return Ok(None),
    };
    let summary = if done {
        format!("Done: {} {}", r.key, r.title)
    } else if only_deadline {
        format!("Due: {} {}", r.key, r.title)
    } else {
        format!("{} {}", r.key, r.title)
    };
    let url = base_url.map(|b| format!("{}/t/{}", b.trim_end_matches('/'), r.key));
    let mut body = vec![
        format!("Project: {} ({})", r.project_name, r.project_key),
        format!("Status: {status_name}"),
        format!("Assignee: {}", r.assignee.as_deref().unwrap_or("Nobody")),
    ];
    if let Some(d) = dl {
        body.push(format!("Deadline: {}", d.format("%-d %b %Y")));
    }
    if let Some(u) = &url {
        body.push(format!("Open in Teambrew: {u}"));
    }
    let changed: Option<(i64, String)> = c
        .query_row(LAST_CHANGE, params![r.id, r.project_id, r.assignee_id], |x| Ok((x.get(0)?, x.get(1)?)))
        .optional()?;
    let (sequence, last_at) = match changed {
        Some((seq, at)) => (seq, Some(at)),
        None => (0, None),
    };
    Ok(Some(CalEvent {
        task_id: r.id,
        key: r.key,
        summary,
        start,
        end: last + Duration::days(1),
        done,
        description: body.join("\n"),
        sequence,
        last_modified: last_at.unwrap_or(r.updated_at),
        url,
    }))
}

// ---- iCalendar (RFC 5545) ----

fn ics_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Folds a content line at 75 octets, never inside a UTF-8 character.
fn fold(line: &str, out: &mut String) {
    let mut count = 0;
    for ch in line.chars() {
        let n = ch.len_utf8();
        if count + n > 75 {
            out.push_str("\r\n ");
            count = 1;
        }
        out.push(ch);
        count += n;
    }
    out.push_str("\r\n");
}

/// "2026-12-17T14:30:05.123Z" -> "20261217T143005Z".
fn ics_stamp(at: &str) -> String {
    let digits: String = at.chars().take(19).filter(|c| c.is_ascii_digit()).collect();
    if digits.len() == 14 { format!("{}T{}Z", &digits[..8], &digits[8..]) } else { "19700101T000000Z".into() }
}

/// A whole calendar: the feed and "Export .ics" both send this.
pub fn to_ics(name: &str, instance_id: &str, events: &[CalEvent]) -> String {
    let mut out = String::new();
    for l in
        ["BEGIN:VCALENDAR", "VERSION:2.0", "PRODID:-//Teambrew//Teambrew//EN", "CALSCALE:GREGORIAN", "METHOD:PUBLISH"]
    {
        fold(l, &mut out);
    }
    fold(&format!("X-WR-CALNAME:{}", ics_text(name)), &mut out);
    fold("REFRESH-INTERVAL;VALUE=DURATION:PT1H", &mut out);
    fold("X-PUBLISHED-TTL:PT1H", &mut out);
    for e in events {
        fold("BEGIN:VEVENT", &mut out);
        fold(&format!("UID:{}@{}", e.task_id, instance_id), &mut out);
        fold(&format!("DTSTAMP:{}", ics_stamp(&e.last_modified)), &mut out);
        fold(&format!("LAST-MODIFIED:{}", ics_stamp(&e.last_modified)), &mut out);
        fold(&format!("SEQUENCE:{}", e.sequence), &mut out);
        fold(&format!("DTSTART;VALUE=DATE:{}", e.start.format("%Y%m%d")), &mut out);
        fold(&format!("DTEND;VALUE=DATE:{}", e.end.format("%Y%m%d")), &mut out);
        fold(&format!("SUMMARY:{}", ics_text(&e.summary)), &mut out);
        fold(&format!("DESCRIPTION:{}", ics_text(&e.description)), &mut out);
        if let Some(u) = &e.url {
            fold(&format!("URL:{}", ics_text(u)), &mut out);
        }
        fold("TRANSP:TRANSPARENT", &mut out);
        fold("STATUS:CONFIRMED", &mut out);
        fold("END:VEVENT", &mut out);
    }
    fold("END:VCALENDAR", &mut out);
    out
}

// ---- Google Calendar ----

/// The event body Teambrew sends to Google for one task. Its hash is the
/// task's content_hash, so a change of anything shown (a project's key, an
/// assignee's name, a status's name) pushes again, and nothing else does.
pub fn google_body(e: &CalEvent, instance_id: &str) -> Value {
    json!({
        "id": util::event_id_for_task(&e.task_id),
        "summary": e.summary,
        "description": e.description,
        "start": { "date": e.start.format("%Y-%m-%d").to_string() },
        "end": { "date": e.end.format("%Y-%m-%d").to_string() },
        "transparency": "transparent",
        "status": "confirmed",
        "reminders": { "useDefault": false },
        "extendedProperties": { "private": { "crewline_task": e.task_id, "crewline_instance": instance_id } },
    })
}

pub fn content_hash(body: &Value) -> String {
    util::sha256_hex(&body.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_keeps_characters_whole() {
        let mut out = String::new();
        fold(&format!("SUMMARY:{}", "é".repeat(60)), &mut out);
        for line in out.split("\r\n") {
            assert!(line.len() <= 75, "{} octets", line.len());
        }
        let joined = out.replace("\r\n ", "");
        assert_eq!(joined, format!("SUMMARY:{}\r\n", "é".repeat(60)));
    }

    #[test]
    fn text_is_escaped() {
        assert_eq!(ics_text("a,b;c\\d\ne"), "a\\,b\\;c\\\\d\\ne");
        assert_eq!(ics_stamp("2026-12-17T14:30:05.123Z"), "20261217T143005Z");
    }
}
