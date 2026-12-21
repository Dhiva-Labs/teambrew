//! /api/admin/...: people and roles, invites, reset links, sessions, email,
//! backups and the post-restore warning. The guard lets only owners and
//! admins in; the rules on whom an admin may change are here.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use super::auth;
use super::mail::{self, SmtpSettings};
use super::roles::{Principal, ProjectRole, WsRole};
use super::routes_auth::{Res, api_err, fail, ok, read, run, runtime, with_cookie};
use super::store::{self, ProjectGrant};
use super::{Runtime, backups, crypto, secrets, service};
use crate::api::App;
use crate::api::handlers::blocking;
use crate::service::Change;

/// GET /api/admin/overview: the admin page's banners and facts.
pub async fn overview(State(app): State<Arc<App>>, Extension(me): Extension<Principal>) -> Res {
    let rt = runtime(&app)?;
    let a2 = app.clone();
    let backups = tokio::task::spawn_blocking(move || backups::status(&a2, Utc::now()))
        .await
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let (notice, epoch, smtp, users, setup, info) = read(&app, |c| {
        Ok((
            store::setting(c, "restore_notice")?,
            store::epoch(c)?,
            store::setting(c, mail::SETTING)?,
            store::users(c)?,
            store::setup_state(c)?,
            crate::ops::file_info(c)?,
        ))
    })
    .await?;
    let no_2fa: Vec<&str> = users
        .iter()
        .filter(|u| {
            u.account.can_sign_in && !u.account.disabled && matches!(u.account.role.as_str(), "owner" | "admin")
        })
        .filter(|u| !u.account.two_factor)
        .map(|u| u.account.name.as_str())
        .collect();
    Ok(ok(json!({
        "backups": backups,
        "restore_notice": notice,
        "epoch": epoch,
        "email_configured": smtp.is_some(),
        "insecure_http": rt.cfg.insecure(),
        "public_url": rt.cfg.public_url,
        "instance_id": info.instance_id,
        "version": crate::ops::upgrade::VERSION,
        "admins_without_two_factor": no_2fa,
        "setup": setup,
        "me": { "id": me.user_id, "role": me.role.as_str() },
    })))
}

/// GET /api/admin/users
pub async fn users(State(app): State<Arc<App>>) -> Res {
    runtime(&app)?;
    Ok(ok(serde_json::to_value(read(&app, store::users).await?).unwrap_or_default()))
}

/// Who may change whom: the owner changes anyone but the owner; an admin
/// changes members and guests. Nobody changes themselves here.
async fn may_manage(app: &Arc<App>, me: &Principal, target: &str) -> Result<store::Account, axum::response::Response> {
    let t = target.to_string();
    let acct = read(app, move |c| store::account(c, &t))
        .await?
        .filter(|a| !a.deleted)
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "That person was not found."))?;
    if acct.id == me.user_id {
        return Err(fail(StatusCode::FORBIDDEN, "You can't change your own access here."));
    }
    let theirs = WsRole::parse(&acct.role).unwrap_or(WsRole::Guest);
    if theirs == WsRole::Owner {
        return Err(fail(StatusCode::FORBIDDEN, "The owner's access changes only from the server's shell."));
    }
    if theirs >= WsRole::Admin && me.role < WsRole::Owner {
        return Err(fail(StatusCode::FORBIDDEN, "Only the owner can change an admin."));
    }
    Ok(acct)
}

#[derive(Deserialize)]
pub struct RoleBody {
    role: String,
}

/// PATCH /api/admin/users/{id} {role}
pub async fn set_role(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Path(id): Path<String>,
    Json(b): Json<RoleBody>,
) -> Res {
    runtime(&app)?;
    may_manage(&app, &me, &id).await?;
    let role =
        WsRole::parse(&b.role).ok_or_else(|| fail(StatusCode::BAD_REQUEST, "The role is admin, member or guest."))?;
    if role >= WsRole::Admin && me.role < WsRole::Owner {
        return Err(fail(StatusCode::FORBIDDEN, "Only the owner can make someone an admin."));
    }
    run(&app, Some(me.user_id), move |w| service::set_role(w, &id, role)).await?;
    Ok(ok(json!({ "ok": true })))
}

