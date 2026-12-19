//! The moves slice's HTTP routes, all under /api/moves/.

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use super::service::{self as moves_service, EmailFor, StartInput};
use super::{address, bundle, replace, teams};
use crate::api::handlers::{ApiError, ApiResult, blocking, command, service, to_json};
use crate::api::{App, AppKind, CurrentActor};
use crate::error::Error;
use crate::ops::upgrade;
use crate::service::{Actor, Via};

/// Uploaded files for "Open a backup or exported workspace" may be large.
/// Only the desktop takes them: [`DesktopOnly`] refuses the route on a
/// server before a byte of the body is read.
const UPLOAD_LIMIT: usize = 1 << 30;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/moves/status", get(status))
        .route("/api/moves/start", post(start))
        .route("/api/moves/emails", post(emails))
        .route("/api/moves/export", post(export))
        .route("/api/moves/exports/{name}", get(download))
        .route("/api/moves/unlock", post(unlock))
        .route("/api/moves/backups", get(backups))
        .route("/api/moves/pick", post(pick))
        .route("/api/moves/upload", post(upload).layer(DefaultBodyLimit::max(UPLOAD_LIMIT)))
        .route("/api/moves/replace", post(replace_workspace))
        .route("/api/moves/teams", get(list_teams).post(add_team))
        .route("/api/moves/teams/{id}", delete(remove_team))
        .route("/api/moves/teams/{id}/open", get(open_team))
}

/// Routes that exist only on the desktop: a server's workspace moves with
/// the server's own tools.
fn desktop_only(app: &App) -> Result<(), ApiError> {
    if app.kind != AppKind::Desktop {
        return Err(ApiError(Error::NotFound("route")));
    }
    Ok(())
}

/// [`desktop_only`] as an extractor, for a route that reads a body: put
/// first, it answers a server before the body is read. A team server
/// mounts these routes too, and must never take the upload's large body
/// for a route it does not serve.
struct DesktopOnly;

impl FromRequestParts<Arc<App>> for DesktopOnly {
    type Rejection = ApiError;

    async fn from_request_parts(_parts: &mut Parts, app: &Arc<App>) -> Result<Self, ApiError> {
        desktop_only(app).map(|()| DesktopOnly)
    }
}

/// Where this workspace lives, its lock, and what the Move screen needs.
async fn status(State(app): State<Arc<App>>) -> ApiResult {
    let desktop = app.kind == AppKind::Desktop;
    let mut base = json!({ "desktop": desktop, "version": upgrade::VERSION });
    if desktop {
        // Only the desktop's own window sees where its files are.
        base["data_dir"] = json!(app.dir.display().to_string());
    }
    let Some(svc) = app.service() else {
        let mut v = base;
        v["state"] = json!("recovery");
        v["kept_on"] = json!("This computer");
        return Ok(Json(v));
    };
    let (ws, lock, kept_on, needs_email, mode) = blocking(move || {
        svc.store().read(|c| {
            let mode: Option<String> =
                rusqlite::OptionalExtension::optional(
                    c.query_row("SELECT mode FROM instance LIMIT 1", [], |r| r.get(0)),
                )?;
            Ok((
                crate::service::query::workspace(c)?,
                super::lock_state(c)?,
                super::kept_on(c)?,
                moves_service::people_without_email(c)?,
                mode,
            ))
        })
    })
    .await?;
    let mut v = base;
    v["state"] = json!(if ws.is_some() { "ready" } else { "setup" });
    v["mode"] = json!(mode);
    v["workspace_name"] = json!(ws.map(|w| w.name));
    v["kept_on"] = json!(kept_on);
    v["locked"] = json!(lock.is_some());
    v["moved_message"] = json!(lock.as_ref().map(|l| super::moved_message(l.moved_to.as_deref(), false)));
    v["lock"] = serde_json::to_value(&lock).map_err(Error::from)?;
    if desktop {
        v["people_without_email"] = serde_json::to_value(needs_email).map_err(Error::from)?;
    }
    Ok(Json(v))
}

/// First launch: the workspace, its owner and, if asked, the sample project.
async fn start(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<StartInput>) -> ApiResult {
    desktop_only(&app)?;
    let actor = Actor { user_id: None, via: Via::App, agent: None };
    let res = command(&app, &actor, &headers, move |w| moves_service::start(w, &b)).await?;
    to_json(res)
}

#[derive(Deserialize)]
struct EmailsBody {
    people: Vec<EmailFor>,
}

async fn emails(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<EmailsBody>,
) -> ApiResult {
    desktop_only(&app)?;
    let n = command(&app, &actor, &headers, move |w| moves_service::set_emails(w, &b.people)).await?;
    Ok(Json(json!({ "updated": n })))
}

#[derive(Deserialize)]
struct ExportBody {
    #[serde(default)]
    moved_to: Option<String>,
    /// Emails typed on the Move screen, saved before the file is written.
    #[serde(default)]
    people: Vec<EmailFor>,
}

