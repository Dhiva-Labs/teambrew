//! HTTP routes for project export and merge import (plan, M7), all under
//! `/api/imports/...`.
//!
//! - `GET  /api/imports`                — past imports and their people status
//! - `POST /api/imports/export`         — export chosen projects as a `.tar` bundle
//! - `POST /api/imports/preview`        — upload a bundle (or re-preview a staged one)
//! - `POST /api/imports`                — import a bundle (uploaded or staged) as one batch
//! - `POST /api/imports/{id}/undo`      — undo one import batch (`{"confirm": bool}`)
//! - `GET  /api/imports/people/pending` — email matches waiting for the signed-in member
//! - `POST /api/imports/people/{id}`    — confirm or decline one match (`{"accept": bool}`)

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use super::bundle::{self, MAX_BUNDLE_BYTES};
use super::service::export::{self, ExportRequest};
use super::service::{self, ImportChoices};
use crate::api::handlers::{ApiError, ApiResult, blocking, command, read, to_json};
use crate::api::{App, AppKind, CurrentActor};
use crate::clock;
use crate::error::{Error, invalid};
use crate::features::server::roles::{self, ProjectRole, WsRole};

const MAX_STAGED: usize = 8;
const STAGED_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_JSON_BODY: usize = 1 << 20;

struct StagedEntry {
    path: PathBuf,
    actor_id: Option<String>,
    created_at: Instant,
}

impl Drop for StagedEntry {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// In-memory index of bundles uploaded for preview and waiting for import.
/// Files live in `<data_dir>/.imports-staged` with mode 0600 and are removed
/// on import, eviction, expiry or process exit.
#[derive(Default)]
pub struct StateData {
    staged: Mutex<HashMap<String, StagedEntry>>,
}

impl StateData {
    fn prune_locked(map: &mut HashMap<String, StagedEntry>) {
        let now = Instant::now();
        map.retain(|_, v| now.duration_since(v.created_at) < STAGED_TTL && v.path.exists());
        while map.len() >= MAX_STAGED {
            let oldest = map.iter().min_by_key(|(_, v)| v.created_at).map(|(k, _)| k.clone());
            match oldest {
                Some(k) => {
                    map.remove(&k);
                }
                None => break,
            }
        }
    }

    fn insert(&self, actor_id: Option<String>, path: PathBuf) -> String {
        let id = clock::new_id();
        let mut map = self.staged.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_locked(&mut map);
        map.insert(id.clone(), StagedEntry { path, actor_id, created_at: Instant::now() });
        id
    }

    fn get_path(&self, id: &str, actor_id: &Option<String>) -> Option<PathBuf> {
        let mut map = self.staged.lock().unwrap_or_else(|e| e.into_inner());
        let expired = map.get(id).is_some_and(|e| e.created_at.elapsed() >= STAGED_TTL);
        if expired {
            map.remove(id);
            return None;
        }
        map.get(id).filter(|e| &e.actor_id == actor_id && e.path.exists()).map(|e| e.path.clone())
    }

    fn remove(&self, id: &str, actor_id: &Option<String>) {
        let mut map = self.staged.lock().unwrap_or_else(|e| e.into_inner());
        if map.get(id).is_some_and(|e| &e.actor_id == actor_id) {
            map.remove(id);
        }
    }
}

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn staged_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(".imports-staged")
}

/// Removes leftover staged files from earlier runs.
fn clean_old_staged(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata()
            && let Ok(modified) = meta.modified()
            && modified.elapsed().is_ok_and(|age| age > Duration::from_secs(3600))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Streams a request body to a new 0600 file in `.imports-staged`, capped at
/// [`MAX_BUNDLE_BYTES`].
async fn stream_to_file(data_dir: &Path, headers: &HeaderMap, body: Body) -> Result<TempFile, ApiError> {
    if let Some(len) = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
        && len > MAX_BUNDLE_BYTES
    {
        return Err(ApiError(Error::Refused(format!(
            "The bundle is larger than {} MB.",
            MAX_BUNDLE_BYTES >> 20
        ))));
    }
    let dir = staged_dir(data_dir);
    let dir_c = dir.clone();
    blocking(move || {
        fs::create_dir_all(&dir_c)?;
        fs::set_permissions(&dir_c, fs::Permissions::from_mode(0o700))?;
        clean_old_staged(&dir_c);
        Ok(())
    })
    .await?;
    let path = dir.join(format!("{}.bundle", clock::new_id()));
    let temp = TempFile(path.clone());
    let mut f = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .await
        .map_err(|e| ApiError(e.into()))?;
    let mut stream = body.into_data_stream();
    let mut total = 0u64;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| ApiError(invalid("The upload was cut off. Try again.")))?;
        total += chunk.len() as u64;
        if total > MAX_BUNDLE_BYTES {
            return Err(ApiError(Error::Refused(format!(
                "The bundle is larger than {} MB.",
                MAX_BUNDLE_BYTES >> 20
            ))));
        }
        f.write_all(&chunk).await.map_err(|e| ApiError(e.into()))?;
    }
    f.flush().await.map_err(|e| ApiError(e.into()))?;
    f.sync_all().await.map_err(|e| ApiError(e.into()))?;
    if total == 0 {
        return Err(ApiError(invalid("Choose a Crewline project bundle file.")));
    }
    Ok(temp)
}

fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("application/json"))
}

/// Optional `ImportChoices` sent in `X-Import-Choices` (UTF-8 JSON or
/// base64-encoded JSON) alongside a direct binary upload.
fn choices_from_header(headers: &HeaderMap) -> Result<ImportChoices, ApiError> {
    let Some(raw) = headers.get("x-import-choices") else {
        return Ok(ImportChoices::default());
    };
    let s = raw.to_str().map_err(|_| ApiError(invalid("Invalid X-Import-Choices header.")))?.trim();
    if s.is_empty() {
        return Ok(ImportChoices::default());
    }
    if s.starts_with('{') {
        return serde_json::from_str(s).map_err(|_| ApiError(invalid("Invalid X-Import-Choices JSON.")));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(s)
        .map_err(|_| ApiError(invalid("Invalid X-Import-Choices encoding.")))?;
    serde_json::from_slice(&bytes).map_err(|_| ApiError(invalid("Invalid X-Import-Choices JSON.")))
}

#[derive(Deserialize, Default)]
struct StagedRequest {
    #[serde(default)]
    staged_id: Option<String>,
    #[serde(default)]
    choices: ImportChoices,
}

async fn read_staged_request(body: Body) -> Result<StagedRequest, ApiError> {
    let bytes = axum::body::to_bytes(body, MAX_JSON_BODY)
        .await
        .map_err(|_| ApiError(invalid("The request body is too large.")))?;
    if bytes.is_empty() {
        return Ok(StagedRequest::default());
    }
    serde_json::from_slice(&bytes).map_err(|_| ApiError(invalid("Invalid JSON body.")))
}

async fn require_admin(app: &Arc<App>, actor: &crate::service::Actor) -> Result<(), ApiError> {
    let a = actor.clone();
    read(app, move |c| roles::check_workspace(c, &a, WsRole::Admin)).await
}

pub fn routes() -> Router<Arc<App>> {
    let limit = MAX_BUNDLE_BYTES as usize;
    Router::new()
        .route("/api/imports", get(list_imports).post(run_import).layer(DefaultBodyLimit::max(limit)))
        .route("/api/imports/preview", post(preview).layer(DefaultBodyLimit::max(limit)))
        .route("/api/imports/{id}/undo", post(undo_import))
        .route("/api/imports/people/pending", get(pending_people))
        .route("/api/imports/people/{id}", post(confirm_person))
        .route("/api/imports/export", post(export_bundle))
}

/// GET /api/imports: every past merge import, newest first.
async fn list_imports(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    require_admin(&app, &actor).await?;
    to_json(read(&app, service::list_imports).await?)
}

#[derive(Deserialize, Default)]
struct ExportBody {
    #[serde(default)]
    projects: Vec<String>,
}

/// POST /api/imports/export: writes a project bundle for the chosen projects
/// and answers with the `.tar` file.
async fn export_bundle(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(b): Json<ExportBody>,
) -> Result<Response, ApiError> {
    require_admin(&app, &actor).await?;
    let dir = staged_dir(&app.dir);
    let req = ExportRequest { projects: b.projects, exported_by: actor.user_id.clone() };
    let svc = crate::api::handlers::service(&app)?;
    let bytes = blocking(move || {
        fs::create_dir_all(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        let out = dir.join(format!("export-{}.tar", clock::new_id()));
        let _guard = TempFile(out.clone());
        svc.store().read(|c| export::export_projects(c, &req, &out))?;
        Ok(fs::read(&out)?)
    })
    .await?;
    let day = chrono::Utc::now().format("%Y%m%d");
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/x-tar".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"crewline-projects-{day}.tar\"")),
        ],
        Body::from(bytes),
    )
        .into_response())
}