/// POST /api/admin/users/{id}/disable: their sessions end at once.
pub async fn disable(State(app): State<Arc<App>>, Extension(me): Extension<Principal>, Path(id): Path<String>) -> Res {
    runtime(&app)?;
    may_manage(&app, &me, &id).await?;
    let id2 = id.clone();
    let admin = me.user_id.clone();
    let ended = run(&app, Some(me.user_id), move |w| service::set_disabled(w, &id2, true)).await?;
    // Their Google link: its events leave Google and its token is revoked
    // (best effort; the pusher retries one Google could not be told about).
    let app2 = app.clone();
    let actor = crate::service::Actor { user_id: Some(admin), via: crate::service::Via::Web, agent: None };
    let google =
        blocking(move || crate::features::calendar::disconnect_person(&app2, &actor, &id)).await.ok().flatten();
    Ok(ok(json!({
        "ok": true,
        "sessions_ended": ended,
        "google_waiting": google.is_some_and(|d| d.pending),
    })))
}

/// POST /api/admin/restore/revoke-tokens: "Revoke every API token and
/// calendar link" (D19): every API token and subscribe link ends in one
/// command, then every Google link is disconnected.
pub async fn revoke_tokens(State(app): State<Arc<App>>, Extension(me): Extension<Principal>) -> Res {
    runtime(&app)?;
    let admin = me.user_id.clone();
    let (tokens, feeds) = run(&app, Some(me.user_id), service::revoke_tokens_and_feeds).await?;
    let app2 = app.clone();
    let actor = crate::service::Actor { user_id: Some(admin), via: crate::service::Via::Web, agent: None };
    let google =
        blocking(move || crate::features::calendar::disconnect_all(&app2, &actor, "revoked")).await.unwrap_or_default();
    Ok(ok(json!({
        "ok": true,
        "tokens_revoked": tokens,
        "feeds_revoked": feeds,
        "google_disconnected": google.disconnected,
        "google_waiting": google.waiting_for_google,
    })))
}

/// GET /api/admin/connections: every member's OAuth connections, newest first.
pub async fn connections(State(app): State<Arc<App>>) -> Res {
    runtime(&app)?;
    let list = read(&app, |c| {
        let grants = crate::features::oauth::list_grants(c, None)?;
        let mut names = std::collections::HashMap::<String, String>::new();
        let mut stmt = c.prepare("SELECT id, name FROM user")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (id, name) = row?;
            names.insert(id, name);
        }
        let mut out = Vec::with_capacity(grants.len());
        for g in grants {
            let mut v = serde_json::to_value(&g)?;
            if let Some(m) = v.as_object_mut() {
                m.insert(
                    "user_name".into(),
                    json!(names.get(&g.user_id).cloned().unwrap_or_else(|| g.user_id.clone())),
                );
            }
            out.push(v);
        }
        Ok(out)
    })
    .await?;
    Ok(ok(json!({ "connections": list, "oauth": crate::features::oauth::engine(&app).is_some() })))
}

/// POST /api/admin/connections/{id}/disconnect: an admin ends any member's
/// OAuth connection. Every other member stays connected.
pub async fn disconnect_connection(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Path(id): Path<String>,
) -> Res {
    runtime(&app)?;
    run(&app, Some(me.user_id), move |w| {
        crate::features::ai::service::disconnect(w, &id, None, "disconnected by an admin")
    })
    .await?;
    Ok(ok(json!({ "ok": true })))
}

