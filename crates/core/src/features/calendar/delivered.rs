//! "What we delivered": the charts on Reports and the year-end (or any
//! period) report. One read gathers what finished in the period, filtered
//! by project and person, with throughput per week or month, the on-time
//! rate and average days late, milestones, the biggest slips, burn-up per
//! project against its latest baseline, slippage per project and the
//! planned load for the coming weeks. The screen, the CSV and the HTML page
//! saved to Google Drive all come from this one answer.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{Datelike, Duration, NaiveDate};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::events::status_info;
use super::report::{self, DoneRow, Group, Reach, Totals, html_escape};
use super::{svg, util};
use crate::error::{Result, invalid};
use crate::features::schedule::query as schedule;
use crate::features::server::roles;

/// The most projects drawn as burn-up charts, and as slippage rows.
pub const MAX_BURN: usize = 6;
pub const MAX_SLIP: usize = 12;
/// The biggest slips listed.
pub const MAX_SLIPS: usize = 10;
/// Weeks of planned load shown.
pub const LOAD_WEEKS: i64 = 8;

/// What the report is asked for. Everything but the period is optional.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Filter {
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub today: Option<String>,
    /// A project id or key.
    #[serde(default)]
    pub project: Option<String>,
    /// A person's id, or "none" for tasks nobody is assigned to.
    #[serde(default)]
    pub person: Option<String>,
    /// A team, as People names it: tasks of the people in it.
    #[serde(default)]
    pub team: Option<String>,
    /// A person's id: tasks of the people who report to them.
    #[serde(default)]
    pub manager: Option<String>,
    /// "week", "month", or empty for weeks up to about a quarter and
    /// months past that.
    #[serde(default)]
    pub bucket: Option<String>,
}

impl Filter {
    fn some(v: &Option<String>) -> Option<&str> {
        v.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }

    /// The period, `today`, and the bucket. With no period: this year.
    pub fn resolve(&self) -> Result<(NaiveDate, NaiveDate, NaiveDate, &'static str)> {
        let today = Self::some(&self.today).and_then(util::date).unwrap_or_else(util::today);
        let from = match Self::some(&self.from) {
            Some(s) => util::date(s).ok_or_else(|| invalid("from must be a date, YYYY-MM-DD"))?,
            None => NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today),
        };
        let to = match Self::some(&self.to) {
            Some(s) => util::date(s).ok_or_else(|| invalid("to must be a date, YYYY-MM-DD"))?,
            None => NaiveDate::from_ymd_opt(today.year(), 12, 31).unwrap_or(today),
        };
        if to < from {
            return Err(invalid("The period ends before it starts"));
        }
        if (to - from).num_days() > 366 * 5 {
            return Err(invalid("Choose a period of at most five years"));
        }
        let bucket = match Self::some(&self.bucket) {
            Some("week") => "week",
            Some("month") => "month",
            Some(_) => return Err(invalid("bucket is week or month")),
            None if (to - from).num_days() <= 100 => "week",
            None => "month",
        };
        Ok((from, to, today, bucket))
    }
}

/// One bar of throughput: what finished in a week or month.
#[derive(Debug, Clone, Serialize)]
pub struct Bucket {
    pub start: String,
    pub end: String,
    /// "Dec 7" for a week (its Monday), "Dec 2026" for a month.
    pub label: String,
    pub done: usize,
    pub on_time: usize,
    pub late: usize,
    pub no_date: usize,
}

