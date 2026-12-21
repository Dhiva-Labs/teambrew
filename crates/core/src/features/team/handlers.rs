//! The team slice's route handlers. Writes run one service command through
//! `api::handlers::command` as the request's `CurrentActor`.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::query::{self, AuditFilter};
use super::service::{board, comments, notify, people};
use crate::api::App;
use crate::api::actor::CurrentActor;
use crate::api::handlers::{ApiError, ApiResult, blocking, command, read, service, task_id, to_json};
use crate::error::{Error, invalid};
use crate::features::server::roles::{Area, Reach};

fn me(actor: &crate::service::Actor) -> Result<String, ApiError> {
    actor.user_id.clone().ok_or_else(|| ApiError(Error::Refused("Set up the workspace first.".into())))
}

/// The projects the actor may see (the server slice's role rules): None
/// for every project; a guest's own projects otherwise.
async fn scope(app: &Arc<App>, actor: &crate::service::Actor) -> Result<Option<Vec<String>>, ApiError> {
    let a = actor.clone();
    read(app, move |c| crate::features::server::roles::scope_for(c, &a)).await
}

/// What of the log the actor reads: their projects, and the account and
/// token events only when they are an owner or admin.
async fn log_limits(app: &Arc<App>, actor: &crate::service::Actor, f: &mut AuditFilter) -> Result<(), ApiError> {
    use crate::features::server::roles::{self, WsRole};
    f.within = scope(app, actor).await?;
    let a = actor.clone();
    let (admin, reach) = read(app, move |c| {
        let admin = a.user_id.is_none() || roles::principal_for(c, &a)?.is_some_and(|p| p.role >= WsRole::Admin);
        Ok((admin, roles::actor_reach_in(c, a.user_id.as_deref(), Area::Audit)?))
    })
    .await?;
    if !admin {
        f.hide_types = query::ACCESS_TYPES.iter().map(|s| s.to_string()).collect();
    }
    if let roles::Reach::Some { projects, people } = reach {
        f.reach = Some((projects.into_iter().collect(), people.into_iter().collect()));
    }
    Ok(())
}

/// What of the log the actor's own "What they can see" takes in, as
/// [`log_limits`] narrows it.
async fn audit_reach(app: &Arc<App>, actor: &crate::service::Actor) -> Result<Reach, ApiError> {
    let a = actor.clone();
    read(app, move |c| crate::features::server::roles::actor_reach_in(c, a.user_id.as_deref(), Area::Audit)).await
}

#[derive(Deserialize)]
pub struct Deleted {
    #[serde(default)]
    deleted: Option<String>,
}

pub async fn list_people(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(q): Query<Deleted>,
) -> ApiResult {
    let all = matches!(q.deleted.as_deref(), Some("1") | Some("true"));
    let mut people = read(&app, move |c| query::people(c, all)).await?;
    // A guest sees who is in the workspace by name, but not their email
    // addresses (a client, say; plan, section 8).
    if scope(&app, &actor).await?.is_some() {
        for p in people.iter_mut().filter(|p| actor.user_id.as_deref() != Some(p.id.as_str())) {
            p.email = None;
            p.visibility = None;
            p.can_see = String::new();
        }
    }
    to_json(people)
}

async fn person(app: &Arc<App>, id: String) -> ApiResult {
    let all = read(app, |c| query::people(c, true)).await?;
    to_json(all.into_iter().find(|p| p.id == id).ok_or(ApiError(Error::NotFound("person")))?)
}

pub async fn create_person(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<people::NewPerson>,
) -> ApiResult {
    let id = command(&app, &actor, &headers, move |w| people::create(w, &b)).await?;
    person(&app, id).await
}

pub async fn update_person(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(patch): Json<Map<String, Value>>,
) -> ApiResult {
    let id2 = id.clone();
    command(&app, &actor, &headers, move |w| people::update(w, &id2, &patch)).await?;
    person(&app, id).await
}

pub async fn delete_person(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let id2 = id.clone();
    command(&app, &actor, &headers, move |w| people::set_deleted(w, &id2, true)).await?;
    person(&app, id).await
}

pub async fn restore_person(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let id2 = id.clone();
    command(&app, &actor, &headers, move |w| people::set_deleted(w, &id2, false)).await?;
    person(&app, id).await
}

