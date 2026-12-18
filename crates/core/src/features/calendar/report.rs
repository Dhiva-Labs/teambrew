//! The Done report: what finished in a period, grouped by project and by
//! person, each against its planned end (or its deadline when it has no
//! planned end), with totals and the on-time rate; and Open work: what is
//! overdue and what is due soon. One function feeds the screen and the CSV.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rusqlite::Connection;
use serde::Serialize;

use super::events::status_info;
use super::util;
use crate::error::{Result, invalid};

/// "Due soon" looks this many days ahead.
pub const SOON_DAYS: i64 = 7;

#[derive(Debug, Clone, Serialize)]
pub struct DoneRow {
    pub task_id: String,
    pub key: String,
    pub title: String,
    pub project_id: String,
    pub project_key: String,
    pub project_name: String,
    pub project_colour: String,
    pub assignee_id: Option<String>,
    pub assignee_name: Option<String>,
    pub planned_end: Option<String>,
    pub deadline: Option<String>,
    pub completed_at: String,
    /// What it is measured against: "planned_end", "deadline" or null.
    pub against: Option<&'static str>,
    /// Finished minus target, in days: above 0 is late, 0 or less on time.
    pub days_late: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Totals {
    pub done: usize,
    pub on_time: usize,
    pub late: usize,
    pub no_date: usize,
    /// on_time / (on_time + late); null when nothing had a date.
    pub on_time_rate: Option<f64>,
}

impl Totals {
    fn add(&mut self, r: &DoneRow) {
        self.done += 1;
        match r.days_late {
            Some(d) if d > 0 => self.late += 1,
            Some(_) => self.on_time += 1,
            None => self.no_date += 1,
        }
        let dated = self.on_time + self.late;
        self.on_time_rate = (dated > 0).then(|| self.on_time as f64 / dated as f64);
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Group {
    pub id: Option<String>,
    pub name: String,
    pub colour: Option<String>,
    pub totals: Totals,
    pub tasks: Vec<DoneRow>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenRow {
    pub task_id: String,
    pub key: String,
    pub title: String,
    pub project_key: String,
    pub project_name: String,
    pub assignee_name: Option<String>,
    pub status_name: String,
    pub planned_end: Option<String>,
    pub deadline: Option<String>,
    /// The earliest of planned end and deadline.
    pub due: String,
    /// Today minus due: above 0 is overdue by that many days.
    pub days_over: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoneReport {
    pub from: String,
    pub to: String,
    pub today: String,
    pub totals: Totals,
    pub by_project: Vec<Group>,
    pub by_person: Vec<Group>,
    pub tasks: Vec<DoneRow>,
    pub overdue: Vec<OpenRow>,
    pub due_soon: Vec<OpenRow>,
    pub soon_days: i64,
    /// The workspace's name, for the printed report's heading.
    pub workspace: String,
}

fn days(a: NaiveDate, b: NaiveDate) -> i64 {
    (a - b).num_days()
}

/// The report for finished dates from `from` to `to`, both included.
pub fn done_report(c: &Connection, from: &str, to: &str, today: NaiveDate) -> Result<DoneReport> {
    let f = util::date(from).ok_or_else(|| invalid("from must be a date, YYYY-MM-DD"))?;
    let t = util::date(to).ok_or_else(|| invalid("to must be a date, YYYY-MM-DD"))?;
    if t < f {
        return Err(invalid("The period ends before it starts"));
    }
    if days(t, f) > 366 * 5 {
        return Err(invalid("Choose a period of at most five years"));
    }
    let mut stmt = c.prepare(
        "SELECT t.id, p.key || '-' || t.number, t.title, p.id, p.key, p.name, p.colour, t.assignee_id, u.name,
                t.planned_end, t.deadline, t.completed_at, t.status, p.statuses
           FROM task t JOIN project p ON p.id = t.project_id LEFT JOIN user u ON u.id = t.assignee_id
          WHERE t.deleted_at IS NULL AND p.deleted_at IS NULL
            AND substr(t.completed_at, 1, 10) BETWEEN ?1 AND ?2
          ORDER BY t.completed_at, p.key, t.number",
    )?;
    let mut tasks = Vec::new();
    let mut rows = stmt.query([f.format("%Y-%m-%d").to_string(), t.format("%Y-%m-%d").to_string()])?;
    while let Some(r) = rows.next()? {
        let status: String = r.get(12)?;
        let statuses: String = r.get(13)?;
        if status_info(&statuses, &status).1 != "done" {
            continue;
        }
        let planned_end: Option<String> = r.get(9)?;
        let deadline: Option<String> = r.get(10)?;
        let completed_at: String = r.get(11)?;
        let fin = util::date(&completed_at);
        let (against, target) =
            match (planned_end.as_deref().and_then(util::date), deadline.as_deref().and_then(util::date)) {
                (Some(pe), _) => (Some("planned_end"), Some(pe)),
                (None, Some(dl)) => (Some("deadline"), Some(dl)),
                _ => (None, None),
            };
        tasks.push(DoneRow {
            task_id: r.get(0)?,
            key: r.get(1)?,
            title: r.get(2)?,
            project_id: r.get(3)?,
            project_key: r.get(4)?,
            project_name: r.get(5)?,
            project_colour: r.get(6)?,
            assignee_id: r.get(7)?,
            assignee_name: r.get(8)?,
            planned_end,
            deadline,
            completed_at: completed_at.chars().take(10).collect(),
            against,
            days_late: match (fin, target) {
                (Some(a), Some(b)) => Some(days(a, b)),
                _ => None,
            },
        });
    }
    let mut totals = Totals::default();
    let mut projects: BTreeMap<(String, String), Group> = BTreeMap::new();
    let mut people: BTreeMap<(u8, String, String), Group> = BTreeMap::new();
    for r in &tasks {
        totals.add(r);
        let g = projects.entry((r.project_key.clone(), r.project_id.clone())).or_insert_with(|| Group {
            id: Some(r.project_id.clone()),
            name: format!("{} {}", r.project_key, r.project_name),
            colour: Some(r.project_colour.clone()),
            totals: Totals::default(),
            tasks: Vec::new(),
        });
        g.totals.add(r);
        g.tasks.push(r.clone());
        let (rank, name) = match &r.assignee_name {
            Some(n) => (0, n.clone()),
            None => (1, "Nobody assigned".to_string()),
        };
        let g = people.entry((rank, name.clone(), r.assignee_id.clone().unwrap_or_default())).or_insert_with(|| {
            Group { id: r.assignee_id.clone(), name, colour: None, totals: Totals::default(), tasks: Vec::new() }
        });
        g.totals.add(r);
        g.tasks.push(r.clone());
    }
    let (overdue, due_soon) = open_work(c, today)?;
    Ok(DoneReport {
        from: f.format("%Y-%m-%d").to_string(),
        to: t.format("%Y-%m-%d").to_string(),
        today: today.format("%Y-%m-%d").to_string(),
        totals,
        by_project: projects.into_values().collect(),
        by_person: people.into_values().collect(),
        tasks,
        overdue,
        due_soon,
        soon_days: SOON_DAYS,
        workspace: crate::service::query::workspace(c)?.map(|w| w.name).unwrap_or_default(),
    })
}

/// Open tasks past their planned end or deadline, and those due within
/// `SOON_DAYS`.
pub fn open_work(c: &Connection, today: NaiveDate) -> Result<(Vec<OpenRow>, Vec<OpenRow>)> {
    let mut stmt = c.prepare(
        "SELECT t.id, p.key || '-' || t.number, t.title, p.key, p.name, u.name, t.status, p.statuses,
                t.planned_end, t.deadline
           FROM task t JOIN project p ON p.id = t.project_id LEFT JOIN user u ON u.id = t.assignee_id
          WHERE t.deleted_at IS NULL AND p.deleted_at IS NULL AND p.status <> 'archived'
            AND (t.planned_end IS NOT NULL OR t.deadline IS NOT NULL)",
    )?;
    let mut overdue = Vec::new();
    let mut soon = Vec::new();
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let status: String = r.get(6)?;
        let statuses: String = r.get(7)?;
        let (status_name, cat) = status_info(&statuses, &status);
        if cat == "done" {
            continue;
        }
        let planned_end: Option<String> = r.get(8)?;
        let deadline: Option<String> = r.get(9)?;
        let due = [planned_end.as_deref(), deadline.as_deref()].into_iter().flatten().filter_map(util::date).min();
        let Some(due) = due else { continue };
        let over = days(today, due);
        let row = OpenRow {
            task_id: r.get(0)?,
            key: r.get(1)?,
            title: r.get(2)?,
            project_key: r.get(3)?,
            project_name: r.get(4)?,
            assignee_name: r.get(5)?,
            status_name,
            planned_end,
            deadline,
            due: due.format("%Y-%m-%d").to_string(),
            days_over: over,
        };
        if over > 0 {
            overdue.push(row);
        } else if -over <= SOON_DAYS {
            soon.push(row);
        }
    }
    overdue.sort_by(|a, b| b.days_over.cmp(&a.days_over).then_with(|| a.key.cmp(&b.key)));
    soon.sort_by(|a, b| a.due.cmp(&b.due).then_with(|| a.key.cmp(&b.key)));
    Ok((overdue, soon))
}

/// "On time", "3 days late", "2 days early", or "No planned date".
pub fn result_text(r: &DoneRow) -> String {
    let plural = |n: i64| if n == 1 { "" } else { "s" };
    match r.days_late {
        Some(0) => "On time".into(),
        Some(d) if d > 0 => format!("{d} day{} late", plural(d)),
        Some(d) => format!("{} day{} early", -d, plural(-d)),
        None => "No planned date".into(),
    }
}

/// The report's finished tasks as CSV, one row each.
pub fn done_csv(r: &DoneReport) -> Result<String> {
    let mut w = csv::Writer::from_writer(Vec::new());
    let io = |e: csv::Error| crate::Error::Refused(e.to_string());
    w.write_record([
        "Project",
        "Key",
        "Title",
        "Assignee",
        "Planned end",
        "Deadline",
        "Finished",
        "Result",
        "Days late",
    ])
    .map_err(io)?;
    for t in &r.tasks {
        w.write_record([
            util::safe_cell(&format!("{} {}", t.project_key, t.project_name)),
            util::safe_cell(&t.key),
            util::safe_cell(&t.title),
            util::safe_cell(t.assignee_name.as_deref().unwrap_or("")),
            t.planned_end.clone().unwrap_or_default(),
            t.deadline.clone().unwrap_or_default(),
            t.completed_at.clone(),
            result_text(t),
            t.days_late.map(|d| d.max(0).to_string()).unwrap_or_default(),
        ])
        .map_err(io)?;
    }
    let bytes = w.into_inner().map_err(|e| crate::Error::Refused(e.to_string()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
