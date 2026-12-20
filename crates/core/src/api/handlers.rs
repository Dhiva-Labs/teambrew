//! Route handlers. Each write runs one service command on a blocking
//! thread; each read runs on the read pool.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::actor::CurrentActor;
use super::{App, Mode};
use crate::db::migrate;
use crate::error::Error;
use crate::ops::{self, restore, upgrade};
use crate::service::label::{self, NewLabel};
use crate::service::project::{self, NewProject};
use crate::service::setup::{self, SetupInput};
use crate::service::task::{self, NewTask};
use crate::service::{Actor, Service, Via, query};

pub struct ApiError(pub Error);

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        ApiError(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, msg) = match &self.0 {
            Error::Invalid(m) => (StatusCode::BAD_REQUEST, m.clone()),
            Error::NotFound(what) => (StatusCode::NOT_FOUND, format!("That {what} was not found.")),
            Error::Conflict(m) | Error::Refused(m) => (StatusCode::CONFLICT, m.clone()),
            Error::Forbidden(m) => (StatusCode::FORBIDDEN, m.clone()),
            other => {
                eprintln!("crewline: error: {other}");
                (StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong; the change was not saved.".into())
            }
        };
        (status, Json(json!({ "error": msg }))).into_response()
    }
}

pub type ApiResult<T = Json<Value>> = Result<T, ApiError>;

pub fn service(app: &App) -> Result<Arc<Service>, ApiError> {
    app.service().ok_or_else(|| ApiError(Error::Refused("Crewline is in recovery; restore first.".into())))
}

pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> crate::Result<T> + Send + 'static) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError(Error::Refused(format!("worker failed: {e}"))))?
        .map_err(ApiError)
}

pub fn op_id(h: &HeaderMap) -> Option<String> {
    h.get("x-client-op-id").and_then(|v| v.to_str().ok()).map(str::to_string)
}

/// Runs a command as `actor` and tells live listeners about it.
pub async fn command<T, F>(app: &Arc<App>, actor: &Actor, headers: &HeaderMap, f: F) -> Result<T, ApiError>
where
    T: serde::Serialize + serde::de::DeserializeOwned + Send + 'static,
    F: FnOnce(&mut crate::service::W<'_>) -> crate::Result<T> + Send + 'static,
{
    let svc = service(app)?;
    let op = op_id(headers);
    let actor = actor.clone();
    let out = blocking(move || svc.command_outcome(&actor, op.as_deref(), f)).await?;
    if let Some(last) = out.events.last() {
        let _ = app.live.send(*last);
    }
    Ok(out.value)
}

pub async fn read<T: Send + 'static>(
    app: &Arc<App>,
    f: impl FnOnce(&rusqlite::Connection) -> crate::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    let svc = service(app)?;
    blocking(move || svc.store().read(f)).await
}

pub async fn healthz() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

#[derive(Deserialize, Default)]
pub struct InstanceQuery {
    pub nonce: Option<String>,
}

