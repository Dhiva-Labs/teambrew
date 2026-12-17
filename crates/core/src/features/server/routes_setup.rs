//! /api/server/...: the server's open status, and first-run setup (plan,
//! 9.3). Step 1 takes the one-time setup token; Steps 2 to 4 take the
//! owner's session, so a closed browser resumes at the step reached.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::json;

use super::guard::Client;
use super::roles::{Principal, WsRole};
use super::routes_auth::{
    Res, api_err, fail, hash, ip_of, link_failed, link_limit, new_session, ok, read, run, runtime, session_cookie,
    with_cookie,
};
use super::{Runtime, checks, crypto, mail, serve, service, store};
use crate::api::App;
use crate::api::handlers::blocking;
use crate::error::Error;
use crate::ops;

/// The largest workspace file setup's import takes.
pub const IMPORT_LIMIT: usize = 512 << 20;

/// GET /api/server/status (open): what this server is and whether it is set
/// up, and its epoch, which windows compare with the highest they have seen.
pub async fn status(State(app): State<Arc<App>>) -> Res {
    let rt = runtime(&app)?;
    let (setup, epoch, info, ws) = read(&app, |c| {
        Ok((
            store::setup_state(c)?,
            store::epoch(c)?,
            ops::file_info(c)?,
            crate::service::query::workspace(c)?,
        ))
    })
    .await?;
    Ok(ok(json!({
        "mode": "server",
        "version": ops::upgrade::VERSION,
        "instance_id": info.instance_id,
        "epoch": epoch,
        "setup": { "required": !setup.owner_ready, "step": setup.step, "finished": setup.completed_at.is_some() },
        "workspace": if setup.owner_ready { ws.map(|w| w.name) } else { None },
        "public_url": rt.cfg.public_url,
        "insecure_http": rt.cfg.insecure(),
    })))
}

#[derive(Deserialize)]
pub struct Owner {
    token: String,
    name: String,
    email: String,
    password: String,
    #[serde(default)]
    timezone: Option<String>,
}

fn token_matches(dir: &std::path::Path, given: &str) -> bool {
    serve::read_setup_token(dir).is_some_and(|t| crypto::same(&t, given))
}

/// POST /api/server/setup/owner (open, with the setup token): Step 1,
/// "Create the owner". Exactly one owner, however many submissions race.
pub async fn create_owner(
    State(app): State<Arc<App>>,
    client: Option<Extension<Client>>,
    headers: HeaderMap,
    Json(b): Json<Owner>,
) -> Res {
    let rt = runtime(&app)?;
    let ip = ip_of(&client);
    link_limit(&rt, ip)?;
    if !crypto::token_shape_ok(&b.token) || !token_matches(&app.dir, &b.token) {
        link_failed(&rt, ip);
        return Err(fail(
            StatusCode::FORBIDDEN,
            "This setup link is not valid or was already used. Run `crewline setup-link` on the server for a new one.",
        ));
    }
    let pw = hash(&rt, b.password).await?;
    let (token, s) = new_session(&headers, ip, true);
    let dir = app.dir.clone();
    let given = b.token.clone();
    let input = service::OwnerInput { name: b.name, email: b.email, password_hash: pw, timezone: b.timezone, session: Some(s) };
    let made = run(&app, None, move |w| {
        // Checked again inside the write transaction: the token and "no
        // owner yet" are decided together, once.
        if !token_matches(&dir, &given) {
            return Err(Error::Refused("This setup link was already used.".into()));
        }
        service::create_owner(w, &input).map(|o| o.user_id)
    })
    .await?;
    serve::remove_setup_token(&app.dir);
    rt.mark_owner_ready();
    // The first backup, so Step 4 can show it.
    let a = app.clone();
    tokio::task::spawn_blocking(move || super::backups::run_once(&a));
    Ok(with_cookie(ok(json!({ "ok": true, "user_id": made })), &session_cookie(&rt, &token, true)))
}

/// POST /api/server/setup/import (open, with the setup token in
/// `X-Setup-Token`): Step 1's "Import a desktop workspace". The body is the
/// file from the desktop's "Move to a server".
pub async fn import_workspace(
    State(app): State<Arc<App>>,
    client: Option<Extension<Client>>,
    headers: HeaderMap,
    body: Bytes,
) -> Res {
    let rt = runtime(&app)?;
    let ip = ip_of(&client);
    link_limit(&rt, ip)?;
    let given = headers.get("x-setup-token").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    if !crypto::token_shape_ok(&given) || !token_matches(&app.dir, &given) {
        link_failed(&rt, ip);
        return Err(fail(StatusCode::FORBIDDEN, "This setup link is not valid or was already used."));
    }
    if read(&app, |c| Ok(store::owner_ready(c)? || crate::service::query::workspace(c)?.is_some())).await? {
        return Err(fail(StatusCode::CONFLICT, "This server already has a workspace; start a fresh server to import."));
    }
    if body.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "Choose the file from the desktop app's \"Move to a server\"."));
    }
    let staged = app.dir.join(format!(".import-{}", crate::clock::stamp()));
    std::fs::write(&staged, &body).map_err(|e| api_err(e.into()))?;
    let _ = crate::config::tighten_file(&staged);
    let a = app.clone();
    let s2 = staged.clone();
    // Hook (moves): features::moves::import_desktop runs the import checks
    // and brings the workspace in; the server stays in setup mode and the
    // page then asks for the owner's email and password (create_owner
    // claims the imported owner row).
    let res = blocking(move || crate::features::moves::import_desktop(&a.lock, &s2)).await;
    let _ = std::fs::remove_file(&staged);
    let report = res.map_err(axum::response::IntoResponse::into_response)?;
    Ok(ok(json!({ "ok": true, "report": report })))
}