/// One point of a burn-up: at the end of a bucket, how much there was to do
/// and how much was done (null after today), and what the baseline planned
/// to be done by then.
#[derive(Debug, Clone, Serialize)]
pub struct BurnPoint {
    pub date: String,
    pub label: String,
    pub scope: Option<i64>,
    pub done: Option<i64>,
    pub baseline: Option<i64>,
    pub scope_hours: Option<f64>,
    pub done_hours: Option<f64>,
    pub baseline_hours: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Burn {
    pub project_id: String,
    pub key: String,
    pub name: String,
    pub colour: String,
    pub baseline_name: Option<String>,
    pub points: Vec<BurnPoint>,
}

/// A project's finish: as its baseline had it, as planned now, and as it
/// actually finished (when every task is done).
#[derive(Debug, Clone, Serialize)]
pub struct SlipBar {
    pub project_id: String,
    pub key: String,
    pub name: String,
    pub colour: String,
    pub baseline_name: Option<String>,
    pub baseline_end: Option<String>,
    pub planned_end: Option<String>,
    pub actual_end: Option<String>,
    pub open: i64,
    /// Planned end minus baseline end, in calendar days.
    pub drift_days: Option<i64>,
}

/// A late finish, with the task's latest comment as the likely reason.
#[derive(Debug, Clone, Serialize)]
pub struct Slip {
    #[serde(flatten)]
    pub task: DoneRow,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Milestones {
    /// Milestones whose planned end or deadline falls in the period.
    pub planned: usize,
    /// Of those, the ones finished by that date.
    pub hit: usize,
    /// Milestones finished in the period.
    pub finished: Vec<DoneRow>,
}

#[derive(Debug, Serialize)]
pub struct Delivered {
    pub from: String,
    pub to: String,
    pub today: String,
    pub bucket: &'static str,
    pub workspace: String,
    /// The filters, as names for headings ("WEB Website", "Asha Rao").
    pub project: Option<String>,
    pub person: Option<String>,
    pub team: Option<String>,
    /// "Reports to Asha Rao".
    pub manager: Option<String>,
    /// False when the reader sees only some of the workspace (the projects
    /// they lead, the people who report to them, their own tasks).
    pub everyone: bool,
    pub totals: Totals,
    pub throughput: Vec<Bucket>,
    pub by_project: Vec<Group>,
    pub by_person: Vec<Group>,
    pub milestones: Milestones,
    pub slips: Vec<Slip>,
    pub burn: Vec<Burn>,
    pub slippage: Vec<SlipBar>,
    pub workload: schedule::Workload,
    pub tasks: Vec<DoneRow>,
}

fn iso(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

pub fn monday(d: NaiveDate) -> NaiveDate {
    d - Duration::days(d.weekday().num_days_from_monday() as i64)
}

fn month_end(d: NaiveDate) -> NaiveDate {
    let (y, m) = if d.month() == 12 { (d.year() + 1, 1) } else { (d.year(), d.month() + 1) };
    NaiveDate::from_ymd_opt(y, m, 1).map(|x| x - Duration::days(1)).unwrap_or(d)
}

/// The buckets covering `from` to `to`: Monday weeks or calendar months,
/// each clipped to the period.
pub fn buckets(from: NaiveDate, to: NaiveDate, kind: &str) -> Vec<(NaiveDate, NaiveDate, String)> {
    let mut out = Vec::new();
    let mut start = from;
    while start <= to {
        let end = if kind == "week" { monday(start) + Duration::days(6) } else { month_end(start) }.min(to);
        let label =
            if kind == "week" { monday(start).format("%b %-d").to_string() } else { start.format("%b %Y").to_string() };
        out.push((start, end, label));
        start = end + Duration::days(1);
    }
    out
}

fn resolve_project(c: &Connection, p: Option<&str>) -> Result<Option<(String, String)>> {
    let Some(p) = p else { return Ok(None) };
    let pr = crate::service::query::project(c, p)?;
    Ok(Some((pr.id, format!("{} {}", pr.key, pr.name))))
}

fn person_name(c: &Connection, p: Option<&str>) -> Result<Option<String>> {
    match p {
        None => Ok(None),
        Some("none") => Ok(Some("Nobody assigned".into())),
        Some(id) => {
            let n: Option<String> =
                c.query_row("SELECT name FROM user WHERE id = ?1", [id], |r| r.get(0)).optional()?;
            n.map(Some).ok_or_else(|| invalid("No such person"))
        }
    }
}

fn person_matches(person: Option<&str>, assignee: Option<&str>) -> bool {
    match person {
        None => true,
        Some("none") => assignee.is_none(),
        Some(p) => assignee == Some(p),
    }
}

/// Which tasks the report counts: the person, team and manager filters
/// together, within what the reader may see.
struct Who<'a> {
    person: Option<&'a str>,
    /// The team's or the manager's people; None when neither is chosen.
    people: Option<HashSet<String>>,
    reach: &'a Reach,
}

impl Who<'_> {
    fn keeps(&self, project_id: &str, assignee: Option<&str>) -> bool {
        self.reach.sees(project_id, assignee) && self.person_ok(assignee)
    }