/// Open route: what this is. The instance_id is public, and on a server or
/// desktop host with an Ed25519 instance key this also answers with a fresh
/// signed hello (D17).
pub async fn instance(State(app): State<Arc<App>>, Query(q): Query<InstanceQuery>) -> ApiResult {
    let Some(svc) = app.service() else {
        return Ok(Json(json!({ "mode": "desktop", "state": "recovery", "version": upgrade::VERSION })));
    };
    let info = blocking(move || svc.store().read(ops::file_info)).await?;
    let is_copy = app.slices.sync_s1.view.read().unwrap_or_else(|e| e.into_inner()).is_some();
    let mut v = json!({
        "mode": if is_copy { json!("replica") } else { json!(info.mode) },
        "instance_id": info.instance_id,
        "schema": info.schema,
        "version": upgrade::VERSION,
        "app_version": upgrade::VERSION,
    });
    if app.kind == crate::api::AppKind::Server {
        let app2 = app.clone();
        if let Some(svc2) = app.service()
            && let Ok(h) =
                blocking(move || svc2.store().read(|c| crate::features::sync_s1::authority::hello_fields(&app2, c)))
                    .await
        {
            v["epoch"] = json!({ "counter": h.epoch.counter, "nonce": h.epoch.nonce });
            v["sync_protocols"] = json!({ "min": h.sync_protocols.min, "max": h.sync_protocols.max });
        }
    }
    if let Some(lan_st) = app.slices.lan.identity() {
        let nonce = match q.nonce.as_deref() {
            Some(n) => crate::features::lan::identity::unb64::<32>(n, "nonce")?,
            None => crate::features::lan::identity::new_nonce(),
        };
        let ans = lan_st.answer(&nonce);
        if let Value::Object(map) = serde_json::to_value(&ans).map_err(Error::from)? {
            for (k, val) in map {
                v[k] = val;
            }
        }
    }
    if let Some(ret) = app.slices.lan.retired() {
        v["retired"] = json!(true);
        v["retired_reason"] = json!(ret.reason);
        if let Some(to) = ret.moved_to {
            v["moved_to"] = json!(to);
        }
        if let Some(notice) = ret.notice {
            v["moved_to_notice"] = serde_json::to_value(notice).map_err(Error::from)?;
        }
    }
    Ok(Json(v))
}

pub async fn state(State(app): State<Arc<App>>) -> ApiResult {
    let base = json!({
        "version": upgrade::VERSION,
        "kept_on": "This computer",
        "data_dir": app.dir.display().to_string(),
        "storage_warning": app.storage.sync_warning(),
    });
    let recovery = match &*app.mode.read().unwrap_or_else(|e| e.into_inner()) {
        Mode::Recovery(r) => Some(r.clone()),
        Mode::Normal(_) => None,
    };
    if let Some(r) = recovery {
        let mut v = base;
        v["state"] = json!("recovery");
        v["recovery"] = serde_json::to_value(r).map_err(Error::from)?;
        return Ok(Json(v));
    }
    let (ws, owner, schema) =
        read(&app, |c| Ok((query::workspace(c)?, query::owner(c)?, migrate::user_version(c)?))).await?;
    let mut v = base;
    // Where the workspace lives now: this computer, or the server it moved to.
    v["kept_on"] = json!(read(&app, crate::features::moves::kept_on).await?);
    v["state"] = json!(if ws.is_some() { "ready" } else { "setup" });
    v["workspace"] = serde_json::to_value(ws).map_err(Error::from)?;
    v["me"] = serde_json::to_value(owner).map_err(Error::from)?;
    v["schema"] = json!(schema);
    Ok(Json(v))
}

#[derive(Deserialize)]
pub struct SetupBody {
    your_name: String,
    workspace_name: String,
    #[serde(default)]
    timezone: Option<String>,
}

pub async fn setup(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<SetupBody>) -> ApiResult {
    let svc = service(&app)?;
    let op = op_id(&headers);
    let res = blocking(move || {
        let actor = Actor { user_id: None, via: Via::App, agent: None };
        svc.command(&actor, op.as_deref(), |w| {
            setup::setup(
                w,
                &SetupInput { your_name: b.your_name, workspace_name: b.workspace_name, timezone: b.timezone },
            )
        })
    })
    .await?;
    Ok(Json(serde_json::to_value(res).map_err(Error::from)?))
}

/// PATCH /api/workspace {name?, timezone?}: Settings → Workspace. Owners
/// and admins on a server (the server's guard checks it too); the desktop's
/// window acts as the owner.
pub async fn update_workspace(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<crate::service::workspace::WorkspacePatch>,
) -> ApiResult {
    let a2 = actor.clone();
    read(&app, move |c| {
        crate::features::server::roles::check_workspace(c, &a2, crate::features::server::roles::WsRole::Admin)
    })
    .await?;
    command(&app, &actor, &headers, move |w| crate::service::workspace::update(w, &b)).await?;
    to_json(read(&app, query::workspace).await?)
}

