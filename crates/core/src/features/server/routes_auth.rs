//! /api/auth/...: signing in (with the second factor), one's own account,
//! and the invite and reset links. Answers 404 on the desktop.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use super::auth::{self, Found};
use super::guard::Client;
use super::roles::{Principal, WsRole};
use super::service::{self, NewSession};
use super::{Runtime, crypto, limiter, secrets, store};
use crate::api::App;
use crate::api::handlers::{ApiError, blocking};
use crate::error::Error;
use crate::service::{Actor, Via, W};

pub(super) type Res = Result<Response, Response>;

pub(super) fn fail(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "error": msg.into() }))).into_response()
}

pub(super) fn ok(v: Value) -> Response {
    Json(v).into_response()
}

pub(super) fn runtime(app: &App) -> Result<Arc<Runtime>, Response> {
    super::runtime(app).ok_or_else(|| fail(StatusCode::NOT_FOUND, "This is not a team server."))
}

pub(super) fn api_err(e: Error) -> Response {
    ApiError(e).into_response()
}

/// Runs one command as `actor_id` (None: the system) on the web channel,
/// and tells live listeners.
pub(super) async fn run<T, F>(app: &Arc<App>, actor_id: Option<String>, f: F) -> Result<T, Response>
where
    T: serde::Serialize + serde::de::DeserializeOwned + Send + 'static,
    F: FnOnce(&mut W<'_>) -> crate::Result<T> + Send + 'static,
{
    let svc = app.service().ok_or_else(|| fail(StatusCode::SERVICE_UNAVAILABLE, "The workspace is not open."))?;
    let actor = Actor { user_id: actor_id, via: Via::Web, agent: None };
    let out = blocking(move || svc.command_outcome(&actor, None, f)).await.map_err(IntoResponse::into_response)?;
    if let Some(last) = out.events.last() {
        let _ = app.live.send(*last);
    }
    Ok(out.value)
}

pub(super) async fn read<T: Send + 'static>(
    app: &Arc<App>,
    f: impl FnOnce(&rusqlite::Connection) -> crate::Result<T> + Send + 'static,
) -> Result<T, Response> {
    let svc = app.service().ok_or_else(|| fail(StatusCode::SERVICE_UNAVAILABLE, "The workspace is not open."))?;
    blocking(move || svc.store().read(f)).await.map_err(IntoResponse::into_response)
}

/// Hashes a password behind the cap on hashes at once.
pub(super) async fn hash(rt: &Arc<Runtime>, pw: String) -> Result<String, Response> {
    crypto::check_password_rules(&pw).map_err(api_err)?;
    let _permit = rt.hashing.acquire().await.map_err(|_| fail(StatusCode::SERVICE_UNAVAILABLE, "Busy."))?;
    blocking(move || crypto::hash_password(&pw)).await.map_err(IntoResponse::into_response)
}

pub(super) async fn verify(rt: &Arc<Runtime>, pw: String, phc: String) -> bool {
    let Ok(_permit) = rt.hashing.acquire().await else { return false };
    tokio::task::spawn_blocking(move || crypto::verify_password(&pw, &phc)).await.unwrap_or(false)
}