    /// The filters alone, for a person's own figures.
    fn person_ok(&self, assignee: Option<&str>) -> bool {
        person_matches(self.person, assignee)
            && self.people.as_ref().is_none_or(|s| assignee.is_some_and(|a| s.contains(a)))
    }
}

fn team_people(c: &Connection, team: Option<&str>, manager: Option<&str>) -> Result<Option<HashSet<String>>> {
    let mut out: Option<HashSet<String>> = None;
    if let Some(t) = team {
        let mut stmt =
            c.prepare("SELECT id FROM user WHERE deleted_at IS NULL AND lower(trim(team)) = lower(trim(?1))")?;
        out = Some(stmt.query_map([t], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?);
    }
    if let Some(m) = manager {
        let theirs = roles::reports_of(c, m)?;
        out = Some(match out {
            Some(t) => t.intersection(&theirs).cloned().collect(),
            None => theirs,
        });
    }
    Ok(out)
}

/// Groups rows by project and by person, as the Done report does.
fn groups(rows: &[DoneRow]) -> (Vec<Group>, Vec<Group>) {
    let mut projects: BTreeMap<(String, String), Group> = BTreeMap::new();
    let mut people: BTreeMap<(u8, String, String), Group> = BTreeMap::new();
    for r in rows {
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
    let mut by_person: Vec<Group> = people.into_values().collect();
    // Most finished first, so the contributions chart reads top down.
    by_person.sort_by(|a, b| b.totals.done.cmp(&a.totals.done).then_with(|| a.name.cmp(&b.name)));
    (projects.into_values().collect(), by_person)
}

/// The latest comment on a task, as plain text (mentions as names), cut to
/// about 200 characters.
fn latest_comment(c: &Connection, task_id: &str) -> Result<Option<String>> {
    let body: Option<String> = c
        .query_row(
            "SELECT body FROM comment WHERE task_id = ?1 AND deleted_at IS NULL ORDER BY created_at DESC LIMIT 1",
            [task_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(body) = body else { return Ok(None) };
    let text = crate::features::team::query::with_names(c, &body)?;
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok(Some(if text.chars().count() > 200 {
        format!("{}…", text.chars().take(199).collect::<String>())
    } else {
        text
    }))
}

/// A project as the charts name it: id, key, name and colour.
type ProjectRef = (String, String, String, String);

struct TaskFacts {
    created: Option<NaiveDate>,
    completed: Option<NaiveDate>,
    hours: f64,
    assignee: Option<String>,
}

fn burn_for(
    c: &Connection,
    project: &ProjectRef,
    who: &Who<'_>,
    marks: &[(NaiveDate, NaiveDate, String)],
    today: NaiveDate,
) -> Result<Burn> {
    let (pid, key, name, colour) = project;
    let mut stmt = c.prepare(
        "SELECT t.id, t.created_at, t.completed_at, t.status, p.statuses, t.estimate_hours, t.assignee_id
           FROM task t JOIN project p ON p.id = t.project_id
          WHERE t.project_id = ?1 AND t.deleted_at IS NULL",
    )?;
    let mut facts: HashMap<String, TaskFacts> = HashMap::new();
    let mut rows = stmt.query([pid])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        let created: String = r.get(1)?;
        let completed: Option<String> = r.get(2)?;
        let status: String = r.get(3)?;
        let statuses: String = r.get(4)?;
        let done = status_info(&statuses, &status).1 == "done";
        let completed = if done { completed.as_deref().and_then(util::date) } else { None };
        // A task finished on a date existed by then, even when it was
        // entered (or imported) later.
        let created = match (util::date(&created), completed) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        facts.insert(
            id,
            TaskFacts { created, completed, hours: r.get::<_, Option<f64>>(5)?.unwrap_or(0.0), assignee: r.get(6)? },
        );
    }
    let mine = |f: &TaskFacts| who.keeps(pid, f.assignee.as_deref());
    // The latest baseline: each task's planned end (or start) in it.
    let base = schedule::baselines(c, pid)?.into_iter().next();
    let base_tasks: Vec<(NaiveDate, f64)> = base
        .as_ref()
        .and_then(|b| b.tasks.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|x| {
            let id = x["task_id"].as_str()?;
            let f = facts.get(id)?;
            if !mine(f) {
                return None;
            }
            let end = x["planned_end"].as_str().or(x["planned_start"].as_str()).and_then(util::date)?;
            Some((end, f.hours))
        })
        .collect();
    let points = marks
        .iter()
        .map(|(start, end, label)| {
            // The bucket under way ends today, so the latest point is now.
            let d = if *start <= today && today < *end { today } else { *end };
            let past = *start <= today;
            let mut scope = 0;
            let mut done = 0;
            let mut scope_h = 0.0;
            let mut done_h = 0.0;
            for f in facts.values().filter(|f| mine(f)) {
                if f.created.is_some_and(|x| x <= d) {
                    scope += 1;
                    scope_h += f.hours;
                }
                if f.completed.is_some_and(|x| x <= d) {
                    done += 1;
                    done_h += f.hours;
                }
            }
            let (b, bh) = if base.is_some() {
                let due: Vec<_> = base_tasks.iter().filter(|(e, _)| *e <= d).collect();
                (Some(due.len() as i64), Some(due.iter().map(|(_, h)| h).sum::<f64>()))
            } else {
                (None, None)
            };
            BurnPoint {
                date: iso(d),
                label: label.clone(),
                scope: past.then_some(scope),
                done: past.then_some(done),
                baseline: b,
                scope_hours: past.then_some(scope_h),
                done_hours: past.then_some(done_h),
                baseline_hours: bh,
            }
        })
        .collect();
    Ok(Burn {
        project_id: pid.clone(),
        key: key.clone(),
        name: name.clone(),
        colour: colour.clone(),
        baseline_name: base.map(|b| b.name),
        points,
    })
}

fn slip_bar(c: &Connection, project: &(String, String, String, String)) -> Result<Option<SlipBar>> {
    let (pid, key, name, colour) = project;
    let s = schedule::slippage(c, pid, None)?;
    let max = |it: &mut dyn Iterator<Item = Option<String>>| it.flatten().filter_map(|x| util::date(&x)).max();
    let baseline_end = max(&mut s.rows.iter().filter(|r| r.in_baseline).map(|r| r.baseline_end.clone()));
    let planned_end = max(&mut s.rows.iter().map(|r| r.planned_end.clone().or(r.planned_start.clone())));
    let open = s.rows.iter().filter(|r| r.completed_at.is_none()).count() as i64;
    let actual_end =
        if open == 0 && !s.rows.is_empty() { max(&mut s.rows.iter().map(|r| r.completed_at.clone())) } else { None };
    if baseline_end.is_none() && planned_end.is_none() && actual_end.is_none() {
        return Ok(None);
    }
    Ok(Some(SlipBar {
        project_id: pid.clone(),
        key: key.clone(),
        name: name.clone(),
        colour: colour.clone(),
        baseline_name: s.baseline.map(|b| b.name),
        baseline_end: baseline_end.map(iso),
        planned_end: planned_end.map(iso),
        actual_end: actual_end.map(iso),
        open,
        drift_days: match (baseline_end, planned_end) {
            (Some(b), Some(p)) => Some((p - b).num_days()),
            _ => None,
        },
    }))
}

/// The whole report for `f`, for a reader who sees everything.
pub fn delivered(c: &Connection, f: &Filter) -> Result<Delivered> {
    delivered_in(c, f, &Reach::All)
}

/// The report for `f`, counting only what `reach` lets its reader see
/// (features/server/roles.rs): every total, chart and list is made from
/// the tasks kept.
pub fn delivered_in(c: &Connection, f: &Filter, reach: &Reach) -> Result<Delivered> {
    let (from, to, today, bucket) = f.resolve()?;
    let project = resolve_project(c, Filter::some(&f.project))?;
    let person = Filter::some(&f.person);
    let person_label = person_name(c, person)?;
    let team = Filter::some(&f.team).map(str::to_string);
    let manager = Filter::some(&f.manager);
    let manager_label = match manager {
        Some(m) => Some(format!("Reports to {}", person_name(c, Some(m))?.ok_or_else(|| invalid("No such person"))?)),
        None => None,
    };
    if manager == Some("none") {
        return Err(invalid("manager is a person's id"));
    }
    let who = Who { person, people: team_people(c, team.as_deref(), manager)?, reach };
    let rows: Vec<DoneRow> = report::finished(c, from, to)?
        .into_iter()
        .filter(|r| project.as_ref().is_none_or(|(id, _)| &r.project_id == id))
        .filter(|r| who.keeps(&r.project_id, r.assignee_id.as_deref()))
        .collect();
    let mut totals = Totals::default();
    rows.iter().for_each(|r| totals.add(r));
    let marks = buckets(from, to, bucket);
    let throughput = marks
        .iter()
        .map(|(s, e, label)| {
            let mut b =
                Bucket { start: iso(*s), end: iso(*e), label: label.clone(), done: 0, on_time: 0, late: 0, no_date: 0 };
            for r in rows.iter().filter(|r| util::date(&r.completed_at).is_some_and(|d| d >= *s && d <= *e)) {
                b.done += 1;
                match r.days_late {
                    Some(d) if d > 0 => b.late += 1,
                    Some(_) => b.on_time += 1,
                    None => b.no_date += 1,
                }
            }
            b
        })
        .collect();
    let (by_project, by_person) = groups(&rows);

    // Milestones: planned in the period (by planned end, or deadline), and
    // whether they were finished by then.
    let mut milestones =
        Milestones { finished: rows.iter().filter(|r| r.milestone).cloned().collect(), ..Default::default() };
    {
        let mut stmt = c.prepare(
            "SELECT t.project_id, t.assignee_id, coalesce(t.planned_end, t.deadline), t.completed_at, t.status, p.statuses
               FROM task t JOIN project p ON p.id = t.project_id
              WHERE t.deleted_at IS NULL AND p.deleted_at IS NULL AND t.milestone <> 0
                AND substr(coalesce(t.planned_end, t.deadline), 1, 10) BETWEEN ?1 AND ?2",
        )?;
        let mut q = stmt.query([iso(from), iso(to)])?;
        while let Some(r) = q.next()? {
            let pid: String = r.get(0)?;
            let assignee: Option<String> = r.get(1)?;
            if project.as_ref().is_some_and(|(id, _)| id != &pid) || !who.keeps(&pid, assignee.as_deref()) {
                continue;
            }
            milestones.planned += 1;
            let due = r.get::<_, String>(2)?;
            let fin: Option<String> = r.get(3)?;
            let done = status_info(&r.get::<_, String>(5)?, &r.get::<_, String>(4)?).1 == "done";
            if done && fin.as_deref().and_then(util::date).zip(util::date(&due)).is_some_and(|(a, b)| a <= b) {
                milestones.hit += 1;
            }
        }
    }

    // The biggest slips.
    let mut late: Vec<&DoneRow> = rows.iter().filter(|r| r.days_late.is_some_and(|d| d > 0)).collect();
    late.sort_by(|a, b| b.days_late.cmp(&a.days_late).then_with(|| a.key.cmp(&b.key)));
    let slips = late
        .into_iter()
        .take(MAX_SLIPS)
        .map(|r| Ok(Slip { task: r.clone(), note: latest_comment(c, &r.task_id)? }))
        .collect::<Result<Vec<_>>>()?;

    // Projects for burn-up and slippage: the chosen one, or those with work
    // finished in the period (most first), then the other live projects.
    let all: Vec<(String, String, String, String, String)> = {
        let mut stmt =
            c.prepare("SELECT id, key, name, colour, status FROM project WHERE deleted_at IS NULL ORDER BY key")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    let mut ranked: Vec<(usize, ProjectRef, bool)> = all
        .into_iter()
        .filter(|p| project.as_ref().is_none_or(|(id, _)| id == &p.0))
        // A reader who sees only part of the workspace gets burn-ups of the
        // projects they lead, and of those their people finished work in.
        .filter(|p| reach.sees_project(&p.0) || by_project.iter().any(|g| g.id.as_deref() == Some(p.0.as_str())))
        .map(|(id, key, name, colour, status)| {
            let n =
                by_project.iter().find(|g| g.id.as_deref() == Some(id.as_str())).map(|g| g.totals.done).unwrap_or(0);
            (n, (id, key, name, colour), status != "archived")
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.1.cmp(&b.1.1)));
    let burn = ranked
        .iter()
        .filter(|(n, _, live)| *n > 0 || (*live && project.is_some()))
        .take(MAX_BURN)
        .map(|(_, p, _)| burn_for(c, p, &who, &marks, today))
        .collect::<Result<Vec<_>>>()?;
    let mut slippage = Vec::new();
    for (n, p, live) in &ranked {
        if slippage.len() >= MAX_SLIP {
            break;
        }
        if (*n == 0 && !*live) || !reach.sees_project(&p.0) {
            continue;
        }
        if let Some(s) = slip_bar(c, p)? {
            slippage.push(s);
        }
    }

    let mut workload = schedule::workload(c, monday(today), LOAD_WEEKS)?;
    schedule::narrow_workload(c, &mut workload, reach)?;
    workload.people.retain(|x| who.person_ok(x.id.as_deref()));

    Ok(Delivered {
        from: iso(from),
        to: iso(to),
        today: iso(today),
        bucket,
        workspace: crate::service::query::workspace(c)?.map(|w| w.name).unwrap_or_default(),
        project: project.map(|p| p.1),
        person: person_label,
        team,
        manager: manager_label,
        everyone: *reach == Reach::All,
        totals,
        throughput,
        by_project,
        by_person,
        milestones,
        slips,
        burn,
        slippage,
        workload,
        tasks: rows,
    })
}

/// The report's finished tasks as CSV, one row each.
pub fn delivered_csv(r: &Delivered) -> Result<String> {
    let mut w = csv::Writer::from_writer(Vec::new());
    let io = |e: csv::Error| crate::Error::Refused(e.to_string());
    w.write_record([
        "Project",
        "Key",
        "Title",
        "Assignee",
        "Milestone",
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
            if t.milestone { "Yes".into() } else { String::new() },
            t.planned_end.clone().unwrap_or_default(),
            t.deadline.clone().unwrap_or_default(),
            t.completed_at.clone(),
            report::result_text(t),
            t.days_late.map(|d| d.max(0).to_string()).unwrap_or_default(),
        ])
        .map_err(io)?;
    }
    let bytes = w.into_inner().map_err(|e| crate::Error::Refused(e.to_string()))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn pct(x: Option<f64>) -> String {
    x.map(|x| format!("{:.0}%", x * 100.0)).unwrap_or_else(|| "n/a".into())
}

/// The report as one self-contained HTML page with its charts as inline
/// SVG (saved to Google Drive, or printed): no scripts, no outside files,
/// every value escaped.
pub fn delivered_html(r: &Delivered) -> String {
    let e = html_escape;
    let mut h = String::new();
    let team = r.team.as_ref().map(|t| format!("Team {t}"));
    let scope = [r.project.as_deref(), r.person.as_deref(), team.as_deref(), r.manager.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
    h.push_str("<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\n");
    h.push_str(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\n",
    );
    h.push_str(&format!("<title>What we delivered, {} to {}: {}</title>\n", e(&r.from), e(&r.to), e(&r.workspace)));
    h.push_str(
        "<style>\n\
         body{font:14px/1.45 system-ui,-apple-system,'Segoe UI',sans-serif;color:#1c1b19;background:#fff;max-width:960px;margin:32px auto;padding:0 24px}\n\
         h1{font-size:24px;margin:0 0 4px}h2{font-size:17px;margin:32px 0 8px}p.meta{color:#4a463f;margin:0 0 16px}\n\
         .totals{display:flex;flex-wrap:wrap;gap:6px 24px;margin:12px 0 4px;color:#4a463f}.totals strong{color:#1c1b19;font-size:20px;margin-right:4px}\n\
         table{border-collapse:collapse;width:100%;font-size:13px}th,td{text-align:left;padding:5px 8px;border-bottom:1px solid #e2ddd3;vertical-align:top}\n\
         th{font-weight:600;color:#4a463f;border-bottom-color:#c9c3b8}td.num{text-align:right;white-space:nowrap}.late{color:#8a2a12}.ok{color:#1f5233}\n\
         figure{margin:12px 0 20px}figcaption{color:#4a463f;font-size:12px;margin-top:4px}svg{max-width:100%;height:auto}\n\
         .grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(420px,1fr));gap:12px 24px}table.nums th:not(:first-child){text-align:right}\n\
         @media print{body{margin:0;max-width:none;font-size:11px}h2{break-after:avoid}tr,figure{break-inside:avoid}}\n\
         </style></head><body>\n",
    );
    h.push_str(&format!("<h1>What we delivered: {}</h1>\n", e(&r.workspace)));
    h.push_str(&format!(
        "<p class=\"meta\">Finished from {} to {}{}. Made by Teambrew on {}.</p>\n",
        e(&r.from),
        e(&r.to),
        if scope.is_empty() { String::new() } else { format!(" ({})", e(&scope)) },
        e(&r.today)
    ));
    let t = &r.totals;
    h.push_str(&format!(
        "<div class=\"totals\"><span><strong>{}</strong>finished</span><span><strong>{}</strong>on-time rate</span><span><strong>{}</strong>average days late</span><span><strong>{} of {}</strong>milestones hit</span></div>\n",
        t.done,
        e(&pct(t.on_time_rate)),
        t.avg_days_late.map(|x| format!("{x:.1}")).unwrap_or_else(|| "0".into()),
        r.milestones.hit,
        r.milestones.planned,
    ));

    h.push_str(&format!("<h2>Finished per {}</h2>\n", r.bucket));
    h.push_str(&svg::throughput(&r.throughput));
    h.push_str("<div class=\"grid\">\n");
    h.push_str(&svg::donut(t));
    h.push_str(&svg::contributions(&r.by_person));
    h.push_str("</div>\n");
    if !r.burn.is_empty() {
        h.push_str("<h2>Burn-up by project</h2>\n<div class=\"grid\">\n");
        for b in &r.burn {
            h.push_str(&svg::burn(b));
        }
        h.push_str("</div>\n");
    }
    if !r.slippage.is_empty() {
        h.push_str("<h2>Slippage by project</h2>\n");
        h.push_str(&svg::slippage(&r.slippage));
    }

    let group_table = |title: &str, groups: &[Group]| {
        let mut s = format!(
            "<h2>{}</h2>\n<table class=\"nums\"><thead><tr><th>Name</th><th>Finished</th><th>On time</th><th>Late</th><th>No date</th><th>On-time rate</th></tr></thead><tbody>\n",
            e(title)
        );
        for g in groups {
            s.push_str(&format!(
                "<tr><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>\n",
                e(&g.name),
                g.totals.done,
                g.totals.on_time,
                g.totals.late,
                g.totals.no_date,
                e(&pct(g.totals.on_time_rate))
            ));
        }
        if groups.is_empty() {
            s.push_str("<tr><td colspan=\"6\">Nothing was finished in this period.</td></tr>\n");
        }
        s.push_str("</tbody></table>\n");
        s
    };
    h.push_str(&group_table("By project", &r.by_project));
    h.push_str(&group_table("By person", &r.by_person));

    h.push_str("<h2>Milestones finished</h2>\n");
    if r.milestones.finished.is_empty() {
        h.push_str("<p>No milestones were finished in this period.</p>\n");
    } else {
        h.push_str(
            "<table><thead><tr><th>Key</th><th>Milestone</th><th>Finished</th><th>Result</th></tr></thead><tbody>\n",
        );
        for m in &r.milestones.finished {
            h.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
                e(&m.key),
                e(&m.title),
                e(&m.completed_at),
                e(&report::result_text(m))
            ));
        }
        h.push_str("</tbody></table>\n");
    }

    h.push_str("<h2>Biggest slips</h2>\n");
    if r.slips.is_empty() {
        h.push_str("<p>Nothing finished late in this period.</p>\n");
    } else {
        h.push_str("<table><thead><tr><th>Key</th><th>Title</th><th>Assignee</th><th>Late by</th><th>Latest comment</th></tr></thead><tbody>\n");
        for s in &r.slips {
            h.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td class=\"late\">{}</td><td>{}</td></tr>\n",
                e(&s.task.key),
                e(&s.task.title),
                e(s.task.assignee_name.as_deref().unwrap_or("")),
                e(&report::result_text(&s.task)),
                e(s.note.as_deref().unwrap_or(""))
            ));
        }
        h.push_str("</tbody></table>\n");
    }
    h.push_str("</body></html>\n");
    h
}