pub async fn my_work(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let uid = me(&actor)?;
    let within = scope(&app, &actor).await?;
    let mut tasks = read(&app, move |c| query::my_work(c, &uid)).await?;
    tasks.retain(|t| crate::features::server::roles::in_scope(&within, Some(&t.project_id)));
    to_json(tasks)
}

#[derive(Deserialize)]
pub struct PlaceBody {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    after: Option<String>,
    #[serde(default)]
    before: Option<String>,
}

pub async fn place_task(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(b): Json<PlaceBody>,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    let id2 = id.clone();
    command(&app, &actor, &headers, move |w| {
        board::place(w, &id2, b.status.as_deref(), b.after.as_deref(), b.before.as_deref())
    })
    .await?;
    to_json(read(&app, move |c| crate::service::query::task(c, &id)).await?)
}

#[derive(Deserialize)]
pub struct WatchBody {
    /// Who; the person asking when left out.
    #[serde(default)]
    user_id: Option<String>,
    watching: bool,
}

pub async fn set_watching(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(b): Json<WatchBody>,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    let who = match b.user_id {
        Some(u) => u,
        None => me(&actor)?,
    };
    let id2 = id.clone();
    command(&app, &actor, &headers, move |w| board::set_watching(w, &id2, &who, b.watching)).await?;
    to_json(read(&app, move |c| crate::service::query::task(c, &id)).await?)
}

pub async fn list_comments(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    let id = task_id(&app, id).await?;
    to_json(read(&app, move |c| query::comments(c, &id)).await?)
}

#[derive(Deserialize)]
pub struct CommentBody {
    body: String,
}

pub async fn add_comment(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(b): Json<CommentBody>,
) -> ApiResult {
    let tid = task_id(&app, id).await?;
    let tid2 = tid.clone();
    let cid = command(&app, &actor, &headers, move |w| comments::add(w, &tid2, &b.body)).await?;
    let all = read(&app, move |c| query::comments(c, &tid)).await?;
    to_json(all.into_iter().find(|c| c.id == cid))
}

pub async fn edit_comment(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(b): Json<CommentBody>,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| comments::edit(w, &id, &b.body)).await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn delete_comment(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| comments::delete(w, &id)).await?;
    Ok(Json(json!({ "ok": true })))
}