/// POST /api/admin/users/{id}/enable
pub async fn enable(State(app): State<Arc<App>>, Extension(me): Extension<Principal>, Path(id): Path<String>) -> Res {
    runtime(&app)?;
    may_manage(&app, &me, &id).await?;
    run(&app, Some(me.user_id), move |w| service::set_disabled(w, &id, false)).await?;
    Ok(ok(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct ProjectRoleBody {
    role: Option<String>,
}

/// PUT /api/admin/users/{id}/projects/{project_id} {role|null}
pub async fn set_project_role(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Path((id, project_id)): Path<(String, String)>,
    Json(b): Json<ProjectRoleBody>,
) -> Res {
    runtime(&app)?;
    let t = id.clone();
    let acct = read(&app, move |c| store::account(c, &t))
        .await?
        .filter(|a| !a.deleted)
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "That person was not found."))?;
    if WsRole::parse(&acct.role).unwrap_or(WsRole::Guest) >= WsRole::Admin
        && me.role < WsRole::Owner
        && acct.id != me.user_id
    {
        return Err(fail(StatusCode::FORBIDDEN, "Only the owner can change an admin."));
    }
    let role =
        match b.role.as_deref() {
            None | Some("") => None,
            Some(r) => Some(ProjectRole::parse(r).ok_or_else(|| {
                fail(StatusCode::BAD_REQUEST, "The project role is lead, editor, commenter or viewer.")
            })?),
        };
    let pid = crate::api::handlers::project_id(&app, project_id)
        .await
        .map_err(axum::response::IntoResponse::into_response)?;
    run(&app, Some(me.user_id), move |w| service::set_membership(w, &pid, &id, role)).await?;
    Ok(ok(json!({ "ok": true })))
}

#[derive(Deserialize, Default)]
pub struct ResetBody {
    #[serde(default)]
    clears_two_factor: bool,
}

/// POST /api/admin/users/{id}/reset-link: "Create reset link". The owner
/// recovers only from the shell (plan, section 8).
pub async fn reset_link(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Path(id): Path<String>,
    body: Option<Json<ResetBody>>,
) -> Res {
    let rt = runtime(&app)?;
    let acct = may_manage(&app, &me, &id).await?;
    if !acct.can_sign_in {
        return Err(fail(StatusCode::CONFLICT, "That person doesn't sign in yet; send them an invite instead."));
    }
    let clears = body.map(|b| b.0.clears_two_factor).unwrap_or(false);
    let token = crypto::new_token();
    let h = crypto::sha256_hex(&token);
    let expires = auth::iso(Utc::now() + Duration::hours(auth::RESET_HOURS));
    let e2 = expires.clone();
    run(&app, Some(me.user_id), move |w| service::create_reset_link(w, &id, &h, clears, &e2, None)).await?;
    Ok(ok(json!({ "link": rt.cfg.link(&format!("/signin#reset={token}")), "expires_at": expires, "name": acct.name })))
}

/// GET /api/admin/sessions: every signed-in device.
pub async fn sessions(State(app): State<Arc<App>>, Extension(me): Extension<Principal>) -> Res {
    runtime(&app)?;
    let list = read(&app, |c| store::sessions(c, None)).await?;
    let list: Vec<Value> = list
        .into_iter()
        .map(|s| {
            let current = me.session_id.as_deref() == Some(s.id.as_str());
            let mut v = serde_json::to_value(s).unwrap_or_default();
            v["current"] = json!(current);
            v
        })
        .collect();
    Ok(ok(json!(list)))
}

/// DELETE /api/admin/sessions/{id}
pub async fn end_session(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Path(id): Path<String>,
) -> Res {
    runtime(&app)?;
    let found = run(&app, Some(me.user_id), move |w| service::end_session(w, &id)).await?;
    if !found {
        return Err(fail(StatusCode::NOT_FOUND, "That session was not found."));
    }
    Ok(ok(json!({ "ok": true })))
}

/// POST /api/admin/sessions/sign-out-everyone: "Sign everyone out now"
/// (D19). Every session ends, this one too.
pub async fn sign_out_everyone(State(app): State<Arc<App>>, Extension(me): Extension<Principal>) -> Res {
    let rt = runtime(&app)?;
    let n = run(&app, Some(me.user_id), service::sign_out_everyone).await?;
    Ok(with_cookie(ok(json!({ "ended": n })), &auth::clear_cookie(&rt.cfg)))
}

fn invite_status(i: &store::InviteRow, now: &str) -> &'static str {
    if i.used_at.is_some() {
        "used"
    } else if i.revoked_at.is_some() {
        "revoked"
    } else if i.expires_at.as_str() <= now {
        "expired"
    } else {
        "open"
    }
}

