//! Stand-ins for the schedule and team writes that commands from a copy
//! run, used until those slices are merged (see `hooks`). They write through
//! `service::fields` and `W::event`, as the slices do, so every change is
//! logged. Simpler than the slices: shifts and lags count calendar days,
//! and pushes are finish-to-start only. The integration wave replaces
//! `Hooks::default` with adapters to the real functions.

use std::collections::{HashSet, VecDeque};

use chrono::NaiveDate;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};

use crate::error::{Error, Result, invalid};
use crate::features::sync_s2::hooks::{Schedule, ShiftArgs, Team};
use crate::features::team::RevertOutcome;
use crate::service::{Change, W, fields, require_workspace, task};

pub struct FallbackSchedule;
pub struct FallbackTeam;

fn live_task(w: &W<'_>, id: &str) -> Result<Map<String, Value>> {
    let t = fields::read(w.tx, "task", fields::TASK, id)?.ok_or(Error::NotFound("task"))?;
    if !t["deleted_at"].is_null() {
        return Err(Error::Refused("That task is deleted".into()));
    }
    Ok(t)
}

fn shift_date(d: &Value, days: i64) -> Value {
    match d.as_str().and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()) {
        Some(nd) => Value::String((nd + chrono::Duration::days(days)).format("%Y-%m-%d").to_string()),
        None => d.clone(),
    }
}

fn days_between(a: &str, b: &str) -> Option<i64> {
    let a = NaiveDate::parse_from_str(a, "%Y-%m-%d").ok()?;
    let b = NaiveDate::parse_from_str(b, "%Y-%m-%d").ok()?;
    Some((b - a).num_days())
}