/// Brings notifications up to date with the log before a read.
async fn catch_up(app: &Arc<App>) -> Result<(), ApiError> {
    let svc = service(app)?;
    blocking(move || notify::process(svc.store())).await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct NotifQuery {
    #[serde(default)]
    unread: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

pub async fn list_notifications(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(q): Query<NotifQuery>,
) -> ApiResult {
    let uid = me(&actor)?;
    catch_up(&app).await?;
    let unread = matches!(q.unread.as_deref(), Some("1") | Some("true"));
    to_json(read(&app, move |c| query::notifications(c, &uid, unread, q.limit.unwrap_or(50))).await?)
}

pub async fn notification_count(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let uid = me(&actor)?;
    catch_up(&app).await?;
    let n = read(&app, move |c| query::unread_count(c, &uid)).await?;
    Ok(Json(json!({ "unread": n })))
}

#[derive(Deserialize)]
pub struct ReadBody {
    #[serde(default)]
    ids: Option<Vec<String>>,
    #[serde(default)]
    all: bool,
}

pub async fn mark_read(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(b): Json<ReadBody>,
) -> ApiResult {
    let uid = me(&actor)?;
    if !b.all && b.ids.is_none() {
        return Err(ApiError(invalid("Say which notifications: ids, or all")));
    }
    let svc = service(&app)?;
    let ids = if b.all { None } else { b.ids };
    let n = blocking(move || notify::mark_read(svc.store(), &uid, ids.as_deref())).await?;
    Ok(Json(json!({ "marked": n })))
}

pub async fn get_settings(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let uid = me(&actor)?;
    to_json(read(&app, move |c| query::settings(c, &uid)).await?)
}

#[derive(Deserialize)]
pub struct SettingBody {
    kind: String,
    enabled: bool,
}

pub async fn put_settings(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(b): Json<SettingBody>,
) -> ApiResult {
    let uid = me(&actor)?;
    if !notify::is_kind(&b.kind) {
        return Err(ApiError(invalid("Unknown notification kind")));
    }
    let svc = service(&app)?;
    let uid2 = uid.clone();
    blocking(move || notify::set_enabled(svc.store(), &uid2, &b.kind, b.enabled)).await?;
    to_json(read(&app, move |c| query::settings(c, &uid)).await?)
}

pub async fn audit(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(mut f): Query<AuditFilter>,
) -> ApiResult {
    log_limits(&app, &actor, &mut f).await?;
    to_json(read(&app, move |c| query::audit(c, &f)).await?)
}

#[derive(Deserialize)]
pub struct BatchQuery {
    /// Batch ids, separated by commas.
    #[serde(default)]
    ids: String,
}

/// GET /api/events/batches?ids=a,b: what else each batch changed.
pub async fn batches(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(q): Query<BatchQuery>,
) -> ApiResult {
    let within = scope(&app, &actor).await?;
    let ids: Vec<String> = q
        .ids
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .take(query::MAX_BATCHES)
        .map(str::to_string)
        .collect();
    let reach = audit_reach(&app, &actor).await?;
    let mut out = read(&app, move |c| query::batches(c, &ids)).await?;
    if let Reach::Some { projects, people } = &reach {
        // Someone whose audit log is narrowed learns only what the batch did
        // within it.
        for b in out.values_mut() {
            b.events.retain(|e| {
                e.event.project_id.as_deref().is_some_and(|p| projects.contains(p))
                    || e.event.actor_id.as_deref().is_some_and(|a| people.contains(a))
            });
            b.total = b.events.len() as i64;
        }
        out.retain(|_, b| b.total > 1);
    }
    if within.is_some() {
        // A guest learns only what the batch did in their own projects.
        for b in out.values_mut() {
            b.events.retain(|e| crate::features::server::roles::in_scope(&within, e.event.project_id.as_deref()));
            b.total = b.events.len() as i64;
        }
        out.retain(|_, b| b.total > 1);
    }
    to_json(out)
}

#[derive(Deserialize)]
pub struct DaysQuery {
    /// The viewer's timezone (IANA name); the days are theirs.
    #[serde(default)]
    tz: Option<String>,
    #[serde(flatten)]
    filter: AuditFilter,
}

/// GET /api/events/days: events per day for the audit timeline, with the
/// same filters and limits as the log. With no From: the last 90 days.
pub async fn days(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(mut q): Query<DaysQuery>,
) -> ApiResult {
    log_limits(&app, &actor, &mut q.filter).await?;
    let tz: chrono_tz::Tz = match q.tz.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => s.parse().map_err(|_| ApiError(invalid("tz must be a timezone name, such as Europe/London")))?,
        None => chrono_tz::UTC,
    };
    if q.filter.from.as_deref().is_none_or(str::is_empty) {
        let start = chrono::Utc::now() - chrono::Duration::days(90);
        q.filter.from = Some(start.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
    to_json(read(&app, move |c| query::days(c, &q.filter, tz)).await?)
}

#[derive(Deserialize)]
pub struct ExportQuery {
    #[serde(default)]
    format: Option<String>,
    #[serde(flatten)]
    filter: AuditFilter,
}

/// The log as a download: CSV, or JSON lines.
pub async fn export(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(mut q): Query<ExportQuery>,
) -> Result<Response, ApiError> {
    log_limits(&app, &actor, &mut q.filter).await?;
    let csv = q.format.as_deref() != Some("jsonl");
    let rows = read(&app, move |c| query::export_rows(c, &q.filter)).await?;
    let body = if csv { query::to_csv(&rows) } else { query::to_json_lines(&rows).map_err(ApiError)? };
    let day = chrono::Utc::now().format("%Y%m%d");
    let (ct, ext) = if csv { ("text/csv; charset=utf-8", "csv") } else { ("application/x-ndjson", "jsonl") };
    let mut res = body.into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"teambrew-log-{day}.{ext}\"")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(res)
}

#[derive(Deserialize)]
pub struct RevertBody {
    #[serde(default)]
    batch: bool,
    #[serde(default)]
    confirm: bool,
}

/// POST /api/events/{event_id}/revert (contract, docs/dev/SLICES.md).
pub async fn revert_event(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(event_id): Path<String>,
    headers: HeaderMap,
    Json(b): Json<RevertBody>,
) -> ApiResult {
    // A revert can reach into several projects (a batch with a dependency
    // push, a task moved between projects): editor in each, and admin for
    // anything of no project.
    let (a, e) = (actor.clone(), event_id.clone());
    read(&app, move |c| may_revert(c, &a, &e, b.batch)).await?;
    let out = command(&app, &actor, &headers, move |w| super::revert(w, &event_id, b.batch, b.confirm)).await?;
    to_json(out)
}

/// Every project a revert of `event_id` (or of its whole batch) touches:
/// each event's own project, the project a task is in now, and any project
/// a change names (a move's from and to).
fn may_revert(
    c: &rusqlite::Connection,
    actor: &crate::service::Actor,
    event_id: &str,
    batch: bool,
) -> crate::Result<()> {
    use crate::features::server::roles::{ProjectRole, WsRole, check_project, check_workspace};
    let seq = event_id.parse::<i64>().ok();
    if batch
        && let Some(batch_id) = rusqlite::OptionalExtension::optional(c.query_row(
            "SELECT batch_id FROM activity_event WHERE id = ?1 OR (?2 IS NOT NULL AND seq = ?2)",
            rusqlite::params![event_id, seq],
            |r| r.get::<_, Option<String>>(0),
        ))?
        .flatten()
        && crate::features::merge_import::service::is_import_batch(c, &batch_id)?
    {
        check_workspace(c, actor, WsRole::Admin)?;
    }
    let sql = if batch {
        "SELECT b.project_id, b.entity_type, b.entity_id, b.changes FROM activity_event e
           JOIN activity_event b ON b.batch_id = e.batch_id
          WHERE e.id = ?1 OR (?2 IS NOT NULL AND e.seq = ?2)"
    } else {
        "SELECT project_id, entity_type, entity_id, changes FROM activity_event
          WHERE id = ?1 OR (?2 IS NOT NULL AND seq = ?2)"
    };
    let mut st = c.prepare(sql)?;
    let rows = st
        .query_map(rusqlite::params![event_id, seq], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut projects = std::collections::BTreeSet::new();
    let mut no_project = false;
    // Undoing an assignment, a move or a review is the same sensitive
    // action as making it (features/server/roles.rs, Action).
    let mut assigns = std::collections::BTreeSet::new();
    let mut moves = std::collections::BTreeSet::new();
    let mut reviews = std::collections::BTreeSet::new();
    for (pid, kind, entity, changes) in rows {
        match pid {
            Some(p) => {
                projects.insert(p);
            }
            None => no_project = true,
        }
        if kind == "task"
            && let Some(now) = rusqlite::OptionalExtension::optional(c.query_row(
                "SELECT project_id FROM task WHERE id = ?1",
                [&entity],
                |r| r.get::<_, String>(0),
            ))?
        {
            projects.insert(now);
        }
        let changes: Vec<Value> = serde_json::from_str(&changes).unwrap_or_default();
        for ch in changes.iter().filter(|ch| ch["field"] == "project_id") {
            for v in [&ch["old"], &ch["new"]] {
                if let Some(p) = v.as_str() {
                    projects.insert(p.to_string());
                    if kind == "task" {
                        moves.insert(p.to_string());
                    }
                }
            }
        }
        if kind == "task"
            && let Some(now) = rusqlite::OptionalExtension::optional(c.query_row(
                "SELECT project_id FROM task WHERE id = ?1",
                [&entity],
                |r| r.get::<_, String>(0),
            ))?
        {
            if changes.iter().any(|ch| ch["field"] == "assignee_id") {
                assigns.insert(now.clone());
            }
            if changes.iter().any(|ch| ch["field"] == "review_state") {
                reviews.insert(now);
            }
        }
    }
    if no_project {
        check_workspace(c, actor, WsRole::Admin)?;
    }
    for p in projects {
        check_project(c, actor, &p, ProjectRole::Editor)?;
    }
    use crate::features::server::roles::{Action, check_action};
    let me = actor.user_id.as_deref();
    for p in &assigns {
        check_action(c, me, Action::Assign, Some(p))?;
    }
    for p in &moves {
        check_action(c, me, Action::MoveTask, Some(p))?;
    }
    for p in &reviews {
        check_project(c, actor, p, ProjectRole::Lead)?;
    }
    Ok(())
}