/// GET /api/admin/invites
pub async fn invites(State(app): State<Arc<App>>) -> Res {
    runtime(&app)?;
    let list = read(&app, store::invites).await?;
    let now = crate::clock::now();
    let list: Vec<Value> = list
        .into_iter()
        .map(|i| {
            let status = invite_status(&i, &now);
            let mut v = serde_json::to_value(i).unwrap_or_default();
            v["status"] = json!(status);
            v
        })
        .collect();
    Ok(ok(json!(list)))
}

#[derive(Deserialize, Clone)]
pub struct InviteBody {
    role: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    claims_user_id: Option<String>,
    #[serde(default)]
    projects: Vec<ProjectGrant>,
    #[serde(default)]
    send_email: bool,
}

async fn make_invite(app: &Arc<App>, rt: &Arc<Runtime>, me: &Principal, b: InviteBody) -> Res {
    let role = WsRole::parse(&b.role)
        .filter(|r| *r != WsRole::Owner)
        .ok_or_else(|| fail(StatusCode::BAD_REQUEST, "The role is admin, member or guest."))?;
    if role >= WsRole::Admin && me.role < WsRole::Owner {
        return Err(fail(StatusCode::FORBIDDEN, "Only the owner can invite an admin."));
    }
    let token = crypto::new_token();
    let expires = auth::iso(Utc::now() + Duration::days(auth::INVITE_DAYS));
    let inv = service::NewInvite {
        token_hash: crypto::sha256_hex(&token),
        role,
        projects: b.projects.clone(),
        claims_user_id: b.claims_user_id.clone().filter(|s| !s.is_empty()),
        email: b.email.clone(),
        name: b.name.clone(),
        expires_at: expires.clone(),
    };
    let id = run(app, Some(me.user_id.clone()), move |w| service::create_invite(w, &inv)).await?;
    let link = rt.cfg.link(&format!("/signin#invite={token}"));
    let mut emailed = false;
    let mut email_error = None;
    let to = b.email.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    if b.send_email
        && let Some(to) = to
    {
        let (smtp, ws) =
            read(app, |c| Ok((store::setting(c, mail::SETTING)?, crate::service::query::workspace(c)?))).await?;
        match smtp.and_then(|v| serde_json::from_value::<SmtpSettings>(v).ok()) {
            None => email_error = Some("Email is not configured; copy the link and send it yourself.".to_string()),
            Some(s) => {
                let pw = rt.secrets().smtp_password;
                let (subject, body) =
                    mail::invite_text(&ws.map(|w| w.name).unwrap_or_default(), &me.name, &link, &expires[..10]);
                match tokio::task::spawn_blocking(move || mail::send(&s, pw.as_deref(), &to, &subject, &body)).await {
                    Ok(Ok(())) => {
                        emailed = true;
                        let id2 = id.clone();
                        run(app, Some(me.user_id.clone()), move |w| service::mark_invite_emailed(w, &id2)).await?;
                    }
                    Ok(Err(e)) => email_error = Some(e.to_string()),
                    Err(e) => email_error = Some(e.to_string()),
                }
            }
        }
    }
    let i2 = id.clone();
    let row = read(app, move |c| store::invite(c, &i2)).await?;
    Ok(ok(json!({ "invite": row, "link": link, "emailed": emailed, "email_error": email_error })))
}

/// POST /api/admin/invites: a single-use link for about 7 days, sent by
/// email when asked and email is set up.
pub async fn create_invite(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Json(b): Json<InviteBody>,
) -> Res {
    let rt = runtime(&app)?;
    make_invite(&app, &rt, &me, b).await
}

