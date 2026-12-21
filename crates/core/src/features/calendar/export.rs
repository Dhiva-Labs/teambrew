//! Exports and the reading half of CSV import:
//! - tasks as CSV, filtered by project, status, assignee and dates
//! - the whole workspace as JSON, built from an allow-list: the content
//!   tables' logged columns and the content events of the log. Credentials,
//!   sessions, tokens, feed links and Google links are never in it.
//! - a CSV file's header and rows, and a first guess at its columns

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::events::status_info;
use super::util;
use crate::error::{Error, Result, invalid};
use crate::service::fields;

#[derive(Debug, Default, Deserialize)]
pub struct TaskFilter {
    /// A project id or key.
    pub project: Option<String>,
    /// "open", "todo", "active" or "done" (the status's category), or a
    /// status id of the chosen project.
    pub status: Option<String>,
    /// A person id, or "none" for unassigned.
    pub assignee: Option<String>,
    /// Tasks whose planned dates, deadline or finish touch this period.
    pub from: Option<String>,
    pub to: Option<String>,
    #[serde(default)]
    pub include_deleted: Option<String>,
}

const TASK_COLUMNS: &[&str] = &[
    "Key",
    "Title",
    "Project",
    "Status",
    "Priority",
    "Assignee",
    "Planned start",
    "Planned end",
    "Deadline",
    "Actual start",
    "Finished",
    "Estimate (hours)",
    "Progress (%)",
    "Milestone",
    "Labels",
    "Parent",
    "Description",
];