#[derive(Deserialize)]
pub struct MyTimezone {
    #[serde(default)]
    timezone: Option<String>,
}

/// PUT /api/me/timezone {timezone | null}: the caller's own timezone
/// (Profile); null follows the workspace's.
pub async fn set_my_timezone(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<MyTimezone>,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| crate::service::workspace::set_my_timezone(w, b.timezone.as_deref()))
        .await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct Deleted {
    #[serde(default)]
    deleted: Option<String>,
}

impl Deleted {
    fn yes(&self) -> bool {
        matches!(self.deleted.as_deref(), Some("1") | Some("true"))
    }
}

pub fn to_json<T: serde::Serialize>(v: T) -> ApiResult {
    Ok(Json(serde_json::to_value(v).map_err(Error::from)?))
}

pub async fn list_projects(State(app): State<Arc<App>>, Query(q): Query<Deleted>) -> ApiResult {
    let all = q.yes();
    to_json(read(&app, move |c| query::projects(c, all)).await?)
}

pub async fn get_project(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    to_json(read(&app, move |c| query::project(c, &id)).await?)
}

pub async fn create_project(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<NewProject>,
) -> ApiResult {
    let id = command(&app, &actor, &headers, move |w| project::create(w, &b)).await?;
    to_json(read(&app, move |c| query::project(c, &id)).await?)
}

/// Resolves a project id or key to its id.
pub async fn project_id(app: &Arc<App>, id_or_key: String) -> Result<String, ApiError> {
    Ok(read(app, move |c| query::project(c, &id_or_key)).await?.id)
}

pub async fn task_id(app: &Arc<App>, id_or_key: String) -> Result<String, ApiError> {
    Ok(read(app, move |c| query::task(c, &id_or_key)).await?.id)
}

pub async fn update_project(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(patch): Json<Map<String, Value>>,
) -> ApiResult {
    let id = project_id(&app, id).await?;
    let id2 = id.clone();
    command(&app, &actor, &headers, move |w| project::update(w, &id2, &patch)).await?;
    to_json(read(&app, move |c| query::project(c, &id)).await?)
}

pub async fn delete_project(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let id = project_id(&app, id).await?;
    let id2 = id.clone();
    command(&app, &actor, &headers, move |w| project::set_deleted(w, &id2, true)).await?;
    to_json(read(&app, move |c| query::project(c, &id)).await?)
}

pub async fn restore_project(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let id = project_id(&app, id).await?;
    let id2 = id.clone();
    command(&app, &actor, &headers, move |w| project::set_deleted(w, &id2, false)).await?;
    to_json(read(&app, move |c| query::project(c, &id)).await?)
}

pub async fn list_tasks(State(app): State<Arc<App>>, Path(id): Path<String>, Query(q): Query<Deleted>) -> ApiResult {
    let id = project_id(&app, id).await?;
    let all = q.yes();
    to_json(read(&app, move |c| query::tasks(c, &id, all)).await?)
}

pub async fn create_task(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(b): Json<NewTask>,
) -> ApiResult {
    let pid = project_id(&app, id).await?;
    let tid = command(&app, &actor, &headers, move |w| task::create(w, &pid, &b)).await?;
    to_json(read(&app, move |c| query::task(c, &tid)).await?)
}

pub async fn get_task(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    to_json(read(&app, move |c| query::task(c, &id)).await?)
}

pub async fn update_task(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(patch): Json<Map<String, Value>>,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    let id2 = id.clone();
    command(&app, &actor, &headers, move |w| {
        let dates = patch.contains_key("planned_start") || patch.contains_key("planned_end");
        task::update(w, &id2, &patch)?;
        // New planned dates push the task's successors when its project has
        // auto-schedule on, in the same batch (the schedule slice's engine).
        if dates {
            crate::features::schedule::push_from(w, &id2)?;
        }
        Ok(())
    })
    .await?;
    to_json(read(&app, move |c| query::task(c, &id)).await?)
}