/// POST /api/admin/invites/{id}/revoke
pub async fn revoke_invite(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Path(id): Path<String>,
) -> Res {
    runtime(&app)?;
    run(&app, Some(me.user_id), move |w| service::revoke_invite(w, &id)).await?;
    Ok(ok(json!({ "ok": true })))
}

/// POST /api/admin/invites/{id}/reissue: withdraws the old link and makes
/// a new one with the same settings.
pub async fn reissue_invite(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Path(id): Path<String>,
) -> Res {
    let rt = runtime(&app)?;
    let i2 = id.clone();
    let old = read(&app, move |c| store::invite(c, &i2))
        .await?
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, "That invite was not found."))?;
    if old.used_at.is_some() {
        return Err(fail(StatusCode::CONFLICT, "That invite was already used."));
    }
    // Checked before the old link is withdrawn: an admin can't reissue an
    // invite they couldn't make.
    if WsRole::parse(&old.role).is_none_or(|r| r >= WsRole::Admin) && me.role < WsRole::Owner {
        return Err(fail(StatusCode::FORBIDDEN, "Only the owner can invite an admin."));
    }
    run(&app, Some(me.user_id.clone()), move |w| service::revoke_invite(w, &id)).await?;
    make_invite(
        &app,
        &rt,
        &me,
        InviteBody {
            role: old.role,
            email: old.email,
            name: old.name,
            claims_user_id: old.claims_user_id,
            projects: old.projects,
            send_email: false,
        },
    )
    .await
}

/// GET /api/admin/email: the settings, never the password.
pub async fn email(State(app): State<Arc<App>>) -> Res {
    let rt = runtime(&app)?;
    let s = read(&app, |c| store::setting(c, mail::SETTING)).await?;
    Ok(ok(json!({
        "configured": s.is_some(),
        "settings": s,
        "password_set": rt.secrets().smtp_password.is_some_and(|p| !p.is_empty()),
    })))
}

#[derive(Deserialize, Clone)]
pub struct SmtpBody {
    #[serde(default)]
    clear: bool,
    #[serde(default)]
    host: String,
    #[serde(default)]
    port: u16,
    #[serde(default)]
    security: String,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    from_address: String,
    #[serde(default)]
    from_name: Option<String>,
    /// None keeps the saved password (only while the host, port, security
    /// and username stay the same); an empty string removes it.
    #[serde(default)]
    password: Option<String>,
}