/// Live links as (id, predecessor, successor, lag).
fn live_deps(c: &Connection) -> Result<Vec<(String, String, String, i64)>> {
    let mut stmt = c.prepare(
        "SELECT d.id, d.predecessor_id, d.successor_id, d.lag_days FROM dependency d
         JOIN task p ON p.id = d.predecessor_id JOIN task s ON s.id = d.successor_id
         WHERE d.deleted_at IS NULL AND p.deleted_at IS NULL AND s.deleted_at IS NULL",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Would `pred -> succ` close a loop: does `succ` already lead to `pred`?
fn would_cycle(deps: &[(String, String, String, i64)], pred: &str, succ: &str) -> bool {
    let mut seen = HashSet::new();
    let mut todo = vec![succ.to_string()];
    while let Some(t) = todo.pop() {
        if t == pred {
            return true;
        }
        if seen.insert(t.clone()) {
            todo.extend(deps.iter().filter(|d| d.1 == t).map(|d| d.2.clone()));
        }
    }
    false
}

/// Pushes the successors of `from` that now start too early, where their
/// project has auto-schedule on; each moved once, in this batch.
fn push_from(w: &mut W<'_>, from: &[String]) -> Result<()> {
    let deps = live_deps(w.tx)?;
    let mut todo: VecDeque<String> = from.iter().cloned().collect();
    let mut steps = 0;
    while let Some(pred_id) = todo.pop_front() {
        steps += 1;
        if steps > 10_000 {
            return Err(invalid("the plan's links are too deep to push"));
        }
        let pred = fields::read(w.tx, "task", fields::TASK, &pred_id)?.ok_or(Error::NotFound("task"))?;
        let Some(pred_end) = pred["planned_end"].as_str().or(pred["planned_start"].as_str()).map(str::to_string) else {
            continue;
        };
        for (_, _, succ_id, lag) in deps.iter().filter(|d| d.1 == pred_id) {
            let succ = fields::read(w.tx, "task", fields::TASK, succ_id)?.ok_or(Error::NotFound("task"))?;
            let auto: i64 = w.tx.query_row(
                "SELECT auto_schedule FROM project WHERE id = ?1",
                [succ["project_id"].as_str().unwrap_or_default()],
                |r| r.get(0),
            )?;
            let Some(start) = succ["planned_start"].as_str() else { continue };
            let earliest = shift_date(&Value::String(pred_end.clone()), 1 + lag);
            let Some(delta) = earliest.as_str().and_then(|e| days_between(start, e)) else { continue };
            if auto == 0 || delta <= 0 {
                continue;
            }
            let mut patch = Map::new();
            patch.insert("planned_start".into(), earliest.clone());
            if !succ["planned_end"].is_null() {
                patch.insert("planned_end".into(), shift_date(&succ["planned_end"], delta));
            }
            task::update(w, succ_id, &patch)?;
            todo.push_back(succ_id.clone());
        }
    }
    Ok(())
}

fn dependency_project(w: &W<'_>, id: &str) -> Result<(Map<String, Value>, String)> {
    let d = fields::read(w.tx, "dependency", fields::DEPENDENCY, id)?.ok_or(Error::NotFound("dependency"))?;
    let pid = d["project_id"].as_str().unwrap_or_default().to_string();
    Ok((d, pid))
}

impl Schedule for FallbackSchedule {
    fn set_dates(&self, w: &mut W<'_>, task_id: &str, patch: &Map<String, Value>) -> Result<()> {
        for k in patch.keys() {
            if k != "planned_start" && k != "planned_end" {
                return Err(invalid(format!("{k} cannot be changed here")));
            }
        }
        task::update(w, task_id, patch)?;
        push_from(w, &[task_id.to_string()])
    }

    fn move_tasks(&self, w: &mut W<'_>, ids: &[String], days: i64) -> Result<()> {
        require_workspace(w)?;
        if days == 0 {
            return Err(invalid("Move by at least one day"));
        }
        for id in ids {
            let t = live_task(w, id)?;
            let mut patch = Map::new();
            for f in ["planned_start", "planned_end"] {
                if !t[f].is_null() {
                    patch.insert(f.into(), shift_date(&t[f], days));
                }
            }
            if !patch.is_empty() {
                task::update(w, id, &patch)?;
            }
        }
        push_from(w, ids)
    }

    fn shift_selection(&self, c: &Connection, input: &ShiftArgs) -> Result<Vec<String>> {
        let mut stmt = c.prepare(
            "SELECT id, planned_start, planned_end, assignee_id, labels, completed_at FROM task
             WHERE project_id = ?1 AND deleted_at IS NULL AND (planned_start IS NOT NULL OR planned_end IS NOT NULL)
             ORDER BY id",
        )?;
        type Row = (String, Option<String>, Option<String>, Option<String>, String, Option<String>);
        let rows: Vec<Row> = stmt
            .query_map([&input.project_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows
            .into_iter()
            .filter(|(_, s, e, a, labels, done)| {
                (input.include_done || done.is_none())
                    && input.from.as_deref().is_none_or(|f| s.as_deref().or(e.as_deref()).is_some_and(|d| d >= f))
                    && match input.assignee_id.as_deref() {
                        None => true,
                        Some("none") => a.is_none(),
                        Some(x) => a.as_deref() == Some(x),
                    }
                    && input.label_id.as_deref().is_none_or(|l| {
                        serde_json::from_str::<Vec<String>>(labels).unwrap_or_default().iter().any(|x| x == l)
                    })
            })
            .map(|r| r.0)
            .collect())
    }

    fn shift(&self, w: &mut W<'_>, input: &ShiftArgs) -> Result<()> {
        let ids = self.shift_selection(w.tx, input)?;
        if ids.is_empty() {
            return Ok(());
        }
        self.move_tasks(w, &ids, input.days)
    }

    fn add_dependency(&self, w: &mut W<'_>, id: &str, predecessor: &str, successor: &str, lag: i64) -> Result<()> {
        require_workspace(w)?;
        if !(-365..=365).contains(&lag) {
            return Err(invalid("Lag is a whole number of days, -365 to 365"));
        }
        live_task(w, predecessor)?;
        let succ = live_task(w, successor)?;
        if predecessor == successor {
            return Err(invalid("A task cannot wait for itself"));
        }
        let deps = live_deps(w.tx)?;
        if deps.iter().any(|d| d.1 == predecessor && d.2 == successor) {
            return Err(Error::Conflict("Those tasks are already linked".into()));
        }
        if would_cycle(&deps, predecessor, successor) {
            return Err(invalid("That link would make a loop: the first task already waits for the second"));
        }
        let used: Option<i64> = w
            .tx
            .query_row(
                "SELECT 1 FROM dependency WHERE id = ?1 OR (predecessor_id = ?2 AND successor_id = ?3)",
                [id, predecessor, successor],
                |r| r.get(0),
            )
            .optional()?;
        if used.is_some() {
            return Err(Error::Conflict("That link exists already".into()));
        }
        let project_id = succ["project_id"].as_str().unwrap_or_default().to_string();
        let row: Map<String, Value> = json!({
            "project_id": project_id, "predecessor_id": predecessor, "successor_id": successor,
            "type": "fs", "lag_days": lag,
        })
        .as_object()
        .cloned()
        .expect("object");
        fields::insert(
            w.tx,
            "dependency",
            fields::DEPENDENCY,
            &row,
            &[
                ("id", id.to_string().into()),
                ("workspace_id", w.workspace_id.clone().into()),
                ("created_at", w.at.clone().into()),
                ("updated_at", w.at.clone().into()),
            ],
        )?;
        w.event("dependency", id, Some(&project_id), "created", &fields::created(fields::DEPENDENCY, &row))?;
        push_from(w, &[predecessor.to_string()])
    }

    fn update_dependency(&self, w: &mut W<'_>, id: &str, lag: i64) -> Result<()> {
        require_workspace(w)?;
        let (old, pid) = dependency_project(w, id)?;
        if !old["deleted_at"].is_null() {
            return Err(Error::Refused("That link is removed".into()));
        }
        let mut new = old.clone();
        new.insert("lag_days".into(), Value::from(lag));
        let changes = fields::diff(fields::DEPENDENCY, &old, &new);
        if changes.is_empty() {
            return Ok(());
        }
        fields::apply(w.tx, "dependency", fields::DEPENDENCY, id, &changes, &w.at)?;
        w.event("dependency", id, Some(&pid), "updated", &changes)?;
        push_from(w, &[old["predecessor_id"].as_str().unwrap_or_default().to_string()])
    }

    fn remove_dependency(&self, w: &mut W<'_>, id: &str) -> Result<()> {
        require_workspace(w)?;
        let (old, pid) = dependency_project(w, id)?;
        if !old["deleted_at"].is_null() {
            return Ok(());
        }
        let changes = vec![Change { field: "deleted_at".into(), old: Value::Null, new: Value::String(w.at.clone()) }];
        fields::apply(w.tx, "dependency", fields::DEPENDENCY, id, &changes, &w.at)?;
        w.event("dependency", id, Some(&pid), "deleted", &changes)?;
        Ok(())
    }

    fn take_baseline(&self, w: &mut W<'_>, id: &str, project_id: &str, name: &str) -> Result<()> {
        require_workspace(w)?;
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 200 {
            return Err(invalid("A baseline needs a name of at most 200 characters"));
        }
        let mut stmt = w.tx.prepare(
            "SELECT id, planned_start, planned_end, deadline FROM task
             WHERE project_id = ?1 AND deleted_at IS NULL ORDER BY sort_key",
        )?;
        let tasks: Vec<Value> = stmt
            .query_map([project_id], |r| {
                Ok(json!({"task_id": r.get::<_, String>(0)?, "planned_start": r.get::<_, Option<String>>(1)?,
                          "planned_end": r.get::<_, Option<String>>(2)?, "deadline": r.get::<_, Option<String>>(3)?}))
            })?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let row: Map<String, Value> =
            json!({"project_id": project_id, "name": name, "taken_at": w.at.clone(), "tasks": tasks})
                .as_object()
                .cloned()
                .expect("object");
        fields::insert(
            w.tx,
            "baseline",
            fields::BASELINE,
            &row,
            &[
                ("id", id.to_string().into()),
                ("workspace_id", w.workspace_id.clone().into()),
                ("created_at", w.at.clone().into()),
                ("updated_at", w.at.clone().into()),
            ],
        )?;
        w.event("baseline", id, Some(project_id), "created", &fields::created(fields::BASELINE, &row))?;
        Ok(())
    }
}

impl Team for FallbackTeam {
    fn add_comment(&self, w: &mut W<'_>, id: &str, task_id: &str, body: &str) -> Result<()> {
        require_workspace(w)?;
        let t = live_task(w, task_id)?;
        let body = body.trim();
        if body.is_empty() || body.chars().count() > 20_000 {
            return Err(invalid("A comment is 1 to 20,000 characters"));
        }
        let project_id = t["project_id"].as_str().unwrap_or_default().to_string();
        let mut row: Map<String, Value> =
            json!({"project_id": project_id, "task_id": task_id, "body": body, "mentions": []})
                .as_object()
                .cloned()
                .expect("object");
        if let Some(a) = &w.actor_id {
            row.insert("author_id".into(), Value::String(a.clone()));
        }
        fields::insert(
            w.tx,
            "comment",
            fields::COMMENT,
            &row,
            &[
                ("id", id.to_string().into()),
                ("workspace_id", w.workspace_id.clone().into()),
                ("created_at", w.at.clone().into()),
                ("updated_at", w.at.clone().into()),
            ],
        )?;
        w.event("comment", id, Some(&project_id), "commented", &fields::created(fields::COMMENT, &row))?;
        Ok(())
    }

    fn revert(&self, w: &mut W<'_>, event_id: &str, batch: bool) -> Result<RevertOutcome> {
        crate::features::team::revert(w, event_id, batch, false)
    }

    fn notify(&self, _w: &mut W<'_>, _user_id: &str, _kind: &str, _task_id: &str, _event_seq: i64) -> Result<()> {
        // The notification table is the team slice's; nothing to write here.
        Ok(())
    }
}