/// "Move to a server": saves the emails, locks, writes the bundle.
async fn export(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<ExportBody>,
) -> ApiResult {
    desktop_only(&app)?;
    // A bad address refuses the move before anything is saved.
    if let Some(m) = b.moved_to.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        address::parse(m)?;
    }
    if b.people.iter().any(|p| !p.email.trim().is_empty()) {
        let people = b.people;
        command(&app, &actor, &headers, move |w| moves_service::set_emails(w, &people)).await?;
    }
    // Google Calendar links end while this copy still holds their tokens:
    // the locked copy must not keep pushing, and the server makes its own
    // links (plan, section 8; the calendar slice's hook).
    let (a2, ac) = (app.clone(), actor.clone());
    let google = blocking(move || crate::features::calendar::disconnect_all(&a2, &ac, "moved")).await?;
    let svc = service(&app)?;
    let dir = app.dir.clone();
    let report = blocking(move || bundle::export_bundle(&svc, &actor, &dir, None, b.moved_to.as_deref())).await?;
    let mut v = serde_json::to_value(report).map_err(|e| ApiError(Error::from(e)))?;
    v["google_disconnected"] = serde_json::json!(google.disconnected);
    v["google_waiting"] = serde_json::json!(google.waiting_for_google);
    to_json(v)
}

/// Downloads a bundle from `exports/`, to carry it to the server.
async fn download(State(app): State<Arc<App>>, Path(name): Path<String>) -> Result<Response, ApiError> {
    desktop_only(&app)?;
    if !name.starts_with(bundle::BUNDLE_PREFIX) {
        return Err(ApiError(Error::NotFound("file")));
    }
    let path = replace::archive_path(&app.dir, &name)?;
    let bytes = blocking(move || Ok(std::fs::read(&path)?)).await?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-tar".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
        ],
        Body::from(bytes),
    )
        .into_response())
}

#[derive(Deserialize)]
struct UnlockBody {
    #[serde(default)]
    confirm: bool,
}

/// "Unlock and keep editing here", after the fork warning.
async fn unlock(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<UnlockBody>,
) -> ApiResult {
    desktop_only(&app)?;
    if !b.confirm {
        return Err(ApiError(Error::Refused(
            "Confirm first: this copy becomes a separate fork, and its changes never reach the server.".into(),
        )));
    }
    command(&app, &actor, &headers, moves_service::unlock).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn backups(State(app): State<Arc<App>>) -> ApiResult {
    desktop_only(&app)?;
    let dir = app.dir.clone();
    to_json(blocking(move || Ok(replace::list(&dir))).await?)
}

#[derive(Deserialize)]
struct PickBody {
    name: String,
}

/// Picks a backup or bundle kept in the data folder.
async fn pick(State(app): State<Arc<App>>, Json(b): Json<PickBody>) -> ApiResult {
    desktop_only(&app)?;
    let path = replace::archive_path(&app.dir, &b.name)?;
    let app2 = app.clone();
    to_json(blocking(move || replace::pick(&app2, path, false, b.name)).await?)
}

#[derive(Deserialize)]
struct UploadQuery {
    #[serde(default)]
    name: Option<String>,
}

/// Picks a file chosen on this computer, sent as the request body.
async fn upload(
    _desktop: DesktopOnly,
    State(app): State<Arc<App>>,
    Query(q): Query<UploadQuery>,
    body: Bytes,
) -> ApiResult {
    if body.is_empty() {
        return Err(ApiError(Error::Invalid("That file is empty.".into())));
    }
    let dir = replace::uploads_dir(&app.dir);
    let name: String =
        q.name.unwrap_or_else(|| "upload".into()).chars().filter(|c| !c.is_control()).take(200).collect();
    let app2 = app.clone();
    to_json(
        blocking(move || {
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(format!("{}.upload", crate::clock::new_id()));
            std::fs::write(&path, &body)?;
            crate::config::tighten_file(&path)?;
            replace::pick(&app2, path, true, name)
        })
        .await?,
    )
}

async fn replace_workspace(State(app): State<Arc<App>>, Json(b): Json<replace::ReplaceInput>) -> ApiResult {
    desktop_only(&app)?;
    to_json(replace::replace(&app, b).await?)
}

async fn list_teams(State(app): State<Arc<App>>) -> ApiResult {
    desktop_only(&app)?;
    let dir = app.dir.clone();
    to_json(blocking(move || teams::list(&dir)).await?)
}

#[derive(Deserialize)]
struct TeamBody {
    address: String,
    #[serde(default)]
    name: Option<String>,
}

async fn add_team(State(app): State<Arc<App>>, Json(b): Json<TeamBody>) -> ApiResult {
    desktop_only(&app)?;
    let dir = app.dir.clone();
    to_json(blocking(move || teams::add(&dir, &b.address, b.name.as_deref())).await?)
}

async fn remove_team(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult {
    desktop_only(&app)?;
    let dir = app.dir.clone();
    blocking(move || teams::remove(&dir, &id)).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct OpenQuery {
    #[serde(default)]
    json: Option<String>,
}

/// Opens a joined team. The desktop window asks with ?json=1 and opens the
/// team in its own window; a plain browser (tests) is sent there.
async fn open_team(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(q): Query<OpenQuery>,
) -> Result<Response, ApiError> {
    desktop_only(&app)?;
    let dir = app.dir.clone();
    let t = blocking(move || teams::open(&dir, &id)).await?;
    if q.json.is_some() {
        let v: Value = json!({
            "id": t.id,
            "name": t.name,
            "origin": t.origin,
            "url": t.url,
            "partition": t.partition(),
            "ca_pin": t.ca_pin,
            "ca_fingerprint": t.ca_fingerprint,
            "instance_id": t.instance_id,
        });
        return Ok(Json(v).into_response());
    }
    Ok((StatusCode::SEE_OTHER, [(header::LOCATION, t.url)]).into_response())
}