/// Saves the email settings (the password to the secrets file), logged
/// without the password.
pub async fn save_smtp(
    app: &Arc<App>,
    rt: &Arc<Runtime>,
    me: &Principal,
    b: SmtpBody,
) -> Result<(), axum::response::Response> {
    let old: Option<SmtpSettings> =
        read(app, |c| store::setting(c, mail::SETTING)).await?.and_then(|v| serde_json::from_value(v).ok());
    let new = if b.clear {
        None
    } else {
        let s = SmtpSettings {
            host: b.host.trim().to_string(),
            port: b.port,
            security: b.security.clone(),
            username: b.username.clone().map(|u| u.trim().to_string()).filter(|u| !u.is_empty()),
            from_address: b.from_address.trim().to_string(),
            from_name: b.from_name.clone().map(|u| u.trim().to_string()).filter(|u| !u.is_empty()),
        };
        s.check().map_err(api_err)?;
        Some(s)
    };
    let field = |s: &Option<SmtpSettings>, f: &str| -> Value {
        s.as_ref().and_then(|s| serde_json::to_value(s).ok()).map(|v| v[f].clone()).unwrap_or(Value::Null)
    };
    let mut shown: Vec<Change> = ["host", "port", "security", "username", "from_address", "from_name"]
        .iter()
        .filter_map(|f| {
            let (o, n) = (field(&old, f), field(&new, f));
            (o != n).then(|| Change { field: f.to_string(), old: o, new: n })
        })
        .collect();
    let had_pw = rt.secrets().smtp_password.is_some_and(|p| !p.is_empty());
    // The saved password goes only where it was typed for: a change of
    // host, port, security or username without typing it again removes it,
    // so no one can have the server sign in with it somewhere else.
    let target =
        |s: &Option<SmtpSettings>| s.as_ref().map(|s| (s.host.clone(), s.port, s.security.clone(), s.username.clone()));
    let moved = target(&old) != target(&new);
    let new_pw: Option<Option<String>> = match &b.password {
        _ if b.clear => Some(None),
        Some(p) => Some(Some(p.clone()).filter(|p| !p.is_empty())),
        None if had_pw && moved => Some(None),
        None => None,
    };
    if let Some(p) = &new_pw {
        let was = if had_pw { json!("set") } else { Value::Null };
        let now = if p.is_some() { json!(if had_pw { "changed" } else { "set" }) } else { Value::Null };
        if was != now || p.is_some() {
            shown.push(Change { field: "password".into(), old: was, new: now });
        }
        let mut s = rt.secrets.write().unwrap_or_else(|e| e.into_inner());
        let mut next = s.clone();
        next.smtp_password = p.clone();
        secrets::save(&app.dir, &next).map_err(api_err)?;
        *s = next;
    }
    let value = new.as_ref().map(|s| serde_json::to_value(s).unwrap_or_default());
    run(app, Some(me.user_id.clone()), move |w| match value {
        Some(v) => service::set_server_setting(w, mail::SETTING, &v, shown),
        None => {
            store::delete_setting(w.tx, mail::SETTING)?;
            if !shown.is_empty() {
                w.event("credential", mail::SETTING, None, "deleted", &shown)?;
            }
            Ok(())
        }
    })
    .await?;
    Ok(())
}

/// PUT /api/admin/email
pub async fn save_email(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Json(b): Json<SmtpBody>,
) -> Res {
    let rt = runtime(&app)?;
    save_smtp(&app, &rt, &me, b).await?;
    Ok(ok(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct TestBody {
    to: String,
}

/// POST /api/admin/email/test: sends one email with the saved settings.
pub async fn test_email(State(app): State<Arc<App>>, Json(b): Json<TestBody>) -> Res {
    let rt = runtime(&app)?;
    let s = read(&app, |c| store::setting(c, mail::SETTING))
        .await?
        .and_then(|v| serde_json::from_value::<SmtpSettings>(v).ok())
        .ok_or_else(|| fail(StatusCode::CONFLICT, "Save the email settings first."))?;
    let pw = rt.secrets().smtp_password;
    let url = rt.cfg.public_url.clone();
    let to = b.to;
    tokio::task::spawn_blocking(move || {
        mail::send(
            &s,
            pw.as_deref(),
            &to,
            "Teambrew test email",
            &format!("This is a test from the Teambrew server at {url}. Email works: invites can be sent by email.\n"),
        )
    })
    .await
    .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| fail(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(ok(json!({ "ok": true })))
}

/// POST /api/admin/backups/run: a backup now.
pub async fn backup_now(State(app): State<Arc<App>>) -> Res {
    runtime(&app)?;
    let a = app.clone();
    let r = tokio::task::spawn_blocking(move || backups::run_once(&a))
        .await
        .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(api_err)?;
    Ok(ok(json!({ "path": r.path.display().to_string(), "bytes": r.bytes })))
}

/// POST /api/admin/restore-notice/dismiss
pub async fn dismiss_restore_notice(State(app): State<Arc<App>>, Extension(me): Extension<Principal>) -> Res {
    runtime(&app)?;
    run(&app, Some(me.user_id), |w| {
        let had = store::setting(w.tx, "restore_notice")?;
        store::delete_setting(w.tx, "restore_notice")?;
        if let Some(h) = had {
            w.event(
                "credential",
                "restore_notice",
                None,
                "deleted",
                &[Change { field: "notice".into(), old: h, new: Value::Null }],
            )?;
        }
        Ok(())
    })
    .await?;
    Ok(ok(json!({ "ok": true })))
}