fn opt(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// The tasks the filter picks, as CSV with a header row.
pub fn tasks_csv(c: &Connection, f: &TaskFilter) -> Result<String> {
    let project_id = match opt(&f.project) {
        Some(p) => Some(crate::service::query::project(c, p)?.id),
        None => None,
    };
    let from = match opt(&f.from) {
        Some(d) => Some(util::date(d).ok_or_else(|| invalid("from must be a date, YYYY-MM-DD"))?),
        None => None,
    };
    let to = match opt(&f.to) {
        Some(d) => Some(util::date(d).ok_or_else(|| invalid("to must be a date, YYYY-MM-DD"))?),
        None => None,
    };
    let deleted = matches!(f.include_deleted.as_deref(), Some("1" | "true"));
    let mut stmt = c.prepare(
        "SELECT p.key || '-' || t.number, t.title, p.key || ' ' || p.name, t.status, p.statuses, t.priority, u.name,
                t.planned_start, t.planned_end, t.deadline, t.actual_start, t.completed_at, t.estimate_hours,
                t.progress, t.milestone, t.labels, pp.key || '-' || par.number, t.description, t.assignee_id,
                t.project_id, t.deleted_at, p.deleted_at
           FROM task t JOIN project p ON p.id = t.project_id
           LEFT JOIN user u ON u.id = t.assignee_id
           LEFT JOIN task par ON par.id = t.parent_id LEFT JOIN project pp ON pp.id = par.project_id
          ORDER BY p.key, t.number",
    )?;
    let label_names: std::collections::HashMap<String, String> = {
        let mut s = c.prepare("SELECT id, name FROM label")?;
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
    };
    let mut w = csv::Writer::from_writer(Vec::new());
    let io = |e: csv::Error| Error::Refused(e.to_string());
    w.write_record(TASK_COLUMNS).map_err(io)?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let pid: String = r.get(19)?;
        let t_deleted: Option<String> = r.get(20)?;
        let p_deleted: Option<String> = r.get(21)?;
        if project_id.as_ref().is_some_and(|want| want != &pid) {
            continue;
        }
        if !deleted && (t_deleted.is_some() || p_deleted.is_some()) {
            continue;
        }
        let status: String = r.get(3)?;
        let statuses: String = r.get(4)?;
        let (status_name, cat) = status_info(&statuses, &status);
        if let Some(s) = opt(&f.status) {
            let keep = match s {
                "open" => cat != "done",
                "todo" | "active" | "done" => cat == s,
                id => status == id,
            };
            if !keep {
                continue;
            }
        }
        let assignee: Option<String> = r.get(18)?;
        if let Some(a) = opt(&f.assignee) {
            let keep = if a == "none" { assignee.is_none() } else { assignee.as_deref() == Some(a) };
            if !keep {
                continue;
            }
        }
        let dates: Vec<Option<String>> = vec![r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?];
        if from.is_some() || to.is_some() {
            // The task's span: from its earliest date to its latest.
            let ds: Vec<_> = dates.iter().flatten().filter_map(|d| util::date(d)).collect();
            let (Some(lo), Some(hi)) = (ds.iter().min(), ds.iter().max()) else { continue };
            if from.is_some_and(|f| *hi < f) || to.is_some_and(|t| *lo > t) {
                continue;
            }
        }
        let labels: String = r.get(15)?;
        let labels: Vec<String> = serde_json::from_str::<Vec<String>>(&labels)
            .unwrap_or_default()
            .iter()
            .filter_map(|id| label_names.get(id).cloned())
            .collect();
        let estimate: Option<f64> = r.get(12)?;
        let progress: i64 = r.get(13)?;
        let milestone: bool = r.get(14)?;
        let text = |i: usize| -> rusqlite::Result<String> { Ok(r.get::<_, Option<String>>(i)?.unwrap_or_default()) };
        let mut rec = vec![text(0)?, text(1)?, text(2)?, status_name, text(5)?, text(6)?];
        rec.extend(dates.into_iter().map(|d| d.unwrap_or_default()));
        rec.extend([
            estimate.map(|e| e.to_string()).unwrap_or_default(),
            progress.to_string(),
            if milestone { "Yes".into() } else { String::new() },
            labels.join(", "),
            text(16)?,
            text(17)?,
        ]);
        w.write_record(rec.iter().map(|s| util::safe_cell(s))).map_err(io)?;
    }
    let bytes = w.into_inner().map_err(|e| Error::Refused(e.to_string()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Entity types whose events go into an export: the content allow-list
/// (plan, section 5's sync allow-list). Credential and access events stay.
pub const EXPORTED_EVENT_TYPES: &[&str] =
    &["workspace", "user", "project", "task", "label", "membership", "dependency", "comment", "holiday", "baseline"];

/// The whole workspace as JSON. Built only from `fields::CONTENT_TABLES`,
/// their logged columns and the content events, so a table another part of
/// Teambrew adds for sessions, tokens or links can never slip in.
pub fn workspace_json(c: &Connection) -> Result<Value> {
    let info = crate::ops::file_info(c)?;
    let mut tables = Map::new();
    for t in fields::CONTENT_TABLES {
        let cols = fields::logged_columns(t);
        let mut names: Vec<&str> = vec!["id", "created_at", "updated_at"];
        names.extend(cols.iter().map(|c| c.name));
        let sql = format!("SELECT {} FROM {t} ORDER BY created_at, id", names.join(", "));
        let mut stmt = c.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let mut m = Map::new();
            for (i, n) in names.iter().enumerate().take(3) {
                m.insert(n.to_string(), fields::to_json(fields::Kind::Text, r.get_ref(i)?));
            }
            for (i, col) in cols.iter().enumerate() {
                m.insert(col.name.to_string(), fields::to_json(col.kind, r.get_ref(i + 3)?));
            }
            out.push(Value::Object(m));
        }
        tables.insert(t.to_string(), Value::Array(out));
    }
    let types = serde_json::to_string(EXPORTED_EVENT_TYPES)?;
    let mut stmt = c.prepare(
        "SELECT seq, id, project_id, at, actor_id, via, agent, entity_type, entity_id, action, changes, batch_id
           FROM activity_event WHERE entity_type IN (SELECT value FROM json_each(?1)) ORDER BY seq",
    )?;
    let events: Vec<Value> = stmt
        .query_map([types], |r| {
            let changes: String = r.get(10)?;
            Ok(json!({
                "seq": r.get::<_, i64>(0)?,
                "id": r.get::<_, String>(1)?,
                "project_id": r.get::<_, Option<String>>(2)?,
                "at": r.get::<_, String>(3)?,
                "actor_id": r.get::<_, Option<String>>(4)?,
                "via": r.get::<_, String>(5)?,
                "agent": r.get::<_, Option<String>>(6)?,
                "entity_type": r.get::<_, String>(7)?,
                "entity_id": r.get::<_, String>(8)?,
                "action": r.get::<_, String>(9)?,
                "changes": serde_json::from_str::<Value>(&changes).unwrap_or(Value::Null),
                "batch_id": r.get::<_, Option<String>>(11)?,
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(json!({
        "format": "teambrew-workspace-export",
        "format_version": 1,
        "exported_at": crate::clock::now(),
        "crewline_version": crate::ops::upgrade::VERSION,
        "schema": info.schema,
        "instance_id": info.instance_id,
        "note": "Credentials, sessions, tokens, calendar links and Google links are never exported.",
        "tables": tables,
        "activity": events,
    }))
}

// ---- Reading a CSV file for import ----

#[derive(Debug, Serialize)]
pub struct Parsed {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

/// Reads CSV text: a header row, then rows. Takes commas, semicolons or
/// tabs (whichever the header uses most), quoted cells and a byte-order mark.
pub fn parse_csv(text: &str) -> Result<Parsed> {
    let text = text.trim_start_matches('\u{feff}');
    let first = text.lines().next().unwrap_or("");
    let delim = b",;\t".iter().copied().max_by_key(|d| first.bytes().filter(|b| b == d).count()).unwrap_or(b',');
    let mut rdr =
        csv::ReaderBuilder::new().delimiter(delim).flexible(true).has_headers(false).from_reader(text.as_bytes());
    let mut all = Vec::new();
    for rec in rdr.records() {
        let rec = rec.map_err(|e| invalid(format!("This file is not CSV that Teambrew can read: {e}")))?;
        all.push(rec.iter().map(str::to_string).collect::<Vec<_>>());
    }
    if all.is_empty() {
        return Err(invalid("The file is empty"));
    }
    let headers: Vec<String> = all.remove(0).into_iter().map(|h| h.trim().to_string()).collect();
    if headers.iter().all(String::is_empty) {
        return Err(invalid("The first row should name the columns"));
    }
    if headers.len() > 100 {
        return Err(invalid("The file has more than 100 columns"));
    }
    // Blank rows stay, so row numbers match the spreadsheet; import skips them.
    Ok(Parsed { headers, rows: all })
}

/// A first guess at what each column holds, from its header.
pub fn suggest_mapping(headers: &[String]) -> Vec<Option<String>> {
    let mut used = std::collections::HashSet::new();
    headers
        .iter()
        .map(|h| {
            let h = h.to_lowercase().replace(['_', '-'], " ");
            let h = h.trim();
            let f = match h {
                "title" | "name" | "task" | "task name" | "summary" | "subject" => "title",
                "description" | "notes" | "details" | "body" => "description",
                "status" | "state" | "column" => "status",
                "priority" => "priority",
                "planned start" | "start" | "start date" | "begin" => "planned_start",
                "planned end" | "end" | "end date" | "finish" | "planned finish" => "planned_end",
                "deadline" | "due" | "due date" | "due on" => "deadline",
                "actual start" | "started" => "actual_start",
                "finished" | "completed" | "completed at" | "done" | "done on" | "finished on" | "completed on" => {
                    "completed_at"
                }
                "estimate" | "estimate (hours)" | "estimate hours" | "hours" | "estimated hours" => "estimate_hours",
                "progress" | "progress (%)" | "percent complete" | "% complete" => "progress",
                "milestone" => "milestone",
                "labels" | "label" | "tags" | "tag" => "labels",
                "assignee" | "assigned to" | "owner" | "who" => "assignee",
                _ => return None,
            };
            used.insert(f).then(|| f.to_string())
        })
        .collect()
}