fn owner_only(me: &Principal) -> Result<(), axum::response::Response> {
    if me.role != WsRole::Owner {
        return Err(fail(StatusCode::FORBIDDEN, "Only the owner sets up the server."));
    }
    Ok(())
}

async fn open_setup(app: &Arc<App>, me: &Principal) -> Result<store::SetupState, axum::response::Response> {
    owner_only(me)?;
    let s = read(app, store::setup_state).await?;
    if s.completed_at.is_some() {
        return Err(fail(StatusCode::CONFLICT, "Setup is finished."));
    }
    Ok(s)
}

/// GET /api/server/setup: where setup is, for the owner.
pub async fn setup_state(State(app): State<Arc<App>>, Extension(me): Extension<Principal>) -> Res {
    runtime(&app)?;
    owner_only(&me)?;
    let (s, ws, smtp) = read(&app, |c| {
        Ok((store::setup_state(c)?, crate::service::query::workspace(c)?, store::setting(c, mail::SETTING)?))
    })
    .await?;
    Ok(ok(json!({ "setup": s, "workspace": ws, "email": smtp })))
}

#[derive(Deserialize)]
pub struct Workspace {
    name: String,
    timezone: String,
    working_days: String,
}

/// POST /api/server/setup/workspace: Step 2.
pub async fn workspace(State(app): State<Arc<App>>, Extension(me): Extension<Principal>, Json(b): Json<Workspace>) -> Res {
    runtime(&app)?;
    open_setup(&app, &me).await?;
    run(&app, Some(me.user_id.clone()), move |w| {
        service::update_workspace(w, &b.name, &b.timezone, &b.working_days)?;
        service::set_setup_step(w, 3)
    })
    .await?;
    Ok(ok(json!({ "ok": true, "step": 3 })))
}

#[derive(Deserialize)]
pub struct Email {
    #[serde(default)]
    skip: bool,
    #[serde(flatten)]
    smtp: Option<super::routes_admin::SmtpBody>,
}

/// POST /api/server/setup/email: Step 3, optional.
pub async fn email(State(app): State<Arc<App>>, Extension(me): Extension<Principal>, Json(b): Json<Email>) -> Res {
    let rt = runtime(&app)?;
    open_setup(&app, &me).await?;
    if !b.skip {
        let smtp = b.smtp.ok_or_else(|| fail(StatusCode::BAD_REQUEST, "Fill in the email settings, or skip."))?;
        super::routes_admin::save_smtp(&app, &rt, &me, smtp).await?;
    }
    run(&app, Some(me.user_id.clone()), |w| service::set_setup_step(w, 4)).await?;
    Ok(ok(json!({ "ok": true, "step": 4 })))
}

fn checklist(rt: &Runtime, two_factor: bool, people: usize) -> serde_json::Value {
    json!([
        { "id": "two_factor", "done": two_factor, "text": "Set up two-factor sign-in for your account." },
        { "id": "invite", "done": people > 1, "text": "Invite people: Admin, then Invites." },
        { "id": "claude", "done": false, "text": "Connect Claude: Settings, then Connect Claude." },
        { "id": "offsite", "done": false,
          "text": "Set up an off-server copy of the backups folder (restic or rclone; see the install guide). A copy on the same disk is not a backup." },
        { "id": "updates", "done": false,
          "text": "The update check is not in this build yet; watch the release notes for security fixes." },
        { "id": "address", "done": true, "text": format!("Teammates open {}.", rt.cfg.public_url) },
    ])
}

/// GET /api/server/setup/checks: Step 4's checks and checklist.
pub async fn checks(State(app): State<Arc<App>>, Extension(me): Extension<Principal>, headers: HeaderMap) -> Res {
    let rt = runtime(&app)?;
    owner_only(&me)?;
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let (rt2, dir) = (rt.clone(), app.dir.clone());
    let items = tokio::task::spawn_blocking(move || checks::setup_checks(&rt2, &dir, &host))
        .await
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let uid = me.user_id.clone();
    let (acct, users) = read(&app, move |c| Ok((store::account(c, &uid)?, store::users(c)?))).await?;
    let two = acct.is_some_and(|a| a.two_factor);
    let people = users.iter().filter(|u| u.account.can_sign_in).count();
    Ok(ok(json!({ "checks": items, "checklist": checklist(&rt, two, people) })))
}

/// POST /api/server/setup/finish: closes setup for good.
pub async fn finish(State(app): State<Arc<App>>, Extension(me): Extension<Principal>) -> Res {
    runtime(&app)?;
    open_setup(&app, &me).await?;
    run(&app, Some(me.user_id.clone()), service::finish_setup).await?;
    Ok(ok(json!({ "ok": true })))
}