pub(super) fn with_cookie(mut res: Response, cookie: &str) -> Response {
    if let Ok(v) = HeaderValue::from_str(cookie) {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    res
}

pub(super) fn ip_of(client: &Option<Extension<Client>>) -> Option<std::net::IpAddr> {
    client.as_ref().and_then(|c| c.0.ip)
}

/// One guess (a password, a code, a link's token), counted against its
/// limits before it is checked ([`limiter::Limiter::begin`]). It stays
/// counted when [`Attempt::failed`] says it was wrong; dropped otherwise (it
/// worked, or failed for another reason) it is taken back.
#[must_use]
pub(super) struct Attempt {
    rt: Arc<Runtime>,
    keys: Vec<String>,
    at: i64,
    wrong: bool,
}

impl Attempt {
    /// Starts one, or answers "Too many attempts".
    pub(super) fn begin(rt: &Arc<Runtime>, keys: &[(String, usize)]) -> Result<Attempt, Response> {
        let at = Utc::now().timestamp();
        let limits: Vec<(&str, usize)> = keys.iter().map(|(k, n)| (k.as_str(), *n)).collect();
        rt.limiter().begin(&limits, at).map_err(|w| fail(StatusCode::TOO_MANY_REQUESTS, limiter::wait_message(w)))?;
        Ok(Attempt { rt: rt.clone(), keys: keys.iter().map(|(k, _)| k.clone()).collect(), at, wrong: false })
    }

    /// It was a wrong guess: it stays counted.
    pub(super) fn failed(mut self) {
        self.wrong = true;
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if !self.wrong {
            let mut l = self.rt.limiter();
            for k in &self.keys {
                l.release(k, self.at);
            }
        }
    }
}

/// Starts a link check from this address (counted per address and in the
/// global budget), or refuses one that has failed too often.
pub(super) fn link_limit(rt: &Arc<Runtime>, ip: Option<std::net::IpAddr>) -> Result<Attempt, Response> {
    Attempt::begin(
        rt,
        &[
            (limiter::links_key(ip), limiter::LINKS_PER_ADDRESS),
            (limiter::LINKS_GLOBAL_KEY.to_string(), limiter::LINKS_GLOBAL),
        ],
    )
}

/// A new session's token and row, for a full session or one waiting for
/// its second factor.
pub(super) fn new_session(headers: &HeaderMap, ip: Option<std::net::IpAddr>, full: bool) -> (String, NewSession) {
    let token = crypto::new_token();
    let now = Utc::now();
    let s = NewSession {
        token_hash: crypto::sha256_hex(&token),
        device: auth::device_name(headers),
        ip: ip.map(|i| i.to_string()),
        stage: if full { "full" } else { "two_factor" },
        expires_at: if full {
            auth::session_expiry(now)
        } else {
            auth::iso(now + Duration::minutes(auth::TWO_FACTOR_MINUTES))
        },
    };
    (token, s)
}

pub(super) fn session_cookie(rt: &Runtime, token: &str, full: bool) -> String {
    let max = if full { auth::SESSION_DAYS * 86_400 } else { auth::TWO_FACTOR_MINUTES * 60 };
    auth::set_cookie(&rt.cfg, token, max)
}

#[derive(Deserialize)]
pub struct SignIn {
    email: String,
    password: String,
}

/// POST /api/auth/signin. Wrong email and wrong password look the same and
/// take the same time; both count against the account and the address.
pub async fn signin(
    State(app): State<Arc<App>>,
    client: Option<Extension<Client>>,
    headers: HeaderMap,
    Json(b): Json<SignIn>,
) -> Res {
    let rt = runtime(&app)?;
    let ip = ip_of(&client);
    let akey = limiter::account_key(&b.email);
    let attempt =
        Attempt::begin(&rt, &[(akey.clone(), limiter::PER_ACCOUNT), (limiter::address_key(ip), limiter::PER_ADDRESS)])?;
    let email = b.email.clone();
    let acct = read(&app, move |c| store::account_by_email(c, &email)).await?;
    let phc = acct.as_ref().and_then(|a| a.password_hash.clone()).unwrap_or_else(|| crypto::dummy_hash().to_string());
    let good = verify(&rt, b.password, phc).await && acct.as_ref().is_some_and(|a| a.password_hash.is_some());
    let Some(acct) = acct.filter(|_| good) else {
        attempt.failed();
        return Err(fail(StatusCode::UNAUTHORIZED, "That email and password don't match."));
    };
    rt.limiter().clear(&akey);
    drop(attempt);
    if acct.disabled {
        return Err(fail(StatusCode::FORBIDDEN, "This account is disabled. Ask your admin."));
    }
    let full = !acct.two_factor;
    let (token, s) = new_session(&headers, ip, full);
    let uid = acct.id.clone();
    run(&app, Some(acct.id.clone()), move |w| service::sign_in(w, &uid, &s)).await?;
    Ok(with_cookie(ok(json!({ "two_factor_required": !full })), &session_cookie(&rt, &token, full)))
}

#[derive(Deserialize)]
pub struct Code {
    code: String,
}

/// POST /api/auth/two-factor: the authenticator code, or a recovery code,
/// for a sign-in waiting for it.
pub async fn two_factor(State(app): State<Arc<App>>, headers: HeaderMap, Json(b): Json<Code>) -> Res {
    let rt = runtime(&app)?;
    let token =
        auth::cookie_token(&rt.cfg, &headers).ok_or_else(|| fail(StatusCode::UNAUTHORIZED, "Sign in first."))?;
    let now = Utc::now();
    let tok = token.clone();
    let found = read(&app, move |c| auth::lookup(c, &tok, now)).await?;
    let Found::TwoFactor(sess) = found else {
        return Err(fail(StatusCode::UNAUTHORIZED, "That sign-in has expired. Sign in again."));
    };
    let key = format!("2fa:{}", sess.user_id);
    let attempt = Attempt::begin(&rt, &[(key.clone(), limiter::PER_ACCOUNT)])?;
    let uid = sess.user_id.clone();
    let tf = read(&app, move |c| store::two_factor(c, &uid)).await?;
    let sec = rt.secrets();
    let mut step = None;
    let mut left = None;
    // A secret this server's secrets file can't open (a lost file, or a
    // restore without one) still leaves the recovery codes, which need no key.
    let mut unreadable = None;
    if let Some(sealed) = &tf.secret {
        match secrets::open(&sec, sealed) {
            Ok(secret) => step = crypto::totp_check(&secret, &b.code, now.timestamp(), tf.last_step),
            Err(e) => unreadable = Some(e),
        }
    }
    if step.is_none() {
        let h = crypto::recovery_hash(&b.code);
        if tf.recovery.iter().any(|r| crypto::same(r, &h)) {
            left = Some(tf.recovery.iter().filter(|r| !crypto::same(r, &h)).cloned().collect::<Vec<_>>());
        }
    }
    if step.is_none() && left.is_none() {
        attempt.failed();
        if let Some(e) = unreadable {
            return Err(fail(StatusCode::CONFLICT, format!("{e} Use one of your recovery codes, or ask your admin.")));
        }
        return Err(fail(
            StatusCode::UNAUTHORIZED,
            "That code didn't work. Check the time on your phone, or use a recovery code.",
        ));
    }
    rt.limiter().clear(&key);
    drop(attempt);
    let (sid, uid) = (sess.id.clone(), sess.user_id.clone());
    let exp = auth::session_expiry(now);
    let used_recovery = left.as_ref().map(Vec::len);
    run(&app, Some(sess.user_id.clone()), move |w| service::complete_two_factor(w, &sid, &uid, step, left, &exp))
        .await?;
    Ok(with_cookie(ok(json!({ "ok": true, "recovery_codes_left": used_recovery })), &session_cookie(&rt, &token, true)))
}

/// POST /api/auth/signout: ends this device's session.
pub async fn signout(State(app): State<Arc<App>>, headers: HeaderMap) -> Res {
    let rt = runtime(&app)?;
    if let Some(token) = auth::cookie_token(&rt.cfg, &headers) {
        let h = crypto::sha256_hex(&token);
        let sess = read(&app, move |c| store::session_by_hash(c, &h)).await?;
        if let Some(s) = sess {
            let id = s.id.clone();
            run(&app, Some(s.user_id), move |w| service::end_session(w, &id)).await?;
        }
    }
    Ok(with_cookie(ok(json!({ "ok": true })), &auth::clear_cookie(&rt.cfg)))
}

/// POST /api/auth/signout-everywhere: every session of mine, this one too.
pub async fn signout_everywhere(State(app): State<Arc<App>>, Extension(me): Extension<Principal>) -> Res {
    let rt = runtime(&app)?;
    let uid = me.user_id.clone();
    let n = run(&app, Some(me.user_id), move |w| service::end_sessions(w, Some(&uid), None)).await?;
    Ok(with_cookie(ok(json!({ "ended": n })), &auth::clear_cookie(&rt.cfg)))
}

/// GET /api/auth/me: who I am, and what the app should prompt me for.
pub async fn me(State(app): State<Arc<App>>, Extension(me): Extension<Principal>) -> Res {
    let rt = runtime(&app)?;
    let uid = me.user_id.clone();
    let (acct, setup, epoch, ws, restored) = read(&app, move |c| {
        Ok((
            store::account(c, &uid)?,
            store::setup_state(c)?,
            store::epoch(c)?,
            crate::service::query::workspace(c)?,
            store::setting(c, "restore_notice")?,
        ))
    })
    .await?;
    let acct = acct.ok_or_else(|| fail(StatusCode::UNAUTHORIZED, "Sign in first."))?;
    let admin = me.role >= WsRole::Admin;
    Ok(ok(json!({
        "user": { "id": acct.id, "name": acct.name, "colour": acct.colour, "email": acct.email, "role": acct.role },
        "two_factor": acct.two_factor,
        // Owners and admins are prompted, never forced (plan, section 8).
        "two_factor_prompt": admin && !acct.two_factor,
        "is_admin": admin,
        "session_id": me.session_id,
        "setup": setup,
        "epoch": epoch,
        "workspace": ws.map(|w| w.name),
        "server": { "public_url": rt.cfg.public_url, "insecure_http": rt.cfg.insecure() },
        // Everyone sees that changes after the backup are gone (plan, 9.6),
        // until an admin has reviewed the restore.
        "restored_from": restored.as_ref().and_then(|n| n.get("backup_time").cloned()),
    })))
}

/// GET /api/auth/sessions: my devices.
pub async fn my_sessions(State(app): State<Arc<App>>, Extension(me): Extension<Principal>) -> Res {
    runtime(&app)?;
    let uid = me.user_id.clone();
    let list = read(&app, move |c| store::sessions(c, Some(&uid))).await?;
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

/// DELETE /api/auth/sessions/{id}: signs out one of my devices.
pub async fn end_my_session(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Path(id): Path<String>,
) -> Res {
    runtime(&app)?;
    let uid = me.user_id.clone();
    let id2 = id.clone();
    let mine = read(&app, move |c| Ok(store::sessions(c, Some(&uid))?.into_iter().any(|s| s.id == id2))).await?;
    if !mine {
        return Err(fail(StatusCode::NOT_FOUND, "That session was not found."));
    }
    run(&app, Some(me.user_id), move |w| service::end_session(w, &id)).await?;
    Ok(ok(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct ChangePassword {
    current: String,
    new: String,
}

/// POST /api/auth/password: needs the current one; signs out my other
/// devices.
pub async fn change_password(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Json(b): Json<ChangePassword>,
) -> Res {
    let rt = runtime(&app)?;
    check_own_password(&app, &rt, &me, b.current).await?;
    let h = hash(&rt, b.new).await?;
    let (uid, keep) = (me.user_id.clone(), me.session_id.clone());
    run(&app, Some(me.user_id), move |w| {
        service::set_password(w, &uid, &h)?;
        service::end_sessions(w, Some(&uid), keep.as_deref())
    })
    .await?;
    Ok(ok(json!({ "ok": true })))
}

pub(super) async fn check_own_password(
    app: &Arc<App>,
    rt: &Arc<Runtime>,
    me: &Principal,
    pw: String,
) -> Result<(), Response> {
    let attempt = Attempt::begin(rt, &[(format!("pw:{}", me.user_id), limiter::PER_ACCOUNT)])?;
    let uid = me.user_id.clone();
    let acct = read(app, move |c| store::account(c, &uid)).await?;
    let phc = acct.and_then(|a| a.password_hash).unwrap_or_else(|| crypto::dummy_hash().to_string());
    if !verify(rt, pw, phc).await {
        attempt.failed();
        return Err(fail(StatusCode::FORBIDDEN, "That isn't your current password."));
    }
    Ok(())
}

/// POST /api/auth/two-factor/setup: a new authenticator secret to scan.
/// It works only after a code from it is confirmed.
pub async fn two_factor_setup(State(app): State<Arc<App>>, Extension(me): Extension<Principal>) -> Res {
    let rt = runtime(&app)?;
    // A session alone never swaps the authenticator: turning it off first
    // takes the password.
    let uid = me.user_id.clone();
    if read(&app, move |c| Ok(store::two_factor(c, &uid)?.secret.is_some())).await? {
        return Err(fail(
            StatusCode::CONFLICT,
            "Two-factor sign-in is already on. To use a new authenticator, turn it off first (that takes your password).",
        ));
    }
    let secret = crypto::new_totp_secret();
    let sealed = secrets::seal(&rt.secrets(), &secret);
    let uid = me.user_id.clone();
    let (acct, ws) = read(&app, move |c| Ok((store::account(c, &uid)?, crate::service::query::workspace(c)?))).await?;
    let account = acct.and_then(|a| a.email).unwrap_or_else(|| me.name.clone());
    let issuer = format!("Teambrew {}", ws.map(|w| w.name).unwrap_or_default()).trim().to_string();
    let uid = me.user_id.clone();
    run(&app, Some(me.user_id), move |w| service::start_two_factor(w, &uid, &sealed)).await?;
    Ok(ok(json!({
        "secret": crypto::base32(&secret),
        "uri": crypto::otpauth_uri(&issuer, &account, &secret),
    })))
}

/// POST /api/auth/two-factor/enable: confirms a code from the new secret,
/// and answers the recovery codes, shown once.
pub async fn two_factor_enable(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Json(b): Json<Code>,
) -> Res {
    let rt = runtime(&app)?;
    let uid = me.user_id.clone();
    let tf = read(&app, move |c| store::two_factor(c, &uid)).await?;
    let pending = tf.pending.ok_or_else(|| fail(StatusCode::CONFLICT, "Start setting up two-factor sign-in first."))?;
    let secret = secrets::open(&rt.secrets(), &pending).map_err(api_err)?;
    let step = crypto::totp_check(&secret, &b.code, Utc::now().timestamp(), None).ok_or_else(|| {
        fail(StatusCode::BAD_REQUEST, "That code didn't work. Check the time on your phone and try the next one.")
    })?;
    let codes = crypto::new_recovery_codes();
    let hashes: Vec<String> = codes.iter().map(|c| crypto::recovery_hash(c)).collect();
    let uid = me.user_id.clone();
    run(&app, Some(me.user_id), move |w| service::enable_two_factor(w, &uid, step, &hashes)).await?;
    Ok(ok(json!({ "recovery_codes": codes })))
}

#[derive(Deserialize)]
pub struct Password {
    password: String,
}

/// POST /api/auth/two-factor/disable: needs the password.
pub async fn two_factor_disable(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Json(b): Json<Password>,
) -> Res {
    let rt = runtime(&app)?;
    check_own_password(&app, &rt, &me, b.password).await?;
    let uid = me.user_id.clone();
    run(&app, Some(me.user_id), move |w| service::clear_two_factor(w, &uid)).await?;
    Ok(ok(json!({ "ok": true })))
}

/// POST /api/auth/two-factor/recovery-codes: a new set; the old ones stop
/// working.
pub async fn two_factor_new_codes(
    State(app): State<Arc<App>>,
    Extension(me): Extension<Principal>,
    Json(b): Json<Password>,
) -> Res {
    let rt = runtime(&app)?;
    check_own_password(&app, &rt, &me, b.password).await?;
    let uid = me.user_id.clone();
    let on = read(&app, move |c| Ok(store::two_factor(c, &uid)?.secret.is_some())).await?;
    if !on {
        return Err(fail(StatusCode::CONFLICT, "Two-factor sign-in is not on."));
    }
    let codes = crypto::new_recovery_codes();
    let hashes: Vec<String> = codes.iter().map(|c| crypto::recovery_hash(c)).collect();
    let uid = me.user_id.clone();
    run(&app, Some(me.user_id), move |w| service::set_recovery_codes(w, &uid, &hashes)).await?;
    Ok(ok(json!({ "recovery_codes": codes })))
}

#[derive(Deserialize)]
pub struct Token {
    token: String,
}

/// A link's token, refused before the database when it can't be ours, and
/// the check it starts.
fn token_hash(rt: &Arc<Runtime>, ip: Option<std::net::IpAddr>, token: &str) -> Result<(Attempt, String), Response> {
    let attempt = link_limit(rt, ip)?;
    if !crypto::token_shape_ok(token) {
        attempt.failed();
        return Err(fail(StatusCode::NOT_FOUND, "This link isn't valid. Check you copied all of it."));
    }
    Ok((attempt, crypto::sha256_hex(token)))
}

/// POST /api/auth/invite/check: what an invite offers, before accepting.
pub async fn invite_check(State(app): State<Arc<App>>, client: Option<Extension<Client>>, Json(b): Json<Token>) -> Res {
    let rt = runtime(&app)?;
    let ip = ip_of(&client);
    let (attempt, h) = token_hash(&rt, ip, &b.token)?;
    let (inv, ws, projects) = read(&app, move |c| {
        Ok((
            store::invite_by_hash(c, &h)?,
            crate::service::query::workspace(c)?,
            crate::service::query::projects(c, false)?,
        ))
    })
    .await?;
    let Some(inv) = inv else {
        attempt.failed();
        return Err(fail(StatusCode::NOT_FOUND, "This invite link isn't valid. Check you copied all of it."));
    };
    if let Some(why) =
        service::link_problem(inv.used_at.is_some(), inv.revoked_at.is_some(), &inv.expires_at, &crate::clock::now())
    {
        return Err(fail(StatusCode::GONE, why));
    }
    let grants: Vec<Value> = inv
        .projects
        .iter()
        .filter_map(|g| {
            projects
                .iter()
                .find(|p| p.id == g.project_id)
                .map(|p| json!({ "key": p.key, "name": p.name, "role": g.role }))
        })
        .collect();
    Ok(ok(json!({
        "workspace": ws.map(|w| w.name),
        "role": inv.role,
        "email": inv.email,
        "name": inv.name.or(inv.claims_name.clone()),
        "claims": inv.claims_name,
        "expires_at": inv.expires_at,
        "projects": grants,
        "invited_by": inv.created_by_name,
    })))
}

#[derive(Deserialize)]
pub struct Accept {
    token: String,
    name: String,
    email: String,
    password: String,
}

/// POST /api/auth/invite/accept: makes the account and signs it in.
pub async fn invite_accept(
    State(app): State<Arc<App>>,
    client: Option<Extension<Client>>,
    headers: HeaderMap,
    Json(b): Json<Accept>,
) -> Res {
    let rt = runtime(&app)?;
    let ip = ip_of(&client);
    let (attempt, h) = token_hash(&rt, ip, &b.token)?;
    let pw = hash(&rt, b.password).await?;
    let (token, s) = new_session(&headers, ip, true);
    let a = service::Acceptance { name: b.name, email: b.email, password_hash: pw, session: s };
    let res = run(&app, None, move |w| service::accept_invite(w, &h, &a)).await;
    match res {
        Ok((user_id, _)) => {
            Ok(with_cookie(ok(json!({ "ok": true, "user_id": user_id })), &session_cookie(&rt, &token, true)))
        }
        Err(e) => {
            if e.status() == StatusCode::NOT_FOUND {
                attempt.failed();
            }
            Err(e)
        }
    }
}

/// POST /api/auth/reset/check: whose reset link this is.
pub async fn reset_check(State(app): State<Arc<App>>, client: Option<Extension<Client>>, Json(b): Json<Token>) -> Res {
    let rt = runtime(&app)?;
    let ip = ip_of(&client);
    let (attempt, h) = token_hash(&rt, ip, &b.token)?;
    let found = read(&app, move |c| {
        let Some(r) = store::reset_by_hash(c, &h)? else { return Ok(None) };
        Ok(store::account(c, &r.user_id)?.map(|a| (r, a)))
    })
    .await?;
    let Some((r, a)) = found else {
        attempt.failed();
        return Err(fail(StatusCode::NOT_FOUND, "This reset link isn't valid. Check you copied all of it."));
    };
    if let Some(why) = service::link_problem(r.used_at.is_some(), false, &r.expires_at, &crate::clock::now()) {
        return Err(fail(StatusCode::GONE, why));
    }
    Ok(ok(json!({
        "name": a.name, "email": a.email, "clears_two_factor": r.clears_two_factor, "expires_at": r.expires_at,
    })))
}

#[derive(Deserialize)]
pub struct ResetAccept {
    token: String,
    password: String,
}

/// POST /api/auth/reset/accept: sets the new password. The person then
/// signs in with it; every old session has ended.
pub async fn reset_accept(
    State(app): State<Arc<App>>,
    client: Option<Extension<Client>>,
    Json(b): Json<ResetAccept>,
) -> Res {
    let rt = runtime(&app)?;
    let ip = ip_of(&client);
    let (attempt, h) = token_hash(&rt, ip, &b.token)?;
    let pw = hash(&rt, b.password).await?;
    match run(&app, None, move |w| service::use_reset_link(w, &h, &pw)).await {
        Ok(_) => Ok(ok(json!({ "ok": true }))),
        Err(e) => {
            if e.status() == StatusCode::NOT_FOUND {
                attempt.failed();
            }
            Err(e)
        }
    }
}
