//! /api/admin/keys/... and /api/admin/transfer-owner: the admin panel's
//! Keys and ownership (docs/OFFICE-SERVER.md). Every change here asks for a
//! fresh password, and the authenticator code when two-factor sign-in is
//! on, and is logged by what changed, never by a key.
//!
//! - the admin key: before setup it claims the server (setup_key); after
//!   setup a new one is the owner's recovery key, a 7-day reset link that
//!   also clears two-factor sign-in; a new one kills the old one at once
//! - the team CA and the instance key of an office LAN box: rotated with
//!   the same code as `crewline tls rotate-ca` / `rotate-instance-key`;
//!   the server then restarts itself to serve the new certificate
//! - ownership: handed to another member, the old owner becomes an admin

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::{Extension, Json};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::json;

use super::roles::{Principal, WsRole};
use super::routes_auth::{Attempt, Res, check_own_password, fail, ok, read, run, runtime};
use super::{crypto, limiter, secrets, service, setup_key, store};
use crate::api::App;
use crate::features::lan::host::is_lan_box;
use crate::features::lan::identity::{InstanceKey, b64};
use crate::features::lan::tls::{CaOptions, TlsManager};

/// How long an owner recovery key works.
pub const RECOVERY_DAYS: i64 = setup_key::TTL_DAYS;
/// The exit code that asks the service manager for a restart (systemd's
/// `Restart=on-failure` restarts on it; run by hand, start it again).
pub const RESTART_EXIT: i32 = 75;

#[derive(Deserialize)]
pub struct Confirm {
    #[serde(default)]
    password: String,
    #[serde(default)]
    code: Option<String>,
}

fn owner_only(me: &Principal) -> Result<(), axum::response::Response> {
    if me.role != WsRole::Owner {
        return Err(fail(StatusCode::FORBIDDEN, "Only the owner changes the server's keys and ownership."));
    }
    Ok(())
}

/// The password again, and the authenticator code when two-factor sign-in
/// is on (a recovery code does not count here).
async fn confirm(app: &Arc<App>, me: &Principal, c: &Confirm) -> Result<(), axum::response::Response> {
    let rt = runtime(app)?;
    if c.password.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "Type your password to confirm."));
    }
    check_own_password(app, &rt, me, c.password.clone()).await?;
    let uid = me.user_id.clone();
    let tf = read(app, move |x| store::two_factor(x, &uid)).await?;
    if let Some(sealed) = &tf.secret {
        let code = c.code.as_deref().map(str::trim).unwrap_or("");
        if code.is_empty() {
            return Err(fail(StatusCode::UNAUTHORIZED, "Type the code from your authenticator app to confirm."));
        }
        // The sign-in limiter's own budget for this account's codes.
        let key = format!("2fa:{}", me.user_id);
        let attempt = Attempt::begin(&rt, &[(key.clone(), limiter::PER_ACCOUNT)])?;
        let secret = secrets::open(&rt.secrets(), sealed).map_err(|e| fail(StatusCode::CONFLICT, e.to_string()))?;
        let Some(step) = crypto::totp_check(&secret, code, Utc::now().timestamp(), tf.last_step) else {
            attempt.failed();
            return Err(fail(
                StatusCode::UNAUTHORIZED,
                "That code didn't work. Check the time on your phone, and wait for a new code if you just used this one.",
            ));
        };
        drop(attempt);
        rt.limiter().clear(&key);
        let uid = me.user_id.clone();
        run(app, Some(me.user_id.clone()), move |w| service::use_totp_step(w, &uid, step)).await?;
    }
    Ok(())
}

/// GET /api/admin/keys: what keys this server has, by fingerprint.
pub async fn keys(State(app): State<Arc<App>>, Extension(me): Extension<Principal>) -> Res {
    let rt = runtime(&app)?;
    let (lan_box, recovery) = read(&app, |c| {
        let id = store::setting(c, service::RECOVERY_LINK_SETTING)?.and_then(|v| v.as_str().map(str::to_string));
        let live: Option<String> = match id {
            Some(id) => c
                .query_row("SELECT expires_at FROM reset_link WHERE id = ?1 AND used_at IS NULL", [&id], |r| {
                    r.get::<_, String>(0)
                })
                .ok(),
            None => None,
        };
        Ok((is_lan_box(c), live))
    })
    .await?;
    let dir = app.dir.clone();
    let tls = TlsManager::exists(&dir).then(|| TlsManager::open(&dir).ok()).flatten();
    let inst = InstanceKey::load(&dir).ok().map(|k| b64(&k.public_key()));
    let recovery = recovery.filter(|at| chrono::DateTime::parse_from_rfc3339(at).is_ok_and(|t| t > Utc::now()));
    Ok(ok(json!({
        "lan_box": lan_box,
        "public_url": rt.cfg.public_url,
        "can_change": me.role == WsRole::Owner,
        "ca": tls.as_ref().map(|t| json!({
            "fingerprint": t.ca_pin().display(),
            "sha256": t.ca_pin().to_hex(),
            "not_after": t.ca_not_after(),
            "certificate_sha256": crypto::hex(&setup_key::sha256(t.ca_der().as_ref())),
        })),
        "instance_key": inst,
        "key_exchange": crate::features::lan::pin::kx_names(),
        "admin_key": { "recovery_until": recovery },
    })))
}

