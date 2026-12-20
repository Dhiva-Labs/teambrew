//! Reads for team roles and a lead's view (docs/dev/PLAN-reports-roles.md,
//! parts A and C): a project's members, the permissions table, requests,
//! "My team", the follow-ups panel and the team calendar. Nothing here
//! writes.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;

use super::service::notify::NOT_DONE;
use crate::error::Result;
use crate::features::server::roles::{self, Action, ProjectRole, WsRole};

fn principal(c: &Connection, uid: &str) -> Result<Option<roles::Principal>> {
    let actor = crate::service::Actor { user_id: Some(uid.to_string()), via: crate::service::Via::System, agent: None };
    roles::principal_for(c, &actor)
}

// --- Members ---

#[derive(Debug, Serialize)]
pub struct Member {
    pub user_id: String,
    pub name: String,
    pub colour: String,
    pub job_title: Option<String>,
    /// lead, editor, commenter or viewer.
    pub role: String,
    /// The person's workspace role (owner, admin, member, guest).
    pub workspace_role: String,
    /// "row" for a role someone set; "named" for the person named the
    /// project's lead with no row; "workspace" for owners and admins, who
    /// lead every project.
    pub source: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Members {
    pub project_id: String,
    pub lead_id: Option<String>,
    pub members: Vec<Member>,
    /// Whether the person asking may change them.
    pub can_edit: bool,
}

pub fn members(c: &Connection, project: &str, asker: Option<&str>) -> Result<Members> {
    let p = crate::service::query::project(c, project)?;
    let mut out: Vec<Member> = Vec::new();
    let mut seen = BTreeSet::new();
    {
        let mut stmt = c.prepare(
            "SELECT u.id, u.name, u.colour, u.job_title, m.role, u.role FROM membership m JOIN user u ON u.id = m.user_id
              WHERE m.project_id = ?1 AND m.deleted_at IS NULL AND u.deleted_at IS NULL
              ORDER BY CASE m.role WHEN 'lead' THEN 0 WHEN 'editor' THEN 1 WHEN 'commenter' THEN 2 ELSE 3 END, lower(u.name)",
        )?;
        let rows = stmt.query_map([&p.id], |r| {
            Ok(Member {
                user_id: r.get(0)?,
                name: r.get(1)?,
                colour: r.get(2)?,
                job_title: r.get(3)?,
                role: r.get(4)?,
                workspace_role: r.get(5)?,
                source: "row",
            })
        })?;
        for m in rows {
            let m = m?;
            seen.insert(m.user_id.clone());
            out.push(m);
        }
    }
    let mut stmt = c.prepare(
        "SELECT id, name, colour, job_title, role FROM user
          WHERE deleted_at IS NULL AND disabled = 0 AND (role IN ('owner', 'admin') OR id = ?1) ORDER BY lower(name)",
    )?;
    let extra = stmt.query_map([&p.lead_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, String>(4)?))
    })?;
    for row in extra {
        let (id, name, colour, job_title, ws_role): (String, String, String, Option<String>, String) = row?;
        if seen.contains(&id) {
            continue;
        }
        let named = p.lead_id.as_deref() == Some(id.as_str());
        let source = if matches!(ws_role.as_str(), "owner" | "admin") { "workspace" } else { "named" };
        if source == "named" && !named {
            continue;
        }
        out.insert(
            0,
            Member { user_id: id, name, colour, job_title, role: "lead".into(), workspace_role: ws_role, source },
        );
    }
    let can_edit = match asker {
        None => true,
        Some(uid) => match principal(c, uid)? {
            Some(who) => roles::project_role(c, &who, &p.id)? == Some(ProjectRole::Lead),
            None => false,
        },
    };
    Ok(Members { project_id: p.id, lead_id: p.lead_id, members: out, can_edit })
}

// --- Permissions ---

#[derive(Debug, Serialize)]
pub struct PermissionRow {
    pub key: &'static str,
    pub label: &'static str,
    pub who: Vec<String>,
    pub default: Vec<&'static str>,
    /// Whether the person asking may do it (anywhere).
    pub you: bool,
}

#[derive(Debug, Serialize)]
pub struct Permissions {
    pub actions: Vec<PermissionRow>,
    pub choices: Vec<(&'static str, &'static str)>,
    pub can_edit: bool,
}

