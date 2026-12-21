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
pub use crate::features::server::roles::Reach;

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
    /// A milestone task.
    pub milestone: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Totals {
    pub done: usize,
    pub on_time: usize,
    pub late: usize,
    pub no_date: usize,
    /// on_time / (on_time + late); null when nothing had a date.
    pub on_time_rate: Option<f64>,
    /// Days late, summed over the late tasks.
    pub late_days: i64,
    /// late_days / late; null when nothing was late.
    pub avg_days_late: Option<f64>,
}

impl Totals {
    pub(crate) fn add(&mut self, r: &DoneRow) {
        self.done += 1;
        match r.days_late {
            Some(d) if d > 0 => {
                self.late += 1;
                self.late_days += d;
            }
            Some(_) => self.on_time += 1,
            None => self.no_date += 1,
        }
        let dated = self.on_time + self.late;
        self.on_time_rate = (dated > 0).then(|| self.on_time as f64 / dated as f64);
        self.avg_days_late = (self.late > 0).then(|| self.late_days as f64 / self.late as f64);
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
    /// For narrowing to what the reader may see; not sent.
    #[serde(skip)]
    pub project_id: String,
    #[serde(skip)]
    pub assignee_id: Option<String>,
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
    done_report_in(c, from, to, today, &Reach::All)
}

/// [`done_report`] counting only the tasks `reach` lets its reader see
/// (features/server/roles.rs, [`Reach`]): every total and group is made
/// from the rows kept, so a project or person out of reach leaves no trace.
pub fn done_report_in(c: &Connection, from: &str, to: &str, today: NaiveDate, reach: &Reach) -> Result<DoneReport> {
    let f = util::date(from).ok_or_else(|| invalid("from must be a date, YYYY-MM-DD"))?;
    let t = util::date(to).ok_or_else(|| invalid("to must be a date, YYYY-MM-DD"))?;
    if t < f {
        return Err(invalid("The period ends before it starts"));
    }
    if days(t, f) > 366 * 5 {
        return Err(invalid("Choose a period of at most five years"));
    }
    let tasks: Vec<DoneRow> =
        finished(c, f, t)?.into_iter().filter(|r| reach.sees(&r.project_id, r.assignee_id.as_deref())).collect();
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
    let (mut overdue, mut due_soon) = open_work(c, today)?;
    overdue.retain(|o| reach.sees(&o.project_id, o.assignee_id.as_deref()));
    due_soon.retain(|o| reach.sees(&o.project_id, o.assignee_id.as_deref()));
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

/// Every task finished (in a done status) from `f` to `t`, both included,
/// in finish order.
pub(crate) fn finished(c: &Connection, f: NaiveDate, t: NaiveDate) -> Result<Vec<DoneRow>> {
    let mut stmt = c.prepare(
        "SELECT t.id, p.key || '-' || t.number, t.title, p.id, p.key, p.name, p.colour, t.assignee_id, u.name,
                t.planned_end, t.deadline, t.completed_at, t.status, p.statuses, t.milestone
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
            milestone: r.get::<_, i64>(14)? != 0,
        });
    }
    Ok(tasks)
}