/// POST /api/admin/keys/admin-key: a new admin key (the owner's recovery
/// key). Shown once; the old one stops working at once.
pub async fn new_admin_key(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Json(b): Json<Confirm>,
) -> Res {
    let rt = runtime(&app)?;
    owner_only(&me)?;
    confirm(&app, &me, &b).await?;
    let key = crypto::new_token();
    let h = crypto::sha256_hex(&key);
    let expires = super::auth::iso(Utc::now() + Duration::days(RECOVERY_DAYS));
    let (uid, e2) = (me.user_id.clone(), expires.clone());
    run(&app, Some(me.user_id.clone()), move |w| service::replace_recovery_link(w, &uid, &h, &e2)).await?;
    Ok(ok(json!({
        "ok": true,
        "key": key,
        "expires_at": expires,
        "link": rt.cfg.link(&format!("/signin#reset={key}")),
    })))
}

/// POST /api/admin/keys/rotate-ca: a new team CA (office LAN box only).
pub async fn rotate_ca(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Json(b): Json<Confirm>,
) -> Res {
    runtime(&app)?;
    owner_only(&me)?;
    lan_box_only(&app).await?;
    confirm(&app, &me, &b).await?;
    let dir = app.dir.clone();
    let (old, new) = tokio::task::spawn_blocking(move || -> crate::error::Result<(String, String)> {
        let cur = TlsManager::open(&dir)?;
        let names = cur.leaf_names();
        let old = cur.ca_pin().display();
        let m = TlsManager::create(&dir, &CaOptions::default())?;
        if !names.is_empty() {
            m.ensure_leaf(&names)?;
        }
        Ok((old, m.ca_pin().display()))
    })
    .await
    .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(super::routes_auth::api_err)?;
    let (o2, n2) = (old.clone(), new.clone());
    run(&app, Some(me.user_id.clone()), move |w| service::log_key_rotation(w, "ca_fingerprint", &o2, &n2)).await?;
    restart_soon();
    Ok(ok(json!({ "ok": true, "old_fingerprint": old, "fingerprint": new, "restarting": true })))
}

/// POST /api/admin/keys/rotate-instance-key: a new instance key (office LAN box only).
pub async fn rotate_instance_key(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Json(b): Json<Confirm>,
) -> Res {
    runtime(&app)?;
    owner_only(&me)?;
    lan_box_only(&app).await?;
    confirm(&app, &me, &b).await?;
    let dir = app.dir.clone();
    let (old, new) = tokio::task::spawn_blocking(move || -> crate::error::Result<(String, String)> {
        let old = InstanceKey::load(&dir).map(|k| b64(&k.public_key())).unwrap_or_default();
        let k = InstanceKey::rotate(&dir)?;
        Ok((old, b64(&k.public_key())))
    })
    .await
    .map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(super::routes_auth::api_err)?;
    let (o2, n2) = (old.clone(), new.clone());
    run(&app, Some(me.user_id.clone()), move |w| service::log_key_rotation(w, "instance_key", &o2, &n2)).await?;
    restart_soon();
    Ok(ok(json!({ "ok": true, "instance_key": new, "restarting": true })))
}

async fn lan_box_only(app: &Arc<App>) -> Result<(), axum::response::Response> {
    if !read(app, |c| Ok(is_lan_box(c))).await? {
        return Err(fail(StatusCode::CONFLICT, "Only an office LAN box (crewline init --lan) has its own team CA."));
    }
    Ok(())
}

/// The listener holds the old keys in memory: the process ends after the
/// answer is sent, and the service manager starts it again.
fn restart_soon() {
    if std::env::var_os("CREWLINE_NO_RESTART").is_some() {
        return;
    }
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        eprintln!("crewline: keys rotated; exiting so the service manager restarts with the new keys");
        std::process::exit(RESTART_EXIT);
    });
}

#[derive(Deserialize)]
pub struct Transfer {
    user_id: String,
    #[serde(flatten)]
    confirm: Confirm,
}

/// POST /api/admin/transfer-owner: hands ownership to another member.
pub async fn transfer_owner(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Json(b): Json<Transfer>,
) -> Res {
    runtime(&app)?;
    owner_only(&me)?;
    confirm(&app, &me, &b.confirm).await?;
    let (from, to) = (me.user_id.clone(), b.user_id.clone());
    run(&app, Some(me.user_id.clone()), move |w| service::transfer_ownership(w, &from, &to)).await?;
    Ok(ok(json!({ "ok": true })))
}
