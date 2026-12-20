//! The schedule slice's reads: the planner's view of the workspace, and the
//! data behind the Timeline, Calendar, Portfolio, Workload, slippage report
//! and holidays. Nothing here writes.

use std::collections::{BTreeMap, HashMap};

use chrono::{Duration, NaiveDate};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::engine::{self, Move, PDep, PTask, Plan, WorkCal, parse};
use super::service::{BatchRef, ShiftInput, ShiftOutcome, check_moves, check_shift, only_dates};
use crate::error::{Error, Result, invalid};
use crate::service::query as core;

/// Hours in a working day, for capacity.
pub const HOURS_PER_DAY: f64 = 8.0;

pub fn working_days(c: &Connection) -> Result<String> {
    Ok(c.query_row("SELECT working_days FROM workspace LIMIT 1", [], |r| r.get::<_, String>(0))
        .optional()?
        .unwrap_or_else(|| "1,2,3,4,5".into()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Holiday {
    pub id: String,
    pub date: String,
    pub name: String,
}

pub fn holidays(c: &Connection) -> Result<Vec<Holiday>> {
    let mut stmt = c.prepare("SELECT id, date, name FROM holiday WHERE deleted_at IS NULL ORDER BY date")?;
    let rows = stmt.query_map([], |r| Ok(Holiday { id: r.get(0)?, date: r.get(1)?, name: r.get(2)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn work_cal(c: &Connection) -> Result<WorkCal> {
    let days = working_days(c)?;
    let hs = holidays(c)?;
    Ok(WorkCal::new(&days, hs.iter().filter_map(|h| parse(&h.date))))
}

/// Every dependency not removed (the cycle check counts links to deleted
/// tasks too, since a restore brings them back).
pub fn live_deps(c: &Connection) -> Result<Vec<PDep>> {
    let mut stmt =
        c.prepare("SELECT id, predecessor_id, successor_id, lag_days FROM dependency WHERE deleted_at IS NULL")?;
    let rows = stmt.query_map([], |r| Ok(PDep { id: r.get(0)?, pred: r.get(1)?, succ: r.get(2)?, lag: r.get(3)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The planner's view: the working calendar, every live task's dates and
/// every live dependency between live tasks. Tasks in a trashed project are
/// left out, so nothing pushes them and links to them raise no flag.
pub fn load_plan(c: &Connection) -> Result<(WorkCal, Plan)> {
    let cal = work_cal(c)?;
    let mut stmt = c.prepare(
        "SELECT t.id, t.planned_start, t.planned_end, t.completed_at IS NOT NULL, p.auto_schedule
         FROM task t JOIN project p ON p.id = t.project_id
         WHERE t.deleted_at IS NULL AND p.deleted_at IS NULL",
    )?;
    let tasks = stmt
        .query_map([], |r| {
            let s: Option<String> = r.get(1)?;
            let e: Option<String> = r.get(2)?;
            Ok(PTask {
                id: r.get(0)?,
                start: s.as_deref().and_then(parse),
                end: e.as_deref().and_then(parse),
                done: r.get::<_, i64>(3)? != 0,
                auto: r.get::<_, i64>(4)? != 0,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok((cal, Plan::new(tasks, live_deps(c)?)))
}

/// A dependency, with both tasks named.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DepView {
    pub id: String,
    pub project_id: String,
    pub predecessor_id: String,
    pub successor_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub lag_days: i64,
    pub predecessor_key: String,
    pub predecessor_title: String,
    pub successor_key: String,
    pub successor_title: String,
    /// The successor starts too early (the red flag).
    pub conflict: bool,
    /// The earliest start the successor may have now.
    pub earliest_start: Option<String>,
}

fn dep_views(c: &Connection, filter: &str, arg: &str) -> Result<Vec<DepView>> {
    let (cal, plan) = load_plan(c)?;
    let conflicts = plan.conflicts(&cal);
    let sql = format!(
        "SELECT d.id, d.project_id, d.predecessor_id, d.successor_id, d.type, d.lag_days,
                pa.key || '-' || a.number, a.title, pb.key || '-' || b.number, b.title
         FROM dependency d
         JOIN task a ON a.id = d.predecessor_id JOIN project pa ON pa.id = a.project_id
         JOIN task b ON b.id = d.successor_id JOIN project pb ON pb.id = b.project_id
         WHERE d.deleted_at IS NULL AND a.deleted_at IS NULL AND b.deleted_at IS NULL
           AND pa.deleted_at IS NULL AND pb.deleted_at IS NULL AND ({filter})
         ORDER BY d.created_at"
    );
    let mut stmt = c.prepare(&sql)?;
    let rows = stmt.query_map([arg], |r| {
        Ok(DepView {
            id: r.get(0)?,
            project_id: r.get(1)?,
            predecessor_id: r.get(2)?,
            successor_id: r.get(3)?,
            kind: r.get(4)?,
            lag_days: r.get(5)?,
            predecessor_key: r.get(6)?,
            predecessor_title: r.get(7)?,
            successor_key: r.get(8)?,
            successor_title: r.get(9)?,
            conflict: false,
            earliest_start: None,
        })
    })?;
    let mut out: Vec<DepView> = rows.collect::<rusqlite::Result<_>>()?;
    for d in &mut out {
        d.conflict = conflicts.contains(&d.id);
        let pd =
            PDep { id: d.id.clone(), pred: d.predecessor_id.clone(), succ: d.successor_id.clone(), lag: d.lag_days };
        d.earliest_start = plan.earliest(&cal, &pd).map(engine::fmt);
    }
    Ok(out)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BaselineView {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub taken_at: String,
    /// [{task_id, planned_start, planned_end, deadline}]
    pub tasks: Value,
}

pub fn baselines(c: &Connection, project_id: &str) -> Result<Vec<BaselineView>> {
    let mut stmt = c.prepare(
        "SELECT id, project_id, name, taken_at, tasks FROM baseline
         WHERE project_id = ?1 AND deleted_at IS NULL ORDER BY taken_at DESC",
    )?;
    let rows = stmt.query_map([project_id], |r| {
        let tasks: String = r.get(4)?;
        Ok(BaselineView {
            id: r.get(0)?,
            project_id: r.get(1)?,
            name: r.get(2)?,
            taken_at: r.get(3)?,
            tasks: serde_json::from_str(&tasks).unwrap_or(Value::Array(Vec::new())),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Everything the Timeline draws for one project.
#[derive(Debug, Serialize)]
pub struct Timeline {
    pub project: core::Project,
    pub tasks: Vec<core::Task>,
    /// Links touching this project's tasks (from other projects too).
    pub dependencies: Vec<DepView>,
    pub baselines: Vec<BaselineView>,
    pub holidays: Vec<Holiday>,
    pub working_days: String,
    pub people: Vec<core::Person>,
}

pub fn timeline(c: &Connection, project_id: &str) -> Result<Timeline> {
    let project = core::project(c, project_id)?;
    let tasks = core::tasks(c, &project.id, false)?;
    let dependencies = dep_views(c, "a.project_id = ?1 OR b.project_id = ?1", &project.id)?;
    Ok(Timeline {
        baselines: baselines(c, &project.id)?,
        project,
        tasks,
        dependencies,
        holidays: holidays(c)?,
        working_days: working_days(c)?,
        people: core::people(c)?,
    })
}

/// One task's links, for the task page.
#[derive(Debug, Serialize)]
pub struct TaskLinks {
    /// What this task waits for.
    pub predecessors: Vec<DepView>,
    /// What waits for this task.
    pub successors: Vec<DepView>,
}

pub fn task_links(c: &Connection, task_id: &str) -> Result<TaskLinks> {
    let t = core::task(c, task_id)?;
    let all = dep_views(c, "d.predecessor_id = ?1 OR d.successor_id = ?1", &t.id)?;
    let (predecessors, successors) = all.into_iter().partition(|d| d.successor_id == t.id);
    Ok(TaskLinks { predecessors, successors })
}

/// What new planned dates for one task would do, written nowhere: the live
/// preview while a bar is dragged (plan, section 7.5).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DatesPreview {
    /// Every task whose dates would change, the moved one first, then the
    /// tasks its links push (with auto-schedule on).
    pub moved: Vec<Move>,
    /// The links whose successor would then start too early: the red flags.
    pub conflicts: Vec<String>,
}

/// The planner's answer to new planned dates for `task_id`, without writing.
/// `service::set_dates` with the same patch writes exactly these moves.
pub fn preview_dates(c: &Connection, task_id: &str, patch: &Map<String, Value>) -> Result<DatesPreview> {
    let only = only_dates(patch)?;
    let t = core::task(c, task_id)?;
    if t.deleted_at.is_some() {
        return Err(Error::Refused("Restore the task before editing it".into()));
    }
    let pick = |k: &str, cur: &Option<String>| -> Result<Option<String>> {
        match only.get(k) {
            None => Ok(cur.clone()),
            Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.is_empty() => Ok(None),
            Some(Value::String(s)) if crate::clock::is_date(s) => Ok(Some(s.clone())),
            _ => Err(invalid(format!("{k} must be a date, YYYY-MM-DD"))),
        }
    };
    let start = pick("planned_start", &t.planned_start)?;
    let end = pick("planned_end", &t.planned_end)?;
    if let (Some(s), Some(e)) = (&start, &end)
        && e < s
    {
        return Err(invalid("The planned end is before the planned start"));
    }
    let (cal, mut plan) = load_plan(c)?;
    if (start == t.planned_start && end == t.planned_end) || plan.task(&t.id).is_none() {
        // Nothing changes (set_dates then pushes nothing), or the project
        // is in the trash (nothing there is planned).
        return Ok(DatesPreview { moved: Vec::new(), conflicts: plan.conflicts(&cal) });
    }
    plan.set(&t.id, start.as_deref().and_then(parse), end.as_deref().and_then(parse));
    plan.push(&cal, std::slice::from_ref(&t.id), false);
    let moved = plan.moves();
    check_moves(&moved)?;
    Ok(DatesPreview { moved, conflicts: plan.conflicts(&cal) })
}

/// A task in a shift's list, named.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MoveView {
    pub id: String,
    pub key: String,
    pub title: String,
    pub old_start: Option<String>,
    pub old_end: Option<String>,
    pub new_start: Option<String>,
    pub new_end: Option<String>,
    pub pushed: bool,
}

impl MoveView {
    pub fn to_move(&self) -> Move {
        Move {
            id: self.id.clone(),
            old_start: self.old_start.clone(),
            old_end: self.old_end.clone(),
            new_start: self.new_start.clone(),
            new_end: self.new_end.clone(),
            pushed: self.pushed,
        }
    }
}

fn key_and_title(c: &Connection, id: &str) -> Result<(String, String)> {
    Ok(c.query_row(
        "SELECT p.key || '-' || t.number, t.title FROM task t JOIN project p ON p.id = t.project_id WHERE t.id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// What a shift would move: the filtered tasks and every dependency push
/// after them. The shift command plans again when it applies; given the
/// previewed list (`expect`), it refuses when the two differ.
pub fn plan_shift(c: &Connection, project_id: &str, input: &ShiftInput) -> Result<ShiftOutcome> {
    check_shift(input)?;
    let project = core::project(c, project_id)?;
    if project.deleted_at.is_some() {
        return Err(Error::Refused("Restore the project first".into()));
    }
    let from = input.from.as_deref().filter(|s| !s.is_empty());
    let picked: Vec<String> = core::tasks(c, &project.id, false)?
        .into_iter()
        .filter(|t| t.planned_start.is_some() || t.planned_end.is_some())
        .filter(|t| input.include_done || t.completed_at.is_none())
        .filter(|t| {
            let anchor = t.planned_start.as_deref().or(t.planned_end.as_deref()).unwrap_or_default();
            from.is_none_or(|f| anchor >= f)
        })
        .filter(|t| match input.assignee_id.as_deref() {
            None | Some("") => true,
            Some("none") => t.assignee_id.is_none(),
            Some(a) => t.assignee_id.as_deref() == Some(a),
        })
        .filter(|t| match input.label_id.as_deref() {
            None | Some("") => true,
            Some(l) => t.labels.as_array().is_some_and(|a| a.iter().any(|x| x.as_str() == Some(l))),
        })
        .map(|t| t.id)
        .collect();
    let (cal, mut plan) = load_plan(c)?;
    plan.shift(&cal, &picked, input.days);
    plan.push(&cal, &picked, false);
    let moves = plan.moves();
    check_moves(&moves)?;
    let mut moved = Vec::new();
    for m in moves {
        let (key, title) = key_and_title(c, &m.id)?;
        moved.push(MoveView {
            id: m.id,
            key,
            title,
            old_start: m.old_start,
            old_end: m.old_end,
            new_start: m.new_start,
            new_end: m.new_end,
            pushed: m.pushed,
        });
    }
    let in_project: std::collections::HashSet<String> =
        core::tasks(c, &project.id, false)?.into_iter().map(|t| t.id).collect();
    let conflicts = plan.conflicts(&cal);
    let conflicts_after = plan
        .deps()
        .iter()
        .filter(|d| conflicts.contains(&d.id) && (in_project.contains(&d.succ) || in_project.contains(&d.pred)))
        .count();
    Ok(ShiftOutcome {
        shifted: moved.iter().filter(|m| !m.pushed).count(),
        pushed: moved.iter().filter(|m| m.pushed).count(),
        moved,
        conflicts_after,
        auto_schedule: project.auto_schedule,
        batch: BatchRef::default(),
    })
}

/// A task as the Calendar shows it.
#[derive(Clone, Debug, Serialize)]
pub struct CalTask {
    pub id: String,
    pub key: String,
    pub project_id: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub status: String,
    pub planned_start: Option<String>,
    pub planned_end: Option<String>,
    pub deadline: Option<String>,
    pub completed_at: Option<String>,
    pub milestone: bool,
    pub assignee_id: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProjectChip {
    pub id: String,
    pub key: String,
    pub name: String,
    pub colour: String,
}

#[derive(Debug, Serialize)]
pub struct CalendarData {
    pub tasks: Vec<CalTask>,
    pub projects: Vec<ProjectChip>,
    pub people: Vec<core::Person>,
    pub holidays: Vec<Holiday>,
    pub working_days: String,
}

/// Tasks with planned dates or a deadline in `[from, to]`, in one project
/// or in all of them.
pub fn calendar(c: &Connection, from: &str, to: &str, project: Option<&str>) -> Result<CalendarData> {
    let project_id = match project {
        Some(p) if !p.is_empty() => Some(core::project(c, p)?.id),
        _ => None,
    };
    let mut stmt = c.prepare(
        "SELECT t.id, p.key || '-' || t.number, t.project_id, t.parent_id, t.title, t.status,
                t.planned_start, t.planned_end, t.deadline, t.completed_at, t.milestone, t.assignee_id
         FROM task t JOIN project p ON p.id = t.project_id
         WHERE t.deleted_at IS NULL AND p.deleted_at IS NULL
           AND (?3 IS NULL OR t.project_id = ?3)
           AND ((coalesce(t.planned_start, t.planned_end) <= ?2 AND coalesce(t.planned_end, t.planned_start) >= ?1)
                OR (t.deadline BETWEEN ?1 AND ?2))
         ORDER BY coalesce(t.planned_start, t.planned_end, t.deadline), p.sort_key, t.number",
    )?;
    let rows = stmt.query_map(rusqlite::params![from, to, project_id], |r| {
        Ok(CalTask {
            id: r.get(0)?,
            key: r.get(1)?,
            project_id: r.get(2)?,
            parent_id: r.get(3)?,
            title: r.get(4)?,
            status: r.get(5)?,
            planned_start: r.get(6)?,
            planned_end: r.get(7)?,
            deadline: r.get(8)?,
            completed_at: r.get(9)?,
            milestone: r.get::<_, i64>(10)? != 0,
            assignee_id: r.get(11)?,
        })
    })?;
    let tasks = rows.collect::<rusqlite::Result<_>>()?;
    let projects = core::projects(c, false)?
        .into_iter()
        .map(|p| ProjectChip { id: p.id, key: p.key, name: p.name, colour: p.colour })
        .collect();
    Ok(CalendarData {
        tasks,
        projects,
        people: core::people(c)?,
        holidays: holidays(c)?,
        working_days: working_days(c)?,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct DatedTask {
    pub key: String,
    pub title: String,
    pub date: String,
}

/// One project on the Portfolio.
#[derive(Clone, Debug, Serialize)]
pub struct PortfolioRow {
    pub id: String,
    pub key: String,
    pub name: String,
    pub colour: String,
    pub status: String,
    pub lead_id: Option<String>,
    pub lead_name: Option<String>,
    pub tasks: i64,
    pub done: i64,
    /// 0 to 100: each task's progress, finished tasks as 100.
    pub progress: i64,
    pub start: Option<String>,
    pub end: Option<String>,
    /// Open tasks past their planned end or deadline.
    pub late: i64,
    /// Open tasks past their deadline.
    pub overdue: i64,
    pub next_milestone: Option<DatedTask>,
    pub next_deadline: Option<DatedTask>,
    pub baseline_name: Option<String>,
    /// The project's end against its newest baseline, in working days.
    pub drift_days: Option<i64>,
    /// on_track, at_risk, late, or done.
    pub health: String,
    /// Why, in a few words.
    pub health_reason: String,
}

struct PTaskRow {
    key: String,
    title: String,
    planned_start: Option<String>,
    planned_end: Option<String>,
    deadline: Option<String>,
    completed: bool,
    progress: i64,
    milestone: bool,
}

pub fn portfolio(c: &Connection, today: NaiveDate) -> Result<Vec<PortfolioRow>> {
    let cal = work_cal(c)?;
    let today_s = engine::fmt(today);
    let people: HashMap<String, String> = core::people(c)?.into_iter().map(|p| (p.id, p.name)).collect();
    let mut out = Vec::new();
    for p in core::projects(c, false)? {
        let mut stmt = c.prepare(
            "SELECT p.key || '-' || t.number, t.title, t.planned_start, t.planned_end, t.deadline,
                    t.completed_at IS NOT NULL, t.progress, t.milestone
             FROM task t JOIN project p ON p.id = t.project_id
             WHERE t.project_id = ?1 AND t.deleted_at IS NULL ORDER BY t.sort_key, t.number",
        )?;
        let rows: Vec<PTaskRow> = stmt
            .query_map([&p.id], |r| {
                Ok(PTaskRow {
                    key: r.get(0)?,
                    title: r.get(1)?,
                    planned_start: r.get(2)?,
                    planned_end: r.get(3)?,
                    deadline: r.get(4)?,
                    completed: r.get::<_, i64>(5)? != 0,
                    progress: r.get(6)?,
                    milestone: r.get::<_, i64>(7)? != 0,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let n = rows.len() as i64;
        let done = rows.iter().filter(|t| t.completed).count() as i64;
        let progress = if n == 0 {
            0
        } else {
            let sum: i64 = rows.iter().map(|t| if t.completed { 100 } else { t.progress.clamp(0, 100) }).sum();
            (sum as f64 / n as f64).round() as i64
        };
        let start = rows.iter().filter_map(|t| t.planned_start.clone().or(t.planned_end.clone())).min();
        let end = rows.iter().filter_map(|t| t.planned_end.clone().or(t.planned_start.clone())).max();
        let open: Vec<&PTaskRow> = rows.iter().filter(|t| !t.completed).collect();
        let overdue =
            open.iter().filter(|t| t.deadline.as_deref().is_some_and(|d| d < today_s.as_str())).count() as i64;
        let late = open
            .iter()
            .filter(|t| {
                t.planned_end.as_deref().is_some_and(|d| d < today_s.as_str())
                    || t.deadline.as_deref().is_some_and(|d| d < today_s.as_str())
            })
            .count() as i64;
        let next = |pick: &dyn Fn(&PTaskRow) -> Option<String>| {
            open.iter()
                .filter_map(|t| pick(t).map(|d| DatedTask { key: t.key.clone(), title: t.title.clone(), date: d }))
                .min_by(|a, b| a.date.cmp(&b.date))
        };
        let next_milestone =
            next(&|t: &PTaskRow| if t.milestone { t.planned_end.clone().or(t.planned_start.clone()) } else { None });
        let next_deadline = next(&|t: &PTaskRow| t.deadline.clone());
        let newest = baselines(c, &p.id)?.into_iter().next();
        let drift_days = newest.as_ref().and_then(|b| {
            let base_end = b
                .tasks
                .as_array()?
                .iter()
                .filter_map(|x| x["planned_end"].as_str().or(x["planned_start"].as_str()).map(str::to_string))
                .max()?;
            let cur = end.clone()?;
            Some(cal.diff(parse(&base_end)?, parse(&cur)?))
        });
        let (health, reason) = if p.status == "done" || p.status == "archived" || (n > 0 && done == n) {
            ("done", "Finished".to_string())
        } else if overdue > 0 {
            ("late", format!("{overdue} task{} past the deadline", if overdue == 1 { "" } else { "s" }))
        } else if drift_days.is_some_and(|d| d > 5) {
            ("late", format!("{} working days behind the baseline", drift_days.unwrap_or(0)))
        } else if late > 0 {
            ("at_risk", format!("{late} task{} past the planned end", if late == 1 { "" } else { "s" }))
        } else if drift_days.is_some_and(|d| d > 0) {
            (
                "at_risk",
                format!(
                    "{} working day{} behind the baseline",
                    drift_days.unwrap_or(0),
                    if drift_days == Some(1) { "" } else { "s" }
                ),
            )
        } else {
            ("on_track", "Nothing overdue".to_string())
        };
        out.push(PortfolioRow {
            lead_name: p.lead_id.as_ref().and_then(|l| people.get(l).cloned()),
            id: p.id,
            key: p.key,
            name: p.name,
            colour: p.colour,
            status: p.status,
            lead_id: p.lead_id,
            tasks: n,
            done,
            progress,
            start,
            end,
            late,
            overdue,
            next_milestone,
            next_deadline,
            baseline_name: newest.map(|b| b.name),
            drift_days,
            health: health.to_string(),
            health_reason: reason,
        });
    }
    Ok(out)
}

#[derive(Clone, Debug, Serialize)]
pub struct Week {
    pub start: String,
    pub end: String,
    pub working_days: i64,
    pub capacity_hours: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct CellTask {
    pub id: String,
    pub key: String,
    pub title: String,
    pub project_id: String,
    pub hours: f64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Cell {
    pub hours: f64,
    pub tasks: Vec<CellTask>,
    pub over: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct PersonLoad {
    /// None for the unassigned row.
    pub id: Option<String>,
    /// A disabled or deleted member who still has open work here: it needs
    /// someone else.
    pub inactive: bool,
    pub name: String,
    pub colour: String,
    pub weeks: Vec<Cell>,
    pub total_hours: f64,
    pub over_weeks: i64,
}

#[derive(Debug, Serialize)]
pub struct Workload {
    pub weeks: Vec<Week>,
    pub people: Vec<PersonLoad>,
    pub unassigned: PersonLoad,
    /// Open, assigned tasks with no planned dates (not counted).
    pub undated: i64,
    pub hours_per_day: f64,
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Each person by week: open tasks and their estimated hours, spread over
/// each task's working days, against capacity (working days x 8 h).
pub fn workload(c: &Connection, from: NaiveDate, weeks: i64) -> Result<Workload> {
    let cal = work_cal(c)?;
    let starts = engine::week_starts(from, weeks.clamp(1, 26));
    let week_info: Vec<Week> = starts
        .iter()
        .map(|s| {
            let e = *s + Duration::days(6);
            let wd = cal.count(*s, e);
            Week {
                start: engine::fmt(*s),
                end: engine::fmt(e),
                working_days: wd,
                capacity_hours: wd as f64 * HOURS_PER_DAY,
            }
        })
        .collect();
    let first = starts[0];
    let last = *starts.last().expect("a week") + Duration::days(6);
    let mut people: Vec<PersonLoad> = Vec::new();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    // Disabled and deleted members get a row too, kept only when they still
    // hold open work, so it never hides under "Not assigned".
    let mut stmt =
        c.prepare("SELECT id, name, colour, deleted_at IS NOT NULL OR disabled != 0 FROM user ORDER BY name")?;
    let users = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)? != 0))
    })?;
    for row in users {
        let (id, name, colour, inactive) = row?;
        index.insert(id.clone(), people.len());
        people.push(PersonLoad {
            id: Some(id),
            inactive,
            name,
            colour,
            weeks: vec![Cell::default(); starts.len()],
            total_hours: 0.0,
            over_weeks: 0,
        });
    }
    let mut unassigned = PersonLoad {
        id: None,
        inactive: false,
        name: "Not assigned".into(),
        colour: "#ECE8E0".into(),
        weeks: vec![Cell::default(); starts.len()],
        total_hours: 0.0,
        over_weeks: 0,
    };
    let mut undated = 0;
    let mut stmt = c.prepare(
        "SELECT t.id, p.key || '-' || t.number, t.title, t.project_id, t.planned_start, t.planned_end,
                t.estimate_hours, t.assignee_id
         FROM task t JOIN project p ON p.id = t.project_id
         WHERE t.deleted_at IS NULL AND p.deleted_at IS NULL AND t.completed_at IS NULL",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<f64>>(6)?,
            r.get::<_, Option<String>>(7)?,
        ))
    })?;
    for row in rows {
        let (id, key, title, project_id, ps, pe, est, who) = row?;
        let span = match (ps.as_deref().and_then(parse), pe.as_deref().and_then(parse)) {
            (Some(s), Some(e)) => Some((s, e.max(s))),
            (Some(s), None) => Some((s, s)),
            (None, Some(e)) => Some((e, e)),
            (None, None) => None,
        };
        let Some((s, e)) = span else {
            if who.is_some() {
                undated += 1;
            }
            continue;
        };
        if e < first || s > last {
            continue;
        }
        let person = match who.as_ref().and_then(|w| index.get(w)) {
            Some(i) => &mut people[*i],
            None => &mut unassigned,
        };
        let total_wd = cal.count(s, e);
        let total_days = (e - s).num_days() + 1;
        let hours = est.unwrap_or(0.0);
        for (i, ws) in starts.iter().enumerate() {
            let we = *ws + Duration::days(6);
            let (a, b) = (s.max(*ws), e.min(we));
            if b < a {
                continue;
            }
            let share = if total_wd > 0 {
                let wd = cal.count(a, b);
                if wd == 0 {
                    continue;
                }
                wd as f64 / total_wd as f64
            } else {
                ((b - a).num_days() + 1) as f64 / total_days as f64
            };
            let h = round1(hours * share);
            let cell = &mut person.weeks[i];
            cell.hours = round1(cell.hours + h);
            cell.tasks.push(CellTask {
                id: id.clone(),
                key: key.clone(),
                title: title.clone(),
                project_id: project_id.clone(),
                hours: h,
            });
        }
    }
    for p in people.iter_mut().chain(std::iter::once(&mut unassigned)) {
        for (i, cell) in p.weeks.iter_mut().enumerate() {
            cell.over = p.id.is_some() && cell.hours > week_info[i].capacity_hours;
            cell.tasks.sort_by(|a, b| b.hours.total_cmp(&a.hours).then(a.key.cmp(&b.key)));
        }
        p.total_hours = round1(p.weeks.iter().map(|c| c.hours).sum());
        p.over_weeks = p.weeks.iter().filter(|c| c.over).count() as i64;
    }
    people.retain(|p| !p.inactive || p.weeks.iter().any(|c| !c.tasks.is_empty()));
    Ok(Workload { weeks: week_info, people, unassigned, undated, hours_per_day: HOURS_PER_DAY })
}

#[derive(Clone, Debug, Serialize)]
pub struct BaselineRef {
    pub id: String,
    pub name: String,
    pub taken_at: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SlipRow {
    pub id: String,
    pub key: String,
    pub title: String,
    pub milestone: bool,
    pub in_baseline: bool,
    pub baseline_start: Option<String>,
    pub baseline_end: Option<String>,
    pub planned_start: Option<String>,
    pub planned_end: Option<String>,
    pub completed_at: Option<String>,
    /// Planned end against the baseline's, in working days (later is positive).
    pub drift_days: Option<i64>,
    /// Finish against the planned end, in calendar days (late is positive),
    /// as the List shows it.
    pub finish_days: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SlipSummary {
    pub tasks: i64,
    pub behind: i64,
    pub ahead: i64,
    pub finished_late: i64,
    pub finished_early: i64,
    pub finished_on_time: i64,
}

#[derive(Debug, Serialize)]
pub struct Slippage {
    pub project_id: String,
    pub baselines: Vec<BaselineRef>,
    pub baseline: Option<BaselineRef>,
    pub rows: Vec<SlipRow>,
    pub summary: SlipSummary,
}

/// Planned against baseline against actual, for one project's tasks.
pub fn slippage(c: &Connection, project_id: &str, baseline_id: Option<&str>) -> Result<Slippage> {
    let project = core::project(c, project_id)?;
    let cal = work_cal(c)?;
    let all = baselines(c, &project.id)?;
    let chosen = match baseline_id {
        Some(b) if !b.is_empty() => Some(all.iter().find(|x| x.id == b).cloned().ok_or(Error::NotFound("baseline"))?),
        _ => all.first().cloned(),
    };
    let base: HashMap<String, (Option<String>, Option<String>)> = chosen
        .as_ref()
        .and_then(|b| b.tasks.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|x| {
            Some((
                x["task_id"].as_str()?.to_string(),
                (x["planned_start"].as_str().map(str::to_string), x["planned_end"].as_str().map(str::to_string)),
            ))
        })
        .collect();
    let mut summary = SlipSummary::default();
    let mut rows = Vec::new();
    for t in core::tasks(c, &project.id, false)? {
        let b = base.get(&t.id);
        let baseline_start = b.and_then(|x| x.0.clone());
        let baseline_end = b.and_then(|x| x.1.clone().or(x.0.clone()));
        let cur_end = t.planned_end.clone().or(t.planned_start.clone());
        let drift_days = match (baseline_end.as_deref().and_then(parse), cur_end.as_deref().and_then(parse)) {
            (Some(a), Some(z)) => Some(cal.diff(a, z)),
            _ => None,
        };
        let finish_days = match (t.completed_at.as_deref().and_then(parse), t.planned_end.as_deref().and_then(parse)) {
            (Some(f), Some(e)) => Some((f - e).num_days()),
            _ => None,
        };
        summary.tasks += 1;
        match drift_days {
            Some(d) if d > 0 => summary.behind += 1,
            Some(d) if d < 0 => summary.ahead += 1,
            _ => {}
        }
        match finish_days {
            Some(d) if d > 0 => summary.finished_late += 1,
            Some(d) if d < 0 => summary.finished_early += 1,
            Some(_) => summary.finished_on_time += 1,
            None => {}
        }
        rows.push(SlipRow {
            id: t.id,
            key: t.key,
            title: t.title,
            milestone: t.milestone,
            in_baseline: b.is_some(),
            baseline_start,
            baseline_end,
            planned_start: t.planned_start,
            planned_end: t.planned_end,
            completed_at: t.completed_at,
            drift_days,
            finish_days,
        });
    }
    let r = |b: &BaselineView| BaselineRef { id: b.id.clone(), name: b.name.clone(), taken_at: b.taken_at.clone() };
    Ok(Slippage {
        project_id: project.id,
        baselines: all.iter().map(r).collect(),
        baseline: chosen.as_ref().map(r),
        rows,
        summary,
    })
}

/// The holidays and working week, for the settings panel.
#[derive(Debug, Serialize)]
pub struct WorkWeek {
    pub holidays: Vec<Holiday>,
    pub working_days: String,
}

pub fn work_week(c: &Connection) -> Result<WorkWeek> {
    Ok(WorkWeek { holidays: holidays(c)?, working_days: working_days(c)? })
}

/// Workload as a reader with only part of the workspace sees it
/// (features/server/roles.rs, `Reach`): the people who are theirs, or who
/// have work in a project they lead. Each person's hours stay whole, so
/// capacity reads true, but only tasks the reader may see are listed. The
/// unassigned row keeps only the projects they lead.
pub fn narrow_workload(c: &Connection, w: &mut Workload, reach: &crate::features::server::roles::Reach) -> Result<()> {
    use crate::features::server::roles::Reach;
    let Reach::Some { projects, .. } = reach else { return Ok(()) };
    let mut stmt = c.prepare(
        "SELECT DISTINCT assignee_id FROM task WHERE project_id = ?1 AND deleted_at IS NULL AND assignee_id IS NOT NULL",
    )?;
    let mut theirs = std::collections::HashSet::new();
    for p in projects {
        for id in stmt.query_map([p], |r| r.get::<_, String>(0))? {
            theirs.insert(id?);
        }
    }
    w.people.retain(|p| reach.sees_person(p.id.as_deref()) || p.id.as_deref().is_some_and(|i| theirs.contains(i)));
    for p in &mut w.people {
        let id = p.id.clone();
        for cell in &mut p.weeks {
            cell.tasks.retain(|t| reach.sees(&t.project_id, id.as_deref()));
        }
    }
    let mut total = 0.0;
    for cell in &mut w.unassigned.weeks {
        cell.tasks.retain(|t| reach.sees_project(&t.project_id));
        cell.hours = round1(cell.tasks.iter().map(|t| t.hours).sum());
        cell.over = false;
        total += cell.hours;
    }
    w.unassigned.total_hours = round1(total);
    w.unassigned.over_weeks = 0;
    Ok(())
}
