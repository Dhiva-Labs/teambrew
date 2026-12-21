//! The schedule slice's HTTP handlers, under /api/schedule/....
//!
//! Roles on a team server (docs/dev/SLICES.md, rule 5): the server's guard
//! checks the project a path names (`/projects/{id}`, `/tasks/{id}`, a
//! dependency or baseline), keeps holidays and the working week to admins
//! and `portfolio` and `workload` from guests. Here, a new link checks both
//! of its tasks, and answers that follow links into other projects
//! (`timeline`, `task_links`, `calendar`, the previews and the moved lists)
//! leave out, for a guest, every task of a project they may not see.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::engine::{self, parse};
use super::{query, service};
use crate::api::App;
use crate::api::actor::CurrentActor;
use crate::api::handlers::{ApiError, ApiResult, command, project_id, read, task_id, to_json};
use crate::error::invalid;

fn today() -> chrono::NaiveDate {
    chrono::Local::now().date_naive()
}

fn date_param(v: Option<&str>, name: &str) -> Result<Option<chrono::NaiveDate>, ApiError> {
    match v {
        None | Some("") => Ok(None),
        Some(s) => parse(s).map(Some).ok_or_else(|| ApiError(invalid(format!("{name} must be a date, YYYY-MM-DD")))),
    }
}

/// What a guest may see of answers that follow links into other projects
/// (the server slice's role rules): the projects they reach. None for
/// everyone else, whose answers are left whole.
struct Seen {
    within: Option<Vec<String>>,
}

impl Seen {
    fn of(c: &rusqlite::Connection, actor: &crate::service::Actor) -> crate::Result<Seen> {
        Ok(Seen { within: crate::features::server::roles::scope_for(c, actor)? })
    }

    fn project(&self, id: &str) -> bool {
        crate::features::server::roles::in_scope(&self.within, Some(id))
    }

    fn task(&self, c: &rusqlite::Connection, id: &str) -> bool {
        self.within.is_none()
            || rusqlite::OptionalExtension::optional(c.query_row(
                "SELECT project_id FROM task WHERE id = ?1",
                [id],
                |r| r.get::<_, String>(0),
            ))
            .ok()
            .flatten()
            .is_some_and(|p| self.project(&p))
    }

    fn link(&self, c: &rusqlite::Connection, d: &query::DepView) -> bool {
        self.within.is_none() || (self.task(c, &d.predecessor_id) && self.task(c, &d.successor_id))
    }
}

pub async fn timeline(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
) -> ApiResult {
    let id = project_id(&app, id).await?;
    to_json(
        read(&app, move |c| {
            let seen = Seen::of(c, &actor)?;
            let mut t = query::timeline(c, &id)?;
            t.dependencies.retain(|d| seen.link(c, d));
            Ok(t)
        })
        .await?,
    )
}

pub async fn task_links(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    to_json(
        read(&app, move |c| {
            let seen = Seen::of(c, &actor)?;
            let mut l = query::task_links(c, &id)?;
            l.predecessors.retain(|d| seen.link(c, d));
            l.successors.retain(|d| seen.link(c, d));
            Ok(l)
        })
        .await?,
    )
}

pub async fn set_dates(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(patch): Json<Map<String, Value>>,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    let mut out = command(&app, &actor, &headers, move |w| service::set_dates(w, &id, &patch)).await?;
    out.moved = read(&app, move |c| {
        let seen = Seen::of(c, &actor)?;
        Ok(out.moved.into_iter().filter(|m| seen.task(c, &m.id)).collect())
    })
    .await?;
    to_json(out)
}

/// What a drag would move, before the drop: read-only.
pub async fn preview_dates(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    Json(patch): Json<Map<String, Value>>,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    to_json(
        read(&app, move |c| {
            let seen = Seen::of(c, &actor)?;
            let mut p = query::preview_dates(c, &id, &patch)?;
            p.moved.retain(|m| seen.task(c, &m.id));
            Ok(p)
        })
        .await?,
    )
}

pub async fn push_after(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    to_json(command(&app, &actor, &headers, move |w| service::push_after(w, &id)).await?)
}

pub async fn shift_preview(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    Json(input): Json<service::ShiftInput>,
) -> ApiResult {
    let id = project_id(&app, id).await?;
    to_json(
        read(&app, move |c| {
            let seen = Seen::of(c, &actor)?;
            let mut p = query::plan_shift(c, &id, &input)?;
            p.moved.retain(|m| seen.task(c, &m.id));
            Ok(p)
        })
        .await?,
    )
}

pub async fn shift(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<service::ShiftInput>,
) -> ApiResult {
    let id = project_id(&app, id).await?;
    let mut out = command(&app, &actor, &headers, move |w| service::shift(w, &id, &input)).await?;
    out.moved = read(&app, move |c| {
        let seen = Seen::of(c, &actor)?;
        Ok(out.moved.into_iter().filter(|m| seen.task(c, &m.id)).collect())
    })
    .await?;
    to_json(out)
}