pub fn permissions(c: &Connection, asker: Option<&str>) -> Result<Permissions> {
    let who = match asker {
        Some(uid) => principal(c, uid)?,
        None => None,
    };
    let can_edit = asker.is_none() || who.as_ref().is_some_and(|p| p.role >= WsRole::Admin);
    let mut actions = Vec::new();
    for (a, list) in roles::permissions(c)? {
        let you = match &who {
            Some(p) => roles::may(c, p, a, None)? || (a != Action::SeeEveryone && has_project_where(c, p, a)?),
            None => true,
        };
        actions.push(PermissionRow {
            key: a.key(),
            label: a.label(),
            who: list,
            default: a.default_who().to_vec(),
            you,
        });
    }
    Ok(Permissions { actions, choices: roles::WHO.to_vec(), can_edit })
}

/// Whether `who` may do a project action in at least one project.
fn has_project_where(c: &Connection, who: &roles::Principal, a: Action) -> Result<bool> {
    let ids: Vec<String> = c
        .prepare("SELECT id FROM project WHERE deleted_at IS NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids {
        if roles::may(c, who, a, Some(&id))? {
            return Ok(true);
        }
    }
    Ok(false)
}

// --- Requests ---

#[derive(Debug, Serialize)]
pub struct Request {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub project_id: String,
    pub project_key: String,
    pub task_id: Option<String>,
    pub task_key: Option<String>,
    pub task_title: Option<String>,
    pub payload: Value,
    /// The change in plain words: "Assign to Ben", "Move to OPS".
    pub summary: String,
    pub note: Option<String>,
    pub requested_by: String,
    pub requested_by_name: Option<String>,
    pub decided_by_name: Option<String>,
    pub created_at: String,
    pub decided_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Requests {
    /// Open requests the person asking may decide.
    pub to_decide: Vec<Request>,
    /// Their own requests, newest first.
    pub mine: Vec<Request>,
}

fn summary(c: &Connection, kind: &str, payload: &Value) -> Result<String> {
    Ok(match kind {
        "assign" => match payload.get("assignee_id").and_then(Value::as_str) {
            Some(uid) => {
                let name: Option<String> =
                    c.query_row("SELECT name FROM user WHERE id = ?1", [uid], |r| r.get(0)).optional()?;
                format!("Assign to {}", name.unwrap_or_else(|| "someone".into()))
            }
            None => "Unassign".into(),
        },
        "move" => {
            let to = payload.get("project_id").and_then(Value::as_str).unwrap_or_default();
            let p: Option<(String, String)> = c
                .query_row("SELECT key, name FROM project WHERE id = ?1", [to], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            match p {
                Some((k, n)) => format!("Move to {n} ({k})"),
                None => "Move to another project".into(),
            }
        }
        other => other.to_string(),
    })
}

fn load_requests(c: &Connection, filter: &str, arg: &str) -> Result<Vec<Request>> {
    let sql = format!(
        "SELECT r.id, r.kind, r.status, r.project_id, p.key, r.task_id, p2.key || '-' || t.number, t.title, r.payload,
                r.note, r.requested_by, u.name, d.name, r.created_at, r.decided_at
           FROM access_request r JOIN project p ON p.id = r.project_id
           LEFT JOIN task t ON t.id = r.task_id LEFT JOIN project p2 ON p2.id = t.project_id
           LEFT JOIN user u ON u.id = r.requested_by LEFT JOIN user d ON d.id = r.decided_by
          WHERE {filter} ORDER BY r.created_at DESC LIMIT 200"
    );
    let mut stmt = c.prepare(&sql)?;
    let rows = stmt.query_map([arg], |r| {
        let payload: String = r.get(8)?;
        Ok(Request {
            id: r.get(0)?,
            kind: r.get(1)?,
            status: r.get(2)?,
            project_id: r.get(3)?,
            project_key: r.get(4)?,
            task_id: r.get(5)?,
            task_key: r.get(6)?,
            task_title: r.get(7)?,
            payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
            summary: String::new(),
            note: r.get(9)?,
            requested_by: r.get(10)?,
            requested_by_name: r.get(11)?,
            decided_by_name: r.get(12)?,
            created_at: r.get(13)?,
            decided_at: r.get(14)?,
        })
    })?;
    let mut out: Vec<Request> = rows.collect::<rusqlite::Result<_>>()?;
    for r in &mut out {
        r.summary = summary(c, &r.kind, &r.payload)?;
    }
    Ok(out)
}

/// Whether `uid` may decide a request (make the change it asks for).
fn may_decide(c: &Connection, uid: &str, r: &Request) -> Result<bool> {
    let Some(task) = r.task_id.as_deref() else { return Ok(false) };
    let pid: Option<String> =
        c.query_row("SELECT project_id FROM task WHERE id = ?1", [task], |row| row.get(0)).optional()?;
    let Some(pid) = pid else { return Ok(false) };
    let me = Some(uid);
    Ok(match r.kind.as_str() {
        "assign" => roles::actor_may(c, me, Action::Assign, Some(&pid))?,
        "move" => {
            let to = r.payload.get("project_id").and_then(Value::as_str).unwrap_or_default();
            roles::actor_may(c, me, Action::MoveTask, Some(&pid))?
                && roles::actor_may(c, me, Action::MoveTask, Some(to))?
        }
        _ => false,
    })
}

pub fn requests(c: &Connection, uid: &str, scope: &Option<Vec<String>>) -> Result<Requests> {
    let mut to_decide = Vec::new();
    for r in load_requests(c, "r.status = 'open' AND r.requested_by <> ?1", uid)? {
        if roles::in_scope(scope, Some(&r.project_id)) && may_decide(c, uid, &r)? {
            to_decide.push(r);
        }
    }
    let mine = load_requests(c, "r.requested_by = ?1", uid)?
        .into_iter()
        .filter(|r| roles::in_scope(scope, Some(&r.project_id)))
        .collect();
    Ok(Requests { to_decide, mine })
}

/// A task's requests, newest first (the task page shows who asked and who
/// decided).
pub fn task_requests(c: &Connection, task_id: &str) -> Result<Vec<Request>> {
    load_requests(c, "r.task_id = ?1", task_id)
}

// --- My team ---

/// Whose work a person follows: everyone for owners and admins; else their
/// direct reports and the people in the projects they lead.
pub struct TeamScope {
    pub all: bool,
    pub lead_projects: BTreeSet<String>,
    pub reports: BTreeSet<String>,
    pub people: BTreeSet<String>,
}

impl TeamScope {
    /// Whether a task (by project and assignee) is the lead's to follow.
    pub fn follows(&self, project_id: &str, assignee: Option<&str>) -> bool {
        self.all || self.lead_projects.contains(project_id) || assignee.is_some_and(|a| self.reports.contains(a))
    }
}

pub fn team_scope(c: &Connection, uid: &str) -> Result<TeamScope> {
    let who = principal(c, uid)?;
    let all = who.as_ref().is_some_and(|p| p.role >= WsRole::Admin);
    let mut lead_projects = BTreeSet::new();
    let mut people = BTreeSet::new();
    let ids: Vec<String> = c
        .prepare("SELECT id FROM project WHERE deleted_at IS NULL")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if let Some(p) = &who {
        for id in ids {
            if roles::project_role(c, p, &id)? == Some(ProjectRole::Lead) {
                lead_projects.insert(id);
            }
        }
    }
    let reports: BTreeSet<String> = c
        .prepare("SELECT id FROM user WHERE manager_id = ?1 AND deleted_at IS NULL")?
        .query_map([uid], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if all {
        let everyone: Vec<String> = c
            .prepare("SELECT id FROM user WHERE deleted_at IS NULL AND disabled = 0")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        people.extend(everyone);
    } else {
        people.extend(reports.iter().cloned());
        for pid in &lead_projects {
            let mut stmt = c.prepare(
                "SELECT user_id FROM membership WHERE project_id = ?1 AND deleted_at IS NULL
                 UNION SELECT assignee_id FROM task WHERE project_id = ?1 AND assignee_id IS NOT NULL AND deleted_at IS NULL",
            )?;
            let ids = stmt.query_map([pid], |r| r.get::<_, String>(0))?;
            for id in ids {
                people.insert(id?);
            }
        }
    }
    people.remove(uid);
    Ok(TeamScope { all, lead_projects, reports, people })
}

#[derive(Debug, Serialize)]
pub struct TeamPerson {
    pub id: String,
    pub name: String,
    pub colour: String,
    pub job_title: Option<String>,
    pub team: Option<String>,
    pub manager_id: Option<String>,
    /// Reports to the person asking.
    pub direct: bool,
    pub open: i64,
    pub overdue: i64,
    pub due_soon: i64,
    pub blocked: i64,
    /// Planned hours this week against capacity (Workload's numbers).
    pub week_hours: f64,
    pub capacity_hours: f64,
}

#[derive(Debug, Serialize)]
pub struct MyTeam {
    pub people: Vec<TeamPerson>,
    pub lead_projects: Vec<String>,
    pub reports: usize,
    /// Owners and admins follow everyone.
    pub everyone: bool,
    pub week_start: String,
}

/// The Monday of `today`'s week.
pub fn monday(today: chrono::NaiveDate) -> chrono::NaiveDate {
    use chrono::Datelike;
    today - chrono::Duration::days(today.weekday().num_days_from_monday() as i64)
}

pub fn my_team(c: &Connection, uid: &str, today: chrono::NaiveDate, scope: &Option<Vec<String>>) -> Result<MyTeam> {
    let ts = team_scope(c, uid)?;
    let soon = (today + chrono::Duration::days(7)).format("%Y-%m-%d").to_string();
    let today_s = today.format("%Y-%m-%d").to_string();
    let week = monday(today);
    let load = crate::features::schedule::query::workload(c, week, 1)?;
    let hours: BTreeMap<String, (f64, f64)> = load
        .people
        .iter()
        .filter_map(|p| {
            let id = p.id.clone()?;
            let h = p.weeks.first().map(|w| w.hours).unwrap_or(0.0);
            Some((id, (h, load.weeks.first().map(|w| w.capacity_hours).unwrap_or(0.0))))
        })
        .collect();
    let mut out = Vec::new();
    let mut stmt = c.prepare(
        "SELECT u.id, u.name, u.colour, u.job_title, u.team, u.manager_id
           FROM user u WHERE u.deleted_at IS NULL AND u.disabled = 0 ORDER BY lower(u.name)",
    )?;
    let people = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    let mut tasks = c.prepare(&format!(
        "SELECT t.project_id, coalesce(t.deadline, t.planned_end), t.blocked_reason IS NOT NULL
           FROM task t JOIN project p ON p.id = t.project_id
          WHERE t.assignee_id = ?1 AND t.deleted_at IS NULL AND p.deleted_at IS NULL AND {NOT_DONE}"
    ))?;
    for row in people {
        let (id, name, colour, job_title, team, manager_id) = row?;
        if !ts.people.contains(&id) {
            continue;
        }
        let (mut open, mut overdue, mut due_soon, mut blocked) = (0, 0, 0, 0);
        let rows = tasks.query_map([&id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, i64>(2)? != 0))
        })?;
        for t in rows {
            let (pid, due, is_blocked) = t?;
            if !roles::in_scope(scope, Some(&pid)) || !ts.follows(&pid, Some(&id)) {
                continue;
            }
            open += 1;
            if is_blocked {
                blocked += 1;
            }
            if let Some(d) = due.as_deref().map(|d| &d[..d.len().min(10)]) {
                if d < today_s.as_str() {
                    overdue += 1;
                } else if d <= soon.as_str() {
                    due_soon += 1;
                }
            }
        }
        let (week_hours, capacity_hours) = hours.get(&id).copied().unwrap_or((0.0, 0.0));
        out.push(TeamPerson {
            direct: manager_id.as_deref() == Some(uid),
            id,
            name,
            colour,
            job_title,
            team,
            manager_id,
            open,
            overdue,
            due_soon,
            blocked,
            week_hours,
            capacity_hours,
        });
    }
    Ok(MyTeam {
        people: out,
        lead_projects: ts.lead_projects.into_iter().collect(),
        reports: ts.reports.len(),
        everyone: ts.all,
        week_start: week.format("%Y-%m-%d").to_string(),
    })
}

// --- Follow-ups ---

#[derive(Debug, Serialize)]
pub struct FollowUp {
    pub task_id: String,
    pub key: String,
    pub title: String,
    pub project_id: String,
    pub project_key: String,
    pub assignee_id: Option<String>,
    pub assignee_name: Option<String>,
    pub due: Option<String>,
    /// Days past the due date (0 or less: not late yet).
    pub days_late: i64,
    pub blocked_reason: Option<String>,
    pub review_state: Option<String>,
    /// When it was last nudged, and by whom.
    pub last_nudged_at: Option<String>,
    pub last_nudged_by: Option<String>,
    /// overdue, due_soon or blocked: the group it shows in.
    pub group: &'static str,
}

/// The lead's "Due soon / overdue" panel: open tasks they follow that are
/// blocked, late, or due within `days`, blocked ones first, then the latest.
pub fn follow_ups(
    c: &Connection,
    uid: &str,
    today: chrono::NaiveDate,
    days: i64,
    scope: &Option<Vec<String>>,
) -> Result<Vec<FollowUp>> {
    let ts = team_scope(c, uid)?;
    let horizon = (today + chrono::Duration::days(days.clamp(0, 60))).format("%Y-%m-%d").to_string();
    let mut stmt = c.prepare(&format!(
        "SELECT t.id, p.key || '-' || t.number, t.title, t.project_id, p.key, t.assignee_id, u.name,
                substr(coalesce(t.deadline, t.planned_end), 1, 10), t.blocked_reason, t.review_state,
                (SELECT f.created_at FROM follow_up f WHERE f.task_id = t.id ORDER BY f.created_at DESC LIMIT 1),
                (SELECT b.name FROM follow_up f JOIN user b ON b.id = f.by_user WHERE f.task_id = t.id
                  ORDER BY f.created_at DESC LIMIT 1)
           FROM task t JOIN project p ON p.id = t.project_id LEFT JOIN user u ON u.id = t.assignee_id
          WHERE t.deleted_at IS NULL AND p.deleted_at IS NULL AND {NOT_DONE}
            AND (t.blocked_reason IS NOT NULL OR coalesce(t.deadline, t.planned_end) <= ?1)
          ORDER BY t.blocked_reason IS NULL, coalesce(t.deadline, t.planned_end), p.sort_key, t.number"
    ))?;
    let rows = stmt.query_map([&horizon], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, Option<String>>(8)?,
            r.get::<_, Option<String>>(9)?,
            r.get::<_, Option<String>>(10)?,
            r.get::<_, Option<String>>(11)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (task_id, key, title, project_id, project_key, assignee_id, assignee_name, due, blocked, review, at, by) =
            row?;
        if !roles::in_scope(scope, Some(&project_id)) || !ts.follows(&project_id, assignee_id.as_deref()) {
            continue;
        }
        let days_late = due
            .as_deref()
            .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
            .map(|d| (today - d).num_days())
            .unwrap_or(i64::MIN / 2);
        let group = if blocked.is_some() {
            "blocked"
        } else if days_late > 0 {
            "overdue"
        } else {
            "due_soon"
        };
        out.push(FollowUp {
            task_id,
            key,
            title,
            project_id,
            project_key,
            assignee_id,
            assignee_name,
            due,
            days_late: days_late.max(-10_000),
            blocked_reason: blocked,
            review_state: review,
            last_nudged_at: at,
            last_nudged_by: by,
            group,
        });
    }
    Ok(out)
}

// --- Team calendar ---

#[derive(Debug, Serialize)]
pub struct TeamCalendar {
    #[serde(flatten)]
    pub data: crate::features::schedule::query::CalendarData,
    /// The people the lead follows (everyone for owners and admins).
    pub team: Vec<String>,
    /// The asker may assign and move dates in these projects.
    pub lead_projects: Vec<String>,
    /// Open tasks with no assignee, any date, that can be dropped on a person.
    pub unassigned: Vec<crate::features::schedule::query::CalTask>,
}

pub fn team_calendar(
    c: &Connection,
    uid: &str,
    from: &str,
    to: &str,
    mine_only: bool,
    scope: &Option<Vec<String>>,
) -> Result<TeamCalendar> {
    let ts = team_scope(c, uid)?;
    let mut data = crate::features::schedule::query::calendar(c, from, to, None)?;
    data.tasks.retain(|t| {
        roles::in_scope(scope, Some(&t.project_id))
            && (!mine_only || ts.follows(&t.project_id, t.assignee_id.as_deref()))
    });
    data.projects.retain(|p| roles::in_scope(scope, Some(&p.id)));
    let mut stmt = c.prepare(&format!(
        "SELECT t.id, p.key || '-' || t.number, t.project_id, t.parent_id, t.title, t.status,
                t.planned_start, t.planned_end, t.deadline, t.completed_at, t.milestone
           FROM task t JOIN project p ON p.id = t.project_id
          WHERE t.assignee_id IS NULL AND t.deleted_at IS NULL AND p.deleted_at IS NULL AND {NOT_DONE}
          ORDER BY coalesce(t.deadline, t.planned_end) IS NULL, coalesce(t.deadline, t.planned_end), p.sort_key, t.number
          LIMIT 200"
    ))?;
    let unassigned = stmt
        .query_map([], |r| {
            Ok(crate::features::schedule::query::CalTask {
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
                assignee_id: None,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|t| roles::in_scope(scope, Some(&t.project_id)) && (!mine_only || ts.follows(&t.project_id, None)))
        .collect();
    let mut team: Vec<String> = ts.people.iter().cloned().collect();
    team.push(uid.to_string());
    Ok(TeamCalendar { data, team, lead_projects: ts.lead_projects.into_iter().collect(), unassigned })
}
