//! The schedule slice's HTTP handlers, under /api/schedule/....
//!
//! For the server slice's role checks (docs/dev/SLICES.md, rule 5): the
//! writing handlers take `CurrentActor`; the reads do not yet, and several
//! answer with other projects' tasks. On a server these need filtering by
//! membership as well: `portfolio` and `workload` (every project),
//! `calendar` without `?project`, `preview_dates` and `shift_preview`
//! (their moved lists follow links into other projects), and `task_links`
//! and `timeline` (keys and titles of linked tasks in other projects).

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

pub async fn timeline(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    let id = project_id(&app, id).await?;
    to_json(read(&app, move |c| query::timeline(c, &id)).await?)
}

pub async fn task_links(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    let id = task_id(&app, id).await?;
    to_json(read(&app, move |c| query::task_links(c, &id)).await?)
}

pub async fn set_dates(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(patch): Json<Map<String, Value>>,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    to_json(command(&app, &actor, &headers, move |w| service::set_dates(w, &id, &patch)).await?)
}

/// What a drag would move, before the drop: read-only.
pub async fn preview_dates(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Json(patch): Json<Map<String, Value>>,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    to_json(read(&app, move |c| query::preview_dates(c, &id, &patch)).await?)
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
    Path(id): Path<String>,
    Json(input): Json<service::ShiftInput>,
) -> ApiResult {
    let id = project_id(&app, id).await?;
    to_json(read(&app, move |c| query::plan_shift(c, &id, &input)).await?)
}

pub async fn shift(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(input): Json<service::ShiftInput>,
) -> ApiResult {
    let id = project_id(&app, id).await?;
    to_json(command(&app, &actor, &headers, move |w| service::shift(w, &id, &input)).await?)
}

pub async fn add_dependency(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(mut input): Json<service::NewDependency>,
) -> ApiResult {
    input.predecessor_id = task_id(&app, input.predecessor_id).await?;
    input.successor_id = task_id(&app, input.successor_id).await?;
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

pub async fn calendar(State(app): State<Arc<App>>, Query(q): Query<CalQuery>) -> ApiResult {
    let (Some(from), Some(to)) = (date_param(Some(&q.from), "from")?, date_param(Some(&q.to), "to")?) else {
        return Err(ApiError(invalid("from and to are dates, YYYY-MM-DD")));
    };
    if to < from || (to - from).num_days() > 400 {
        return Err(ApiError(invalid("Ask for at most 400 days, from before to")));
    }
    let (from, to) = (engine::fmt(from), engine::fmt(to));
    to_json(read(&app, move |c| query::calendar(c, &from, &to, q.project.as_deref())).await?)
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

pub async fn workload(State(app): State<Arc<App>>, Query(q): Query<WorkloadQuery>) -> ApiResult {
    let from = date_param(q.from.as_deref(), "from")?.unwrap_or_else(today);
    let weeks = q.weeks.unwrap_or(6);
    if !(1..=26).contains(&weeks) {
        return Err(ApiError(invalid("weeks is 1 to 26")));
    }
    to_json(read(&app, move |c| query::workload(c, from, weeks)).await?)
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