/// POST /api/imports/preview: accepts either a raw bundle upload (staging it
/// for a follow-up preview or import) or JSON `{staged_id, choices}`.
async fn preview(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    req: Request,
) -> ApiResult {
    require_admin(&app, &actor).await?;
    let headers = req.headers().clone();
    if is_json(&headers) {
        let body = read_staged_request(req.into_body()).await?;
        let sid = body
            .staged_id
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| ApiError(invalid("Upload a project bundle first.")))?;
        let path = app
            .slices
            .merge_import
            .get_path(&sid, &actor.user_id)
            .ok_or_else(|| ApiError(Error::Refused("That uploaded bundle expired; choose the file again.".into())))?;
        let dir = app.dir.clone();
        let choices = body.choices;
        let bundle = blocking(move || bundle::open(&path, &dir)).await?;
        let prev = read(&app, move |c| service::preview(c, &bundle, &choices)).await?;
        let mut v = serde_json::to_value(prev).map_err(Error::from)?;
        v["staged_id"] = json!(sid);
        return Ok(Json(v));
    }
    let choices = choices_from_header(&headers)?;
    let temp = stream_to_file(&app.dir, &headers, req.into_body()).await?;
    let path = temp.0.clone();
    let dir = app.dir.clone();
    let bundle = blocking(move || bundle::open(&path, &dir)).await?;
    let prev = read(&app, move |c| service::preview(c, &bundle, &choices)).await?;
    // Keep the staged file so the UI can re-preview or import without
    // uploading again.
    let kept_path = temp.0.clone();
    std::mem::forget(temp);
    let sid = app.slices.merge_import.insert(actor.user_id.clone(), kept_path);
    let mut v = serde_json::to_value(prev).map_err(Error::from)?;
    v["staged_id"] = json!(sid);
    Ok(Json(v))
}

/// POST /api/imports: imports a bundle (either JSON `{staged_id, choices}` or
/// a direct binary upload) as one undoable batch. On a team server, adds the
/// importer as lead on each newly imported project in the same command.
async fn run_import(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    req: Request,
) -> ApiResult {
    require_admin(&app, &actor).await?;
    let headers = req.headers().clone();
    let (bundle_path, choices, staged_id, _temp_guard) = if is_json(&headers) {
        let body = read_staged_request(req.into_body()).await?;
        let sid = body
            .staged_id
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| ApiError(invalid("Upload a project bundle first.")))?;
        let path = app
            .slices
            .merge_import
            .get_path(&sid, &actor.user_id)
            .ok_or_else(|| ApiError(Error::Refused("That uploaded bundle expired; choose the file again.".into())))?;
        (path, body.choices, Some(sid), None)
    } else {
        let choices = choices_from_header(&headers)?;
        let temp = stream_to_file(&app.dir, &headers, req.into_body()).await?;
        let path = temp.0.clone();
        (path, choices, None, Some(temp))
    };
    let dir = app.dir.clone();
    let bundle = blocking(move || bundle::open(&bundle_path, &dir)).await?;
    let is_server = app.kind == AppKind::Server;
    let importer_id = actor.user_id.clone();
    let report = command(&app, &actor, &headers, move |w| {
        let report = service::import(w, &bundle, &choices)?;
        if is_server
            && !report.nothing_new
            && let Some(uid) = importer_id.as_deref()
        {
            for p in report.projects.iter().filter(|p| !p.repeat) {
                crate::features::server::service::set_membership(w, &p.id, uid, Some(ProjectRole::Lead))?;
            }
        }
        Ok(report)
    })
    .await?;
    if let Some(sid) = staged_id {
        app.slices.merge_import.remove(&sid, &actor.user_id);
    }
    to_json(report)
}

#[derive(Deserialize, Default)]
struct UndoBody {
    #[serde(default)]
    confirm: bool,
}

/// POST /api/imports/{id}/undo: undoes a whole merge-import batch.
async fn undo_import(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(b): Json<UndoBody>,
) -> ApiResult {
    require_admin(&app, &actor).await?;
    let out = command(&app, &actor, &headers, move |w| service::undo_import(w, &id, b.confirm)).await?;
    to_json(out)
}

/// GET /api/imports/people/pending: email matches waiting for the caller.
async fn pending_people(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let Some(uid) = actor.user_id else {
        return Ok(Json(Value::Array(Vec::new())));
    };
    to_json(read(&app, move |c| service::pending_for(c, &uid)).await?)
}

#[derive(Deserialize, Default)]
struct ConfirmBody {
    #[serde(default)]
    accept: bool,
}

/// POST /api/imports/people/{id}: the matched member confirms or declines.
async fn confirm_person(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(b): Json<ConfirmBody>,
) -> ApiResult {
    let out = command(&app, &actor, &headers, move |w| service::confirm_person(w, &id, b.accept)).await?;
    to_json(out)
}
