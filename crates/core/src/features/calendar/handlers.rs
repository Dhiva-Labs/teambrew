//! The calendar slice's routes. Writes run one service command as the
//! request's actor; reads run on the read pool.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use super::google::{self, oauth, push};
use super::{events, export, report, service as cal, util};
use crate::api::handlers::{ApiError, ApiResult, blocking, command, read, service, to_json};
use crate::api::{App, AppKind, CurrentActor};
use crate::error::{Error, invalid};
use crate::service::{Actor, query};

fn me(actor: &Actor) -> Result<String, ApiError> {
    actor.user_id.clone().ok_or_else(|| ApiError(Error::Refused("Set up the workspace first.".into())))
}

fn download(content_type: &'static str, filename: String, body: String) -> Response {
    let safe: String =
        filename.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '-' }).collect();
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{safe}\"")),
        ],
        body,
    )
        .into_response()
}

fn slug(s: &str) -> String {
    let out: String = s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let out = out.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    if out.is_empty() { "workspace".into() } else { out }
}

// ---- The iCal feed ----

fn ics_response(body: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/calendar; charset=utf-8"), (header::CACHE_CONTROL, "private, max-age=300")],
        body,
    )
        .into_response()
}

/// `GET /feed/<token>.ics`: always 200 and text/calendar, never a challenge
/// or a redirect (section 8). A reset or unknown link gets an empty calendar.
pub async fn feed(State(app): State<Arc<App>>, Path(file): Path<String>) -> Response {
    let token = file.strip_suffix(".ics").unwrap_or(&file).to_string();
    let Some(svc) = app.service() else {
        return ics_response(events::to_ics("Crewline", "", &[]));
    };
    let hash = util::sha256_hex(&token);
    let kind = app.kind;
    let res = blocking(move || {
        let found = svc.store().read(|c| {
            use rusqlite::OptionalExtension;
            let row: Option<(String, String, Option<String>)> = c
                .query_row(
                    "SELECT f.id, f.user_id, f.project_id FROM feed_token f JOIN user u ON u.id = f.user_id
                      WHERE f.token_hash = ?1 AND f.revoked_at IS NULL AND u.deleted_at IS NULL AND u.disabled = 0",
                    [&hash],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((id, uid, pid)) = row else { return Ok(None) };
            // Re-check guest project membership at read time so removed guests
            // never keep reading a project feed.
            if let Some(p) = &pid {
                let role: Option<String> =
                    c.query_row("SELECT role FROM user WHERE id = ?1", [&uid], |r| r.get(0)).optional()?;
                if role.as_deref() == Some("guest") {
                    let member: Option<i64> = c
                        .query_row(
                            "SELECT 1 FROM membership WHERE user_id = ?1 AND project_id = ?2 AND deleted_at IS NULL",
                            [&uid, p],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if member.is_none() {
                        return Ok(None);
                    }
                }
            }
            let ws = query::workspace(c)?.map(|w| w.name).unwrap_or_default();
            let instance = crate::ops::file_info(c)?.instance_id.unwrap_or_default();
            let (name, set) = match &pid {
                Some(p) => {
                    let pr = query::project(c, p)?;
                    (format!("Crewline: {} {}", pr.key, pr.name), events::Set::Project(p.clone()))
                }
                None => {
                    let who: String = c.query_row("SELECT name FROM user WHERE id = ?1", [&uid], |r| r.get(0))?;
                    (format!("Crewline: {who}'s tasks ({ws})"), events::Set::Person(uid.clone()))
                }
            };
            let base = google::workspace_url(c, kind)?;
            let evs = events::events(c, &set, util::today(), base.as_deref())?;
            Ok(Some((id, events::to_ics(&name, &instance, &evs))))
        })?;
        if let Some((id, _)) = &found {
            let at = crate::clock::now();
            svc.store().write(|tx| cal::feed_used(tx, id, &at))?;
        }
        Ok(found.map(|(_, body)| body))
    })
    .await;
    match res {
        Ok(Some(body)) => ics_response(body),
        _ => ics_response(events::to_ics("Crewline (this link was reset)", "", &[])),
    }
}

pub async fn list_feeds(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let uid = me(&actor)?;
    let feeds = read(&app, move |c| {
        let mut s = c.prepare(
            "SELECT f.id, f.project_id, p.key, p.name, f.created_at, f.last_used_at FROM feed_token f
               LEFT JOIN project p ON p.id = f.project_id
              WHERE f.user_id = ?1 AND f.revoked_at IS NULL ORDER BY f.project_id IS NOT NULL, p.key",
        )?;
        let rows = s
            .query_map([&uid], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "project_id": r.get::<_, Option<String>>(1)?,
                    "project_key": r.get::<_, Option<String>>(2)?,
                    "project_name": r.get::<_, Option<String>>(3)?,
                    "created_at": r.get::<_, String>(4)?,
                    "last_used_at": r.get::<_, Option<String>>(5)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
    .await?;
    let lan_host = app.slices.lan.has_team_ca();
    Ok(Json(json!({ "server": app.kind == AppKind::Server, "lan_host": lan_host, "feeds": feeds })))
}

#[derive(Deserialize)]
pub struct FeedBody {
    #[serde(default)]
    project: Option<String>,
}

/// Makes (or resets) a subscribe link. The secret is shown once, here.
pub async fn create_feed(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<FeedBody>,
) -> ApiResult {
    if app.kind == AppKind::Desktop {
        return Err(ApiError(Error::Refused(
            "Subscribe links work only when the workspace is on a team server: calendar apps can't reach this computer. Use Export .ics instead."
                .into(),
        )));
    }
    let uid = me(&actor)?;
    let pid = match b.project.filter(|p| !p.is_empty()) {
        Some(p) => Some(crate::api::handlers::project_id(&app, p).await?),
        None => None,
    };
    // A project's feed shows its tasks: only to someone who may see them.
    if let Some(p) = pid.clone() {
        let a = actor.clone();
        read(&app, move |c| {
            crate::features::server::roles::check_project(
                c,
                &a,
                &p,
                crate::features::server::roles::ProjectRole::Viewer,
            )
        })
        .await?;
    }
    let token = util::new_secret().map_err(ApiError)?;
    let hash = util::sha256_hex(&token);
    let h2 = hash.clone();
    let made = command(&app, &actor, &headers, move |w| cal::feed_create(w, &uid, pid.as_deref(), &h2)).await?;
    if made.token_hash != hash {
        return Err(ApiError(Error::Conflict(
            "That link was already made. Choose Reset link to see a new one.".into(),
        )));
    }
    Ok(Json(json!({ "id": made.id, "token": token, "path": format!("/feed/{token}.ics") })))
}

pub async fn revoke_feed(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let uid = me(&actor)?;
    command(&app, &actor, &headers, move |w| cal::feed_revoke(w, &uid, &id)).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct IcsQuery {
    #[serde(default)]
    project: Option<String>,
}

/// "Export .ics": the same events as a one-time file.
pub async fn export_ics(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Query(q): Query<IcsQuery>,
) -> Result<Response, ApiError> {
    let uid = me(&actor)?;
    let project = q.project.filter(|p| !p.is_empty());
    let kind = app.kind;
    let (name, file, body) = read(&app, move |c| {
        let ws = query::workspace(c)?.map(|w| w.name).unwrap_or_default();
        let instance = crate::ops::file_info(c)?.instance_id.unwrap_or_default();
        let (set, file) = match &project {
            Some(p) => {
                let pr = query::project(c, p)?;
                (events::Set::Project(pr.id.clone()), format!("crewline-{}.ics", pr.key.to_lowercase()))
            }
            None => (events::Set::Person(uid.clone()), format!("crewline-{}-my-tasks.ics", slug(&ws))),
        };
        let evs = events::events(c, &set, util::today(), google::workspace_url(c, kind)?.as_deref())?;
        Ok(("Crewline".to_string(), file, events::to_ics(&format!("Crewline: {ws}"), &instance, &evs)))
    })
    .await?;
    let _ = name;
    Ok(download("text/calendar; charset=utf-8", file, body))
}

/// The people of the workspace, for the export's assignee filter.
pub async fn people(State(app): State<Arc<App>>) -> ApiResult {
    to_json(read(&app, query::people).await?)
}

// ---- Reports ----

#[derive(Deserialize)]
pub struct Period {
    from: String,
    to: String,
    #[serde(default)]
    today: Option<String>,
}

fn today_of(p: &Period) -> chrono::NaiveDate {
    p.today.as_deref().and_then(util::date).unwrap_or_else(util::today)
}

pub async fn done_report(State(app): State<Arc<App>>, Query(p): Query<Period>) -> ApiResult {
    let today = today_of(&p);
    to_json(read(&app, move |c| report::done_report(c, &p.from, &p.to, today)).await?)
}

pub async fn done_report_csv(State(app): State<Arc<App>>, Query(p): Query<Period>) -> Result<Response, ApiError> {
    let today = today_of(&p);
    let (from, to) = (p.from.clone(), p.to.clone());
    let body = read(&app, move |c| report::done_csv(&report::done_report(c, &p.from, &p.to, today)?)).await?;
    Ok(download("text/csv; charset=utf-8", format!("crewline-done-{from}-to-{to}.csv"), body))
}

// ---- Exports ----

pub async fn tasks_csv(State(app): State<Arc<App>>, Query(f): Query<export::TaskFilter>) -> Result<Response, ApiError> {
    let name = match f.project.as_deref().filter(|p| !p.is_empty()) {
        Some(p) => format!("crewline-tasks-{}.csv", slug(p)),
        None => "crewline-tasks.csv".to_string(),
    };
    let body = read(&app, move |c| export::tasks_csv(c, &f)).await?;
    Ok(download("text/csv; charset=utf-8", name, body))
}

pub async fn workspace_json(State(app): State<Arc<App>>) -> Result<Response, ApiError> {
    let (name, v) = read(&app, |c| {
        let ws = query::workspace(c)?.map(|w| w.name).unwrap_or_default();
        Ok((ws, export::workspace_json(c)?))
    })
    .await?;
    let body = serde_json::to_string_pretty(&v).map_err(|e| ApiError(Error::from(e)))?;
    let day = util::today().format("%Y-%m-%d");
    Ok(download("application/json; charset=utf-8", format!("crewline-{}-{day}.json", slug(&name)), body))
}

// ---- CSV import ----

#[derive(Deserialize)]
pub struct ImportBody {
    project: String,
    csv: String,
    #[serde(default)]
    mapping: Option<Vec<Option<String>>>,
}

fn mapping_for(b: &ImportBody, headers: &[String]) -> Result<Vec<Option<String>>, ApiError> {
    let m = match &b.mapping {
        Some(m) => m.clone(),
        None => export::suggest_mapping(headers),
    };
    let mut m: Vec<Option<String>> = m.into_iter().map(|f| f.filter(|f| !f.is_empty())).collect();
    m.resize(headers.len(), None);
    let mut seen = std::collections::HashSet::new();
    for f in m.iter().flatten() {
        if !cal::IMPORT_FIELDS.contains(&f.as_str()) {
            return Err(ApiError(invalid(format!("{f} cannot be imported"))));
        }
        if !seen.insert(f.clone()) {
            return Err(ApiError(invalid(format!("Two columns are set to fill {f}; choose one"))));
        }
    }
    Ok(m)
}

pub async fn import_preview(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(b): Json<ImportBody>,
) -> ApiResult {
    let pid = crate::api::handlers::project_id(&app, b.project.clone()).await?;
    may_import(&app, &actor, &pid).await?;
    let parsed = export::parse_csv(&b.csv).map_err(ApiError)?;
    let mapping = mapping_for(&b, &parsed.headers)?;
    let out = read(&app, move |c| {
        let project = cal::project_for_import(c, &pid)?;
        let has_title = mapping.iter().flatten().any(|f| f == "title");
        let mut problems = Vec::new();
        let mut ready = 0usize;
        if has_title {
            for (i, row) in parsed.rows.iter().enumerate() {
                if row.iter().all(|c| c.trim().is_empty()) {
                    continue;
                }
                match cal::resolve_row(c, &project, &mapping, row) {
                    Ok(_) => ready += 1,
                    Err(m) => problems.push(cal::Problem { row: i + 2, message: m }),
                }
            }
        }
        let total = parsed.rows.iter().filter(|r| r.iter().any(|c| !c.trim().is_empty())).count();
        Ok(json!({
            "headers": parsed.headers,
            "sample": parsed.rows.iter().take(8).collect::<Vec<_>>(),
            "rows": total,
            "mapping": mapping,
            "fields": cal::IMPORT_FIELDS,
            "has_title": has_title,
            "ready": ready,
            "problems": problems.iter().take(50).collect::<Vec<_>>(),
            "problem_count": problems.len(),
            "too_many": total > cal::MAX_IMPORT_ROWS,
            "max_rows": cal::MAX_IMPORT_ROWS,
        }))
    })
    .await?;
    Ok(Json(out))
}

pub async fn import(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<ImportBody>,
) -> ApiResult {
    let pid = crate::api::handlers::project_id(&app, b.project.clone()).await?;
    may_import(&app, &actor, &pid).await?;
    let parsed = export::parse_csv(&b.csv).map_err(ApiError)?;
    let mapping = mapping_for(&b, &parsed.headers)?;
    let out = command(&app, &actor, &headers, move |w| cal::import(w, &pid, &mapping, &parsed.rows)).await?;
    to_json(out)
}

/// A CSV import writes tasks into the project: editors and above (the
/// server slice's role rules; the desktop's owner always may).
async fn may_import(app: &Arc<App>, actor: &crate::service::Actor, project_id: &str) -> Result<(), ApiError> {
    use crate::features::server::roles::{ProjectRole, check_project};
    let (a, p) = (actor.clone(), project_id.to_string());
    read(app, move |c| check_project(c, &a, &p, ProjectRole::Editor)).await
}

// ---- Google Calendar ----

fn link_json(l: &push::Link) -> Value {
    json!({
        "id": l.id,
        "google_email": l.google_email,
        "calendar_id": l.calendar_id,
        "selection": l.selection,
        "projects": l.projects,
        "status": l.status,
        "paused_reason": l.paused_reason,
        "last_push_at": l.last_push_at,
        "last_full_check_at": l.last_full_check_at,
        "last_error": l.last_error,
    })
}

pub async fn google_status(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    super::start(&app);
    let uid = actor.user_id.clone();
    let svc = service(&app)?;
    let dir = google::data_dir(svc.store());
    let client_kind = if app.kind == AppKind::Desktop { "desktop" } else { "web" };
    let mode = if app.kind == AppKind::Server { "server" } else { "desktop" };
    let (client, policy, link, ws) = read(&app, move |c| {
        let link = match &uid {
            Some(u) => push::link_of_user(c, u)?,
            None => None,
        };
        Ok((google::client(c, &dir, client_kind)?, google::policy(c)?, link, query::workspace(c)?.map(|w| w.name)))
    })
    .await?;
    Ok(Json(json!({
        "mode": mode,
        "client": client.as_ref().map(|c| json!({
            "client_id": c.client_id,
            "kind": c.kind,
            "public_url": c.public_url,
            "redirect_uri": c.web_redirect(),
            "has_secret": c.secret.is_some(),
            "bundled": c.bundled,
        })),
        "policy": { "google_calendar": policy.0, "google_domain": policy.1 },
        "calendar_name": push::calendar_name(&ws.unwrap_or_default()),
        "link": link.as_ref().map(link_json),
    })))
}

pub async fn google_set_client(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(b): Json<google::ClientInput>,
) -> ApiResult {
    let svc = service(&app)?;
    if app.kind == AppKind::Desktop && b.kind != "desktop" {
        return Err(ApiError(invalid(
            "On just this computer, choose Only me: Google sends people back to this computer only for a Desktop app client.",
        )));
    }
    blocking(move || {
        let dir = google::data_dir(svc.store());
        google::set_client(&svc, &actor, &dir, &b)
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn google_forget_client(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let svc = service(&app)?;
    blocking(move || {
        let dir = google::data_dir(svc.store());
        google::forget_client(&svc, &actor, &dir)
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct PolicyBody {
    policy: String,
    #[serde(default)]
    domain: Option<String>,
}

/// The admin policy. Who may set it is the server slice's role check
/// (docs/dev/SLICES.md); links it no longer allows are disconnected.
pub async fn google_set_policy(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<PolicyBody>,
) -> ApiResult {
    command(&app, &actor, &headers, move |w| cal::set_policy(w, &b.policy, b.domain.as_deref())).await?;
    let svc = service(&app)?;
    let app2 = app.clone();
    let removed = blocking(move || push::apply_policy(&svc, &app2.slices.calendar.google, app2.kind, &actor)).await?;
    app.slices.calendar.google.kick.notify_one();
    Ok(Json(json!({ "ok": true, "disconnected": removed.len() })))
}

#[derive(Deserialize)]
pub struct ConnectBody {
    #[serde(default = "mine")]
    selection: String,
    #[serde(default)]
    projects: Vec<String>,
}

fn mine() -> String {
    "mine".into()
}

async fn project_ids(app: &Arc<App>, list: Vec<String>) -> Result<Vec<String>, ApiError> {
    let mut out = Vec::new();
    for p in list {
        let id = crate::api::handlers::project_id(app, p).await?;
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

pub async fn google_connect(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Json(b): Json<ConnectBody>,
) -> Result<Response, ApiError> {
    let uid = me(&actor)?;
    let projects = project_ids(&app, b.projects).await?;
    // On a team server, bind the OAuth callback to this browser session via a
    // dedicated short-lived SameSite=Lax HttpOnly cookie (the main session
    // cookie is SameSite=Strict and is not sent on cross-site redirects from
    // Google).
    let (cookie_nonce, session_hash) = if app.kind == crate::api::AppKind::Server {
        let nonce = crate::features::server::crypto::new_token();
        let hash = crate::features::server::crypto::sha256_hex(&nonce);
        (Some(nonce), Some(hash))
    } else {
        (None, None)
    };
    let started = oauth::start(&app, &uid, session_hash, &b.selection, projects).await.map_err(ApiError)?;
    let mut res = Json(serde_json::to_value(started).map_err(Error::from)?).into_response();
    if let Some(nonce) = cookie_nonce {
        let secure = crate::features::server::runtime(&app).is_some_and(|rt| rt.cfg.public_url.starts_with("https://"));
        let cookie = oauth::flow_set_cookie(&nonce, secure);
        if let Ok(hv) = axum::http::HeaderValue::from_str(&cookie) {
            res.headers_mut().append(header::SET_COOKIE, hv);
        }
    }
    Ok(res)
}

pub async fn google_flow(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
) -> ApiResult {
    let uid = me(&actor)?;
    to_json(oauth::status(&app.slices.calendar.google, &id, &uid).map_err(ApiError)?)
}

pub async fn google_cancel_flow(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
) -> ApiResult {
    let uid = me(&actor)?;
    // Revokes the token Google gave for it, if any: blocking.
    let app2 = app.clone();
    blocking(move || {
        oauth::cancel(&app2.slices.calendar.google, &id, &uid);
        Ok(())
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

/// "Connect <address>?" answered yes: the link is saved, its token
/// encrypted, and the first push starts.
pub async fn google_confirm(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<String>,
) -> ApiResult {
    let uid = me(&actor)?;
    let confirmed = oauth::take_confirmed(&app.slices.calendar.google, &id, &uid).map_err(ApiError)?;
    let svc = service(&app)?;
    let app2 = app.clone();
    let link_id = blocking(move || {
        let dir = google::data_dir(svc.store());
        let st = &app2.slices.calendar.google;
        let id = push::save_confirmed(&svc, st, app2.kind, &actor, &dir, &confirmed)?;
        let _ = push::push_link(&svc, st, app2.kind, &id, true);
        Ok(id)
    })
    .await?;
    let l = read(&app, move |c| push::link(c, &link_id)).await?;
    Ok(Json(json!({ "link": l.as_ref().map(link_json) })))
}

pub async fn google_callback(
    State(app): State<Arc<App>>,
    headers: axum::http::HeaderMap,
    Query(r): Query<oauth::Reply>,
) -> Response {
    oauth::callback(&app, &headers, r).await
}

async fn my_link(app: &Arc<App>, actor: &Actor) -> Result<push::Link, ApiError> {
    let uid = me(actor)?;
    read(app, move |c| push::link_of_user(c, &uid))
        .await?
        .ok_or_else(|| ApiError(Error::Refused("Google Calendar is not connected".into())))
}

pub async fn google_selection(
    State(app): State<Arc<App>>,
    CurrentActor(actor): CurrentActor,
    headers: HeaderMap,
    Json(b): Json<ConnectBody>,
) -> ApiResult {
    let l = my_link(&app, &actor).await?;
    let projects = project_ids(&app, b.projects).await?;
    let policy = read(&app, google::policy).await?.0;
    oauth::check_policy(app.kind, &policy, &b.selection).map_err(ApiError)?;
    command(&app, &actor, &headers, move |w| cal::link_selection(w, &l.id, &b.selection, &projects)).await?;
    app.slices.calendar.google.kick.notify_one();
    Ok(Json(json!({ "ok": true })))
}

/// "Check now": a full check, done before answering.
pub async fn google_check_now(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let l = my_link(&app, &actor).await?;
    let svc = service(&app)?;
    let app2 = app.clone();
    let id = l.id.clone();
    let report = blocking(move || push::push_link(&svc, &app2.slices.calendar.google, app2.kind, &id, true)).await?;
    let l = read(&app, move |c| push::link(c, &l.id)).await?;
    Ok(Json(json!({ "report": report, "link": l.as_ref().map(link_json) })))
}

pub async fn google_recreate(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let l = my_link(&app, &actor).await?;
    let svc = service(&app)?;
    let app2 = app.clone();
    let id = l.id.clone();
    blocking(move || {
        push::recreate(&svc, &actor, &id)?;
        push::push_link(&svc, &app2.slices.calendar.google, app2.kind, &id, true)
    })
    .await?;
    let l = read(&app, move |c| push::link(c, &l.id)).await?;
    Ok(Json(json!({ "link": l.as_ref().map(link_json) })))
}

pub async fn google_disconnect(State(app): State<Arc<App>>, CurrentActor(actor): CurrentActor) -> ApiResult {
    let l = my_link(&app, &actor).await?;
    let svc = service(&app)?;
    let app2 = app.clone();
    let out = blocking(move || {
        push::disconnect(&svc, &app2.slices.calendar.google, app2.kind, &actor, &l.id, "disconnected")
    })
    .await?;
    to_json(out)
}