pub async fn add_dependency(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(mut input): Json<service::NewDependency>,
) -> ApiResult {
    input.predecessor_id = task_id(&app, input.predecessor_id).await?;
    input.successor_id = task_id(&app, input.successor_id).await?;
    // A link moves its successor: editor there, and the predecessor must be
    // a task the person may see (the server slice's role rules).
    let (a, p, s) = (actor.clone(), input.predecessor_id.clone(), input.successor_id.clone());
    read(&app, move |c| {
        use crate::features::server::roles::{ProjectRole, check_task};
        check_task(c, &a, &s, ProjectRole::Editor)?;
        check_task(c, &a, &p, ProjectRole::Viewer)
    })
    .await?;
    to_json(command(&app, &actor, &headers, move |w| service::add_dependency(w, &input)).await?)
}

pub async fn update_dependency(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(patch): Json<Map<String, Value>>,
) -> ApiResult {
    to_json(command(&app, &actor, &headers, move |w| service::update_dependency(w, &id, &patch)).await?)
}

pub async fn remove_dependency(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| service::remove_dependency(w, &id)).await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn list_baselines(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    let id = project_id(&app, id).await?;
    to_json(read(&app, move |c| query::baselines(c, &id)).await?)
}

pub async fn take_baseline(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<service::NewBaseline>,
) -> ApiResult {
    let pid = project_id(&app, id).await?;
    let pid2 = pid.clone();
    let bid = command(&app, &actor, &headers, move |w| service::take_baseline(w, &pid2, &input)).await?;
    let all = read(&app, move |c| query::baselines(c, &pid)).await?;
    to_json(all.into_iter().find(|b| b.id == bid))
}

#[derive(Deserialize)]
pub struct Rename {
    name: String,
}

pub async fn rename_baseline(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(b): Json<Rename>,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| service::rename_baseline(w, &id, &b.name)).await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn remove_baseline(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| service::remove_baseline(w, &id)).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct SlipQuery {
    baseline: Option<String>,
}

pub async fn slippage(State(app): State<Arc<App>>, Path(id): Path<String>, Query(q): Query<SlipQuery>) -> ApiResult {
    let id = project_id(&app, id).await?;
    to_json(read(&app, move |c| query::slippage(c, &id, q.baseline.as_deref())).await?)
}

#[derive(Deserialize)]
pub struct CalQuery {
    from: String,
    to: String,
    project: Option<String>,
}

pub async fn calendar(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(q): Query<CalQuery>,
) -> ApiResult {
    let (Some(from), Some(to)) = (date_param(Some(&q.from), "from")?, date_param(Some(&q.to), "to")?) else {
        return Err(ApiError(invalid("from and to are dates, YYYY-MM-DD")));
    };
    if to < from || (to - from).num_days() > 400 {
        return Err(ApiError(invalid("Ask for at most 400 days, from before to")));
    }
    let (from, to) = (engine::fmt(from), engine::fmt(to));
    to_json(
        read(&app, move |c| {
            let seen = Seen::of(c, &actor)?;
            if let Some(p) = q.project.as_deref().filter(|p| !p.is_empty()) {
                // A project the person may not see answers as one that does
                // not exist.
                let found = crate::service::query::project(c, p)?;
                if !seen.project(&found.id) {
                    return Err(crate::error::Error::NotFound("project"));
                }
            }
            let mut cal = query::calendar(c, &from, &to, q.project.as_deref())?;
            cal.tasks.retain(|t| seen.project(&t.project_id));
            cal.projects.retain(|p| seen.project(&p.id));
            Ok(cal)
        })
        .await?,
    )
}

#[derive(Deserialize)]
pub struct TodayQuery {
    today: Option<String>,
}

pub async fn portfolio(State(app): State<Arc<App>>, Query(q): Query<TodayQuery>) -> ApiResult {
    let today = date_param(q.today.as_deref(), "today")?.unwrap_or_else(today);
    to_json(read(&app, move |c| query::portfolio(c, today)).await?)
}

#[derive(Deserialize)]
pub struct WorkloadQuery {
    from: Option<String>,
    weeks: Option<i64>,
}

pub async fn workload(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(q): Query<WorkloadQuery>,
) -> ApiResult {
    let from = date_param(q.from.as_deref(), "from")?.unwrap_or_else(today);
    let weeks = q.weeks.unwrap_or(6);
    if !(1..=26).contains(&weeks) {
        return Err(ApiError(invalid("weeks is 1 to 26")));
    }
    to_json(
        read(&app, move |c| {
            let mut w = query::workload(c, from, weeks)?;
            use crate::features::server::roles::{Area, actor_reach_in};
            let reach = actor_reach_in(c, actor.user_id.as_deref(), Area::Workload)?;
            query::narrow_workload(c, &mut w, &reach)?;
            Ok(w)
        })
        .await?,
    )
}

pub async fn work_week(State(app): State<Arc<App>>) -> ApiResult {
    to_json(read(&app, query::work_week).await?)
}

pub async fn add_holiday(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(input): Json<service::NewHoliday>,
) -> ApiResult {
    let id = command(&app, &actor, &headers, move |w| service::add_holiday(w, &input)).await?;
    let all = read(&app, query::holidays).await?;
    to_json(all.into_iter().find(|h| h.id == id))
}

pub async fn update_holiday(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(patch): Json<Map<String, Value>>,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| service::update_holiday(w, &id, &patch)).await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn remove_holiday(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| service::remove_holiday(w, &id)).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct WorkingDays {
    days: Vec<i64>,
}

pub async fn set_working_days(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<WorkingDays>,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| service::set_working_days(w, &b.days)).await?;
    to_json(read(&app, query::work_week).await?)
}