pub async fn delete_task(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    let id2 = id.clone();
    command(&app, &actor, &headers, move |w| task::delete(w, &id2)).await?;
    to_json(read(&app, move |c| query::task(c, &id)).await?)
}

pub async fn restore_task(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    let id2 = id.clone();
    command(&app, &actor, &headers, move |w| task::restore(w, &id2)).await?;
    to_json(read(&app, move |c| query::task(c, &id)).await?)
}

/// A task move's body. The server guard parses the same struct to check the
/// destination, so the two accept exactly the same bytes.
#[derive(Deserialize)]
pub struct MoveBody {
    pub(crate) project_id: String,
}

pub async fn move_task(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(b): Json<MoveBody>,
) -> ApiResult {
    let id = task_id(&app, id).await?;
    let to = project_id(&app, b.project_id).await?;
    let id2 = id.clone();
    command(&app, &actor, &headers, move |w| task::move_to_project(w, &id2, &to)).await?;
    to_json(read(&app, move |c| query::task(c, &id)).await?)
}

pub async fn task_history(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    let id = task_id(&app, id).await?;
    to_json(read(&app, move |c| crate::features::merge_import::history::task_history(c, &id)).await?)
}

#[derive(Deserialize)]
pub struct Page {
    before: Option<i64>,
    limit: Option<i64>,
}

pub async fn project_activity(State(app): State<Arc<App>>, Path(id): Path<String>, Query(p): Query<Page>) -> ApiResult {
    let id = project_id(&app, id).await?;
    to_json(
        read(&app, move |c| {
            crate::features::merge_import::history::project_activity(c, &id, p.before, p.limit.unwrap_or(100))
        })
        .await?,
    )
}

pub async fn list_labels(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    let id = project_id(&app, id).await?;
    to_json(read(&app, move |c| query::labels(c, &id)).await?)
}

pub async fn create_label(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(b): Json<NewLabel>,
) -> ApiResult {
    let pid = project_id(&app, id).await?;
    let pid2 = pid.clone();
    let lid = command(&app, &actor, &headers, move |w| label::create(w, &pid2, &b)).await?;
    let labels = read(&app, move |c| query::labels(c, &pid)).await?;
    to_json(labels.into_iter().find(|l| l.id == lid))
}

pub async fn update_label(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(patch): Json<Map<String, Value>>,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| label::update(w, &id, &patch)).await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn delete_label(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| label::delete(w, &id)).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct RecoveryBody {
    snapshot: String,
}

/// Restores the chosen snapshot and opens the workspace again.
pub async fn recovery_restore(State(app): State<Arc<App>>, Json(b): Json<RecoveryBody>) -> ApiResult {
    let offers = match &*app.mode.read().unwrap_or_else(|e| e.into_inner()) {
        Mode::Recovery(r) => r.offers.clone(),
        Mode::Normal(_) => return Err(ApiError(Error::Refused("Crewline is not in recovery.".into()))),
    };
    let chosen = offers
        .into_iter()
        .find(|o| o.path.file_name().map(|n| n.to_string_lossy() == b.snapshot).unwrap_or(false))
        .ok_or(ApiError(Error::NotFound("snapshot")))?;
    let app2 = app.clone();
    let opened = blocking(move || {
        let prepared = restore::prepare(&app2.dir, restore::Source::File(chosen.path.clone()))?;
        restore::commit(&app2.lock, prepared)?;
        upgrade::open_desktop(&app2.lock)
    })
    .await?;
    match opened {
        upgrade::Opened::Ready { store, .. } => {
            *app.mode.write().unwrap_or_else(|e| e.into_inner()) =
                Mode::Normal(Arc::new(Service::new(Arc::new(store))));
            Ok(Json(json!({ "ok": true })))
        }
        upgrade::Opened::Newer { .. } => Err(ApiError(Error::Refused("The restored file is still too new.".into()))),
    }
}