/// Open tasks past their planned end or deadline, and those due within
/// `SOON_DAYS`.
pub fn open_work(c: &Connection, today: NaiveDate) -> Result<(Vec<OpenRow>, Vec<OpenRow>)> {
    let mut stmt = c.prepare(
        "SELECT t.id, p.key || '-' || t.number, t.title, p.key, p.name, u.name, t.status, p.statuses,
                t.planned_end, t.deadline, p.id, t.assignee_id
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
            project_id: r.get(10)?,
            assignee_id: r.get(11)?,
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

/// Escapes text for HTML: every task, project and person string goes
/// through this.
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// The report as one self-contained HTML page that prints well (saved to
/// Google Drive): no scripts, no outside files, every value escaped.
pub fn done_html(r: &DoneReport) -> String {
    let e = html_escape;
    let pct = r.totals.on_time_rate.map(|x| format!("{:.0}%", x * 100.0)).unwrap_or_else(|| "n/a".into());
    let mut h = String::new();
    h.push_str("<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\n");
    h.push_str(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\n",
    );
    h.push_str(&format!("<title>Done report, {} to {}: {}</title>\n", e(&r.from), e(&r.to), e(&r.workspace)));
    h.push_str(
        "<style>\n\
         body{font:14px/1.45 system-ui,-apple-system,'Segoe UI',sans-serif;color:#1c1b19;background:#fff;max-width:960px;margin:32px auto;padding:0 24px}\n\
         h1{font-size:22px;margin:0 0 4px}h2{font-size:16px;margin:28px 0 8px}p.meta{color:#4a463f;margin:0 0 16px}\n\
         .totals{display:flex;flex-wrap:wrap;gap:6px 22px;margin:12px 0 4px;color:#4a463f}.totals strong{color:#1c1b19;font-size:18px;margin-right:4px}\n\
         table{border-collapse:collapse;width:100%;font-size:13px}th,td{text-align:left;padding:5px 8px;border-bottom:1px solid #e2ddd3;vertical-align:top}\n\
         th{font-weight:600;color:#4a463f;border-bottom-color:#c9c3b8}td.num{text-align:right;white-space:nowrap}.late{color:#8a2a12}.ok{color:#1f5233}\n\
         @media print{body{margin:0;max-width:none;font-size:11px}h2{break-after:avoid}tr{break-inside:avoid}}\n\
         </style></head><body>\n",
    );
    h.push_str(&format!("<h1>Done report: {}</h1>\n", e(&r.workspace)));
    h.push_str(&format!(
        "<p class=\"meta\">Finished from {} to {}. Made by Teambrew on {}.</p>\n",
        e(&r.from),
        e(&r.to),
        e(&r.today)
    ));
    h.push_str(&format!(
        "<div class=\"totals\"><span><strong>{}</strong>done</span><span><strong>{}</strong>on time</span><span><strong>{}</strong>late</span><span><strong>{}</strong>no planned date</span><span><strong>{}</strong>on-time rate</span></div>\n",
        r.totals.done, r.totals.on_time, r.totals.late, r.totals.no_date, e(&pct)
    ));
    let group_table = |title: &str, groups: &[Group]| {
        let mut s = format!(
            "<h2>{}</h2>\n<table><thead><tr><th>Name</th><th>Done</th><th>On time</th><th>Late</th><th>No date</th></tr></thead><tbody>\n",
            e(title)
        );
        for g in groups {
            s.push_str(&format!(
                "<tr><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>\n",
                e(&g.name),
                g.totals.done,
                g.totals.on_time,
                g.totals.late,
                g.totals.no_date
            ));
        }
        s.push_str("</tbody></table>\n");
        s
    };
    h.push_str(&group_table("By project", &r.by_project));
    h.push_str(&group_table("By person", &r.by_person));
    h.push_str("<h2>Finished tasks</h2>\n");
    if r.tasks.is_empty() {
        h.push_str("<p>Nothing was finished in this period.</p>\n");
    } else {
        h.push_str("<table><thead><tr><th>Key</th><th>Title</th><th>Project</th><th>Assignee</th><th>Planned end</th><th>Deadline</th><th>Finished</th><th>Result</th></tr></thead><tbody>\n");
        for t in &r.tasks {
            let class = match t.days_late {
                Some(d) if d > 0 => "late",
                Some(_) => "ok",
                None => "",
            };
            h.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{} {}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"{class}\">{}</td></tr>\n",
                e(&t.key),
                e(&t.title),
                e(&t.project_key),
                e(&t.project_name),
                e(t.assignee_name.as_deref().unwrap_or("")),
                e(t.planned_end.as_deref().unwrap_or("")),
                e(t.deadline.as_deref().unwrap_or("")),
                e(&t.completed_at),
                e(&result_text(t))
            ));
        }
        h.push_str("</tbody></table>\n");
    }
    let open_table = |title: &str, rows: &[OpenRow]| {
        let mut s = format!("<h2>{}</h2>\n", e(title));
        if rows.is_empty() {
            s.push_str("<p>None.</p>\n");
            return s;
        }
        s.push_str("<table><thead><tr><th>Key</th><th>Title</th><th>Assignee</th><th>Status</th><th>Due</th></tr></thead><tbody>\n");
        for o in rows {
            s.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
                e(&o.key),
                e(&o.title),
                e(o.assignee_name.as_deref().unwrap_or("")),
                e(&o.status_name),
                e(&o.due)
            ));
        }
        s.push_str("</tbody></table>\n");
        s
    };
    h.push_str(&open_table("Overdue", &r.overdue));
    h.push_str(&open_table(&format!("Due in the next {} days", r.soon_days), &r.due_soon));
    h.push_str("</body></html>\n");
    h
}
