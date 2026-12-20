//! Routes for team roles and a lead's view (docs/dev/PLAN-reports-roles.md).
//! Writes run one service command as the request's `CurrentActor`; reads
//! keep to the projects the actor may see.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::lead_query as q;
use super::service::lead;
use crate::api::App;
use crate::api::actor::CurrentActor;
use crate::api::handlers::{ApiError, ApiResult, command, read, task_id, to_json};
use crate::error::{Error, invalid};
use crate::features::server::roles;

fn me(actor: &crate::service::Actor) -> Result<String, ApiError> {
    actor.user_id.clone().ok_or_else(|| ApiError(Error::Refused("Set up the workspace first.".into())))
}

async fn scope(app: &Arc<App>, actor: &crate::service::Actor) -> Result<Option<Vec<String>>, ApiError> {
    let a = actor.clone();
    read(app, move |c| roles::scope_for(c, &a)).await
}

/// Today where the asker is: their own zone, else the workspace's.
async fn today(app: &Arc<App>, actor: &crate::service::Actor) -> Result<chrono::NaiveDate, ApiError> {
    let uid = actor.user_id.clone();
    read(app, move |c| {
        let ws: Option<String> = crate::service::query::workspace(c)?.map(|w| w.timezone);
        let mine: Option<String> = match uid {
            Some(u) => rusqlite::OptionalExtension::optional(c.query_row(
                "SELECT timezone FROM user WHERE id = ?1",
                [u],
                |r| r.get::<_, Option<String>>(0),
            ))?
            .flatten(),
            None => None,
        };
        let tz = crate::features::release_ops::when::person_zone(mine.as_deref(), ws.as_deref());
        Ok(chrono::Utc::now().with_timezone(&tz).date_naive())
    })
    .await
}

// --- Members ---

pub async fn list_members(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
) -> ApiResult {
    let asker = actor.user_id.clone();
    to_json(read(&app, move |c| q::members(c, &id, asker.as_deref())).await?)
}

#[derive(Deserialize)]
pub struct MemberBody {
    /// lead, editor, commenter or viewer; null takes them off the project.
    #[serde(default)]
    role: Option<String>,
}

pub async fn set_member(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path((id, user_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(b): Json<MemberBody>,
) -> ApiResult {
    let pid = id.clone();
    command(&app, &actor, &headers, move |w| lead::set_member(w, &pid, &user_id, b.role.as_deref())).await?;
    let asker = actor.user_id.clone();
    to_json(read(&app, move |c| q::members(c, &id, asker.as_deref())).await?)
}

// --- Permissions ---

pub async fn get_permissions(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let asker = actor.user_id.clone();
    to_json(read(&app, move |c| q::permissions(c, asker.as_deref())).await?)
}

pub async fn set_permissions(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(patch): Json<Map<String, Value>>,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| lead::set_permissions(w, &patch)).await?;
    let asker = actor.user_id.clone();
    to_json(read(&app, move |c| q::permissions(c, asker.as_deref())).await?)
}

// --- Requests ---

pub async fn list_requests(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let uid = me(&actor)?;
    let within = scope(&app, &actor).await?;
    to_json(read(&app, move |c| q::requests(c, &uid, &within)).await?)
}

pub async fn ask(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<lead::NewRequest>,
) -> ApiResult {
    let id = command(&app, &actor, &headers, move |w| lead::ask(w, &b)).await?;
    Ok(Json(json!({ "id": id })))
}

#[derive(Deserialize)]
pub struct DecideBody {
    approve: bool,
}

pub async fn decide(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(b): Json<DecideBody>,
) -> ApiResult {
    // A request in a project the asker may not see answers as not found.
    let within = scope(&app, &actor).await?;
    let rid = id.clone();
    let pid: Option<String> = read(&app, move |c| {
        Ok(rusqlite::OptionalExtension::optional(c.query_row(
            "SELECT project_id FROM access_request WHERE id = ?1",
            [rid],
            |r| r.get::<_, String>(0),
        ))?)
    })
    .await?;
    match pid {
        Some(p) if roles::in_scope(&within, Some(&p)) => {}
        _ => return Err(ApiError(Error::NotFound("request"))),
    }
    command(&app, &actor, &headers, move |w| lead::decide(w, &id, b.approve)).await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn withdraw(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| lead::withdraw(w, &id)).await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn task_requests(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    let id = task_id(&app, id).await?;
    to_json(read(&app, move |c| q::task_requests(c, &id)).await?)
}

// --- Nudges ---

#[derive(Deserialize)]
pub struct NudgeBody {
    #[serde(default)]
    note: Option<String>,
}

pub async fn nudge(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(b): Json<NudgeBody>,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    let note = b.note;
    let fid = command(&app, &actor, &headers, move |w| lead::nudge(w, &id, note.as_deref())).await?;
    Ok(Json(json!({ "id": fid })))
}

// --- My team, follow-ups, team calendar ---

pub async fn my_team(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let uid = me(&actor)?;
    let within = scope(&app, &actor).await?;
    let day = today(&app, &actor).await?;
    to_json(read(&app, move |c| q::my_team(c, &uid, day, &within)).await?)
}

#[derive(Deserialize)]
pub struct FollowUpQuery {
    #[serde(default)]
    days: Option<i64>,
}

pub async fn follow_ups(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(f): Query<FollowUpQuery>,
) -> ApiResult {
    let uid = me(&actor)?;
    let within = scope(&app, &actor).await?;
    let day = today(&app, &actor).await?;
    to_json(read(&app, move |c| q::follow_ups(c, &uid, day, f.days.unwrap_or(7), &within)).await?)
}

#[derive(Deserialize)]
pub struct CalendarQuery {
    from: String,
    to: String,
    /// "team" (the default) for the people the lead follows; "all" for
    /// everyone they may see.
    #[serde(default)]
    filter: Option<String>,
}

pub async fn calendar(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(f): Query<CalendarQuery>,
) -> ApiResult {
    let uid = me(&actor)?;
    let ok = |s: &str| crate::clock::is_date(s);
    if !ok(&f.from) || !ok(&f.to) || f.to < f.from {
        return Err(ApiError(invalid("from and to are dates, YYYY-MM-DD, from before to")));
    }
    let span = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok();
    if let (Some(a), Some(b)) = (span(&f.from), span(&f.to))
        && (b - a).num_days() > 400
    {
        return Err(ApiError(invalid("Ask for at most 400 days")));
    }
    let within = scope(&app, &actor).await?;
    let mine = f.filter.as_deref() != Some("all");
    to_json(read(&app, move |c| q::team_calendar(c, &uid, &f.from, &f.to, mine, &within)).await?)
}
