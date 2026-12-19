//! The connect flow (section 8, section 10):
//! 1. The window asks to connect: Crewline makes a 256-bit single-use state
//!    (kept only as a hash) and a PKCE verifier, and answers Google's page
//!    address, with `access_type=offline` and `prompt=consent`, for the
//!    system browser (never an Electron window).
//! 2. Google sends the browser back: on a desktop to a one-time listener on
//!    127.0.0.1 (a random port; it answers only a GET on its exact path with
//!    the expected state, 404 to anything else, and closes on success or
//!    after 10 minutes); on a server to /api/calendar/google/callback.
//! 3. Crewline exchanges the code with the verifier, checks the granted
//!    scopes (without calendar.app.created it keeps nothing and says why)
//!    and the admin's domain, and holds the token in memory.
//! 4. The window that started asks "Connect <address>?"; only then is the
//!    link saved, its token encrypted.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::{Deserialize, Serialize};

use super::http::{Google, enc, id_claims};
use super::{GoogleState, SCOPE_CALENDAR, SCOPE_DRIVE};
use crate::api::{App, AppKind};
use crate::error::{Error, Result};
use crate::features::calendar::util;

/// How long a flow and its listener live.
pub const FLOW_LIFETIME: Duration = Duration::from_secs(600);
pub const LISTENER_PATH: &str = "/oauth/google";

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum FlowStatus {
    /// Waiting for Google's reply.
    Waiting,
    /// Google answered; the window asks "Connect <email>?".
    Confirm {
        email: String,
    },
    Failed {
        message: String,
    },
}

/// What a consent is for. Both use the same Google link (one per person):
/// Drive is added to it with incremental consent, asking Google for exactly
/// the scopes the link will use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Calendar,
    Drive,
}

impl Purpose {
    pub fn as_str(self) -> &'static str {
        match self {
            Purpose::Calendar => "calendar",
            Purpose::Drive => "drive",
        }
    }
}

pub struct Flow {
    pub user_id: String,
    pub purpose: Purpose,
    /// The scopes Google must grant for this consent to be kept.
    pub needed: Vec<&'static str>,
    /// The person already has a Google link: a token from this flow shares
    /// its grant (one per account and client at Google), so it is never
    /// revoked when the flow fails or ends, or the link's access would end too.
    /// Set at start when the person has a link, and decided again once Google
    /// says which account answered: another account's token has a grant of
    /// its own, and is revoked when it is not kept.
    pub keep_grant: bool,
    /// The account of the person's link, when they have one.
    pub link_email: Option<String>,
    /// On a team server, SHA-256 hex of the browser session cookie that started
    /// this flow, checked on callback to bind the callback to the same session.
    pub session_hash: Option<String>,
    pub state_hash: String,
    pub verifier: String,
    pub redirect_uri: String,
    pub selection: String,
    pub projects: Vec<String>,
    pub started: Instant,
    pub status: FlowStatus,
    /// The refresh token, in memory only until the person confirms.
    pub refresh_token: Option<String>,
    pub hd: Option<String>,
    pub access: Option<(String, u64)>,
    /// The scopes Google granted, once it answered.
    pub scopes: Option<String>,
    pub stop: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Flow {
    fn expired(&self) -> bool {
        self.started.elapsed() > FLOW_LIFETIME
    }
}

#[derive(Debug, Serialize)]
pub struct Started {
    pub flow_id: String,
    pub auth_url: String,
}

/// Starts connecting `user_id`'s Google Calendar.
pub async fn start(
    app: &Arc<App>,
    user_id: &str,
    session_hash: Option<String>,
    selection: &str,
    projects: Vec<String>,
) -> Result<Started> {
    start_for(app, user_id, session_hash, selection, projects, Purpose::Calendar).await
}

/// The scopes a consent asks for: openid and email, the purpose's own, and
/// those of what the person's link already uses, so the new token covers
/// everything the link does.
pub fn scopes_for(purpose: Purpose, link: Option<&super::push::Link>) -> Vec<&'static str> {
    let calendar = purpose == Purpose::Calendar || link.is_some_and(|l| l.calendar_on);
    let drive = purpose == Purpose::Drive || link.is_some_and(|l| l.drive_on);
    let mut out = Vec::new();
    if calendar {
        out.push(SCOPE_CALENDAR);
    }
    if drive {
        out.push(SCOPE_DRIVE);
    }
    out
}

/// Starts a consent for Calendar or Drive.
pub async fn start_for(
    app: &Arc<App>,
    user_id: &str,
    session_hash: Option<String>,
    selection: &str,
    projects: Vec<String>,
    purpose: Purpose,
) -> Result<Started> {
    let svc = app.service().ok_or_else(|| Error::Refused("Crewline is in recovery; restore first.".into()))?;
    crate::features::calendar::service::check_selection(selection, &projects)?;
    let dir = super::data_dir(svc.store());
    let uid = user_id.to_string();
    let st = &app.slices.calendar.google;
    let (client, (policy, _domain), link) = svc.store().read(|c| {
        Ok((super::client_for(c, &dir, app.kind, st)?, super::policy(c)?, super::push::link_of_user(c, &uid)?))
    })?;
    let client = client.ok_or_else(|| Error::Refused("Set up the Google client first".into()))?;
    if purpose == Purpose::Calendar {
        check_policy(app.kind, &policy, selection)?;
    }
    let needed = scopes_for(purpose, link.as_ref());
    let keep_grant = link.is_some();
    let link_email = link.as_ref().map(|l| l.google_email.clone());
    let state = util::new_secret()?;
    let verifier = util::new_secret()?;
    let challenge = util::b64url(&util::sha256(verifier.as_bytes()));
    let flow_id = util::new_secret()?;
    // One flow per person: end any earlier one (and its listener) first,
    // and give back at Google any token it held but never kept.
    let unkept = {
        let mut flows = st.flows.lock().unwrap_or_else(|e| e.into_inner());
        end_flows(&mut flows, |_, f| f.user_id == user_id || f.expired())
    };
    if !unkept.is_empty() {
        let app2 = app.clone();
        tokio::task::spawn_blocking(move || revoke_unkept(&app2.slices.calendar.google, unkept));
    }
    // Through the relay, Google sees the relay's client id, redirect address
    // and signed state; the server keeps its own state and the verifier.
    let mut client_id = client.client_id.clone();
    let mut google_state = state.clone();
    let (redirect_uri, stop) = match (app.kind, client.kind.as_str()) {
        (AppKind::Desktop, "desktop") => {
            let port = st.timing().listener_port.unwrap_or(0);
            let listener = bind(port).await?;
            let port = listener.local_addr()?.port();
            let (tx, rx) = tokio::sync::oneshot::channel();
            let app2 = app.clone();
            tokio::spawn(listen(app2, listener, rx));
            (format!("http://127.0.0.1:{port}{LISTENER_PATH}"), Some(tx))
        }
        (AppKind::Server, "web") if client.relay.is_some() => {
            let relay = client.relay.clone().unwrap_or_default();
            let server_url = client.public_url.clone().ok_or_else(|| {
                Error::Refused(
                    "This server's public address is not set, so Google can't send people back to it.".into(),
                )
            })?;
            super::check_public_url(&server_url)?;
            let (st2, s2) = (st.endpoints(), st.timing());
            let state2 = state.clone();
            let started =
                tokio::task::spawn_blocking(move || Google::new(st2, s2).relay_start(&relay, &server_url, &state2))
                    .await
                    .map_err(|e| Error::Refused(e.to_string()))?
                    .map_err(|e| {
                        Error::Refused(format!("Crewline couldn't start Google sign-in through Dhiva Labs' relay: {e}"))
                    })?;
            client_id = started.0;
            google_state = started.2;
            (started.1, None)
        }
        (AppKind::Server, "web") => {
            (client.web_redirect().ok_or_else(|| Error::Refused("The server's address is missing".into()))?, None)
        }
        (AppKind::Desktop, _) => {
            return Err(Error::Refused(
                "This Google client is a Web application client. On this computer, set up a Desktop app client (Only me).".into(),
            ));
        }
        (AppKind::Server, _) => {
            return Err(Error::Refused(
                "This Google client is a Desktop app client. A server needs a Web application client (My team).".into(),
            ));
        }
    };
    let ep = st.endpoints();
    let scope = needed.iter().copied().chain(["openid", "email"]).collect::<Vec<_>>().join(" ");
    let auth_url = format!(
        "{}?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256&access_type=offline&prompt=consent%20select_account&include_granted_scopes=true",
        ep.auth,
        enc(&client_id),
        enc(&redirect_uri),
        enc(&scope),
        enc(&google_state),
        enc(&challenge),
    );
    let mut flows = st.flows.lock().unwrap_or_else(|e| e.into_inner());
    flows.insert(
        flow_id.clone(),
        Flow {
            user_id: user_id.to_string(),
            purpose,
            needed,
            keep_grant,
            link_email,
            session_hash,
            state_hash: util::sha256_hex(&state),
            verifier,
            redirect_uri,
            selection: selection.to_string(),
            projects,
            started: Instant::now(),
            status: FlowStatus::Waiting,
            refresh_token: None,
            hd: None,
            access: None,
            scopes: None,
            stop,
        },
    );
    Ok(Started { flow_id, auth_url })
}

/// Binds the one-time listener on 127.0.0.1, on a free port. A fixed port
/// (tests only) may be held for a while by another program's connection, so
/// it is retried, then given up for a free one: the redirect address carries
/// whichever port was bound.
async fn bind(port: u16) -> Result<tokio::net::TcpListener> {
    if port != 0 {
        for _ in 0..100 {
            if let Ok(l) = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await {
                return Ok(l);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    Ok(tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?)
}

/// Who may connect what, by the admin's policy. On just this computer there
/// is no policy, and the owner chooses (section 8).
pub fn check_policy(kind: AppKind, policy: &str, selection: &str) -> Result<()> {
    if kind == AppKind::Desktop {
        return Ok(());
    }
    match (policy, selection) {
        ("off", _) => Err(Error::Refused("Your workspace's admin has turned Google Calendar off".into())),
        ("my_tasks", "projects") => {
            Err(Error::Refused("Your workspace's admin allows only My tasks in Google Calendar".into()))
        }
        _ => Ok(()),
    }
}

/// A flow's status, for the window that started it.
pub fn status(st: &GoogleState, flow_id: &str, user_id: &str) -> Result<FlowStatus> {
    let flows = st.flows.lock().unwrap_or_else(|e| e.into_inner());
    match flows.get(flow_id) {
        Some(f) if f.user_id == user_id && f.expired() => {
            Ok(FlowStatus::Failed { message: "Connecting took too long. Try again.".into() })
        }
        Some(f) if f.user_id == user_id => Ok(f.status.clone()),
        _ => Err(Error::NotFound("connection attempt")),
    }
}

/// Takes out the flows `end` picks, stops their listeners, and answers the
/// refresh tokens they held: Google gave them, but nobody confirmed them.
fn end_flows(flows: &mut HashMap<String, Flow>, end: impl Fn(&str, &Flow) -> bool) -> Vec<String> {
    let ids: Vec<String> = flows.iter().filter(|(id, f)| end(id, f)).map(|(id, _)| id.clone()).collect();
    let mut unkept = Vec::new();
    for id in ids {
        if let Some(mut f) = flows.remove(&id) {
            if let Some(s) = f.stop.take() {
                let _ = s.send(());
            }
            if !f.keep_grant {
                unkept.extend(f.refresh_token.take());
            }
        }
    }
    unkept
}

/// Revokes refresh tokens Crewline got but never kept, so an account the
/// person did not confirm (the wrong one, or an attempt that ended) keeps
/// no live grant, and none counts toward Google's limit of 100 tokens per
/// account and client. Best effort. Blocking.
pub fn revoke_unkept(st: &GoogleState, tokens: Vec<String>) {
    if tokens.is_empty() {
        return;
    }
    let g = Google::new(st.endpoints(), st.timing());
    for t in tokens {
        let _ = g.revoke(&t);
    }
}

/// "Cancel" at "Connect <address>?", or while waiting for Google: ends the
/// flow and revokes the token Google gave for it. Blocking.
pub fn cancel(st: &GoogleState, flow_id: &str, user_id: &str) {
    let unkept = {
        let mut flows = st.flows.lock().unwrap_or_else(|e| e.into_inner());
        end_flows(&mut flows, |id, f| id == flow_id && f.user_id == user_id)
    };
    revoke_unkept(st, unkept);
}

/// Ends connect attempts older than FLOW_LIFETIME and revokes their unkept
/// tokens (the worker runs this on each pass). Blocking.
pub fn sweep_expired(st: &GoogleState) {
    let unkept = {
        let mut flows = st.flows.lock().unwrap_or_else(|e| e.into_inner());
        end_flows(&mut flows, |_, f| f.expired())
    };
    revoke_unkept(st, unkept);
}

/// A confirmed flow, taken out to be saved.
pub struct Confirmed {
    pub purpose: Purpose,
    /// The scopes Google granted, space separated.
    pub scopes: String,
    pub selection: String,
    pub projects: Vec<String>,
    pub email: String,
    pub hd: Option<String>,
    pub refresh_token: String,
    pub access: Option<(String, u64)>,
}

/// Takes a confirmed flow out.
pub fn take_confirmed(st: &GoogleState, flow_id: &str, user_id: &str) -> Result<Confirmed> {
    let mut flows = st.flows.lock().unwrap_or_else(|e| e.into_inner());
    let ok = matches!(flows.get(flow_id), Some(f) if f.user_id == user_id && !f.expired() && matches!(f.status, FlowStatus::Confirm { .. }));
    if !ok {
        return Err(Error::Refused("There is nothing to confirm; connect again.".into()));
    }
    let f = flows.remove(flow_id).expect("checked above");
    let FlowStatus::Confirm { email } = f.status else { unreachable!() };
    let token = f.refresh_token.ok_or_else(|| Error::Refused("Google sent no refresh token; connect again.".into()))?;
    Ok(Confirmed {
        purpose: f.purpose,
        scopes: f.scopes.unwrap_or_default(),
        selection: f.selection,
        projects: f.projects,
        email,
        hd: f.hd,
        refresh_token: token,
        access: f.access,
    })
}

#[derive(Debug, Deserialize)]
pub struct Reply {
    pub state: Option<String>,
    pub code: Option<String>,
    pub error: Option<String>,
}

/// Which flow a reply belongs to, by its state's hash. None when no flow
/// waits for it (then the listener answers 404 and stays open). The state
/// is used up here, under the lock, so a second reply with it finds nothing
/// even while the first is still being exchanged.
fn flow_for(st: &GoogleState, state: &str) -> Option<String> {
    let h = util::sha256_hex(state);
    let mut flows = st.flows.lock().unwrap_or_else(|e| e.into_inner());
    let (id, f) = flows.iter_mut().find(|(_, f)| {
        use subtle::ConstantTimeEq;
        !f.state_hash.is_empty()
            && bool::from(f.state_hash.as_bytes().ct_eq(h.as_bytes()))
            && matches!(f.status, FlowStatus::Waiting)
            && !f.expired()
    })?;
    f.state_hash = String::new();
    Some(id.clone())
}

/// Sets a flow's status. When the flow has ended meanwhile (cancelled or
/// replaced while Google's reply was being exchanged), answers the refresh
/// token it was handed, for `revoke_unkept`.
fn set_status(st: &GoogleState, flow_id: &str, status: FlowStatus, tokens: Option<Granted>) -> Option<String> {
    let mut flows = st.flows.lock().unwrap_or_else(|e| e.into_inner());
    let Some(f) = flows.get_mut(flow_id) else { return tokens.filter(|t| !t.keep_grant).map(|t| t.refresh) };
    f.status = status;
    // The state is single-use: a second reply with it finds nothing.
    f.state_hash = String::new();
    if let Some(t) = tokens {
        f.keep_grant = t.keep_grant;
        f.refresh_token = Some(t.refresh);
        f.hd = t.hd;
        f.access = Some((t.access, t.expires_in));
        f.scopes = Some(t.scopes);
    }
    if let Some(s) = f.stop.take() {
        let _ = s.send(());
    }
    None
}

/// What Google granted for a flow, held until the person confirms.
struct Granted {
    email: String,
    refresh: String,
    access: String,
    expires_in: u64,
    hd: Option<String>,
    scopes: String,
    keep_grant: bool,
}

/// Plain words for a scope Google did not grant.
fn missing_scope_message(scope: &str) -> &'static str {
    if scope == SCOPE_DRIVE {
        "Google Drive access was not allowed on Google's page, so Crewline kept nothing new. Connect again and leave the box for the files Crewline makes ticked."
    } else {
        "Google Calendar access was not allowed on Google's page, so Crewline kept nothing. Connect again and leave the box for Crewline's own calendars ticked."
    }
}

/// Handles Google's reply for a flow: exchange, scope and domain checks.
/// Answers the message for the browser tab.
pub async fn handle_reply(app: &Arc<App>, flow_id: &str, reply: Reply) -> String {
    let st = &app.slices.calendar.google;
    let (verifier, redirect_uri, needed, keep_grant, link_email) = {
        let flows = st.flows.lock().unwrap_or_else(|e| e.into_inner());
        match flows.get(flow_id) {
            Some(f) => {
                (f.verifier.clone(), f.redirect_uri.clone(), f.needed.clone(), f.keep_grant, f.link_email.clone())
            }
            None => return "This connection attempt has ended. Start again in Crewline.".into(),
        }
    };
    if let Some(e) = reply.error {
        let message = if e == "access_denied" {
            "You cancelled on Google's page, so nothing was connected.".to_string()
        } else {
            format!("Google did not connect ({e}).")
        };
        set_status(st, flow_id, FlowStatus::Failed { message: message.clone() }, None);
        return message;
    }
    let Some(code) = reply.code else {
        set_status(st, flow_id, FlowStatus::Failed { message: "Google sent no code.".into() }, None);
        return "Google sent no code. Start again in Crewline.".into();
    };
    let Some(svc) = app.service() else { return "Crewline is in recovery.".into() };
    let app2 = app.clone();
    let result = tokio::task::spawn_blocking(move || -> std::result::Result<Granted, String> {
        let st = &app2.slices.calendar.google;
        let dir = super::data_dir(svc.store());
        let (client, (_policy, domain)) = svc
            .store()
            .read(|c| Ok((super::client_for(c, &dir, app2.kind, st)?, super::policy(c)?)))
            .map_err(|e| e.to_string())?;
        let client = client.ok_or("The Google client was removed.")?;
        let g = Google::new(st.endpoints(), st.timing());
        let t = g.exchange(&client, &code, &verifier, &redirect_uri).map_err(|e| e.to_string())?;
        // Never revoke when the person already has a link: this token
        // shares its grant, and a revoke would end the link's access too.
        let give_back = |token: &str| {
            if !keep_grant {
                let _ = g.revoke(token);
            }
        };
        let granted: Vec<&str> = t.scope.split_whitespace().collect();
        if let Some(missing) = needed.iter().find(|s| !granted.contains(s)) {
            give_back(t.refresh_token.as_deref().unwrap_or(&t.access_token));
            return Err(missing_scope_message(missing).into());
        }
        let Some(refresh) = t.refresh_token.clone() else {
            give_back(&t.access_token);
            return Err("Google sent no refresh token, so Crewline kept nothing. Connect again.".into());
        };
        let claims = t.id_token.as_deref().and_then(id_claims).unwrap_or_default();
        let email = claims["email"].as_str().unwrap_or("").to_string();
        if email.is_empty() {
            give_back(&refresh);
            return Err("Google did not say which account this is, so Crewline kept nothing.".into());
        }
        if !super::domain_ok(domain.as_deref(), &email, claims["hd"].as_str()) {
            // Another account than the link's has a grant of its own.
            let _ = g.revoke(&refresh);
            return Err(format!(
                "Your workspace allows only Google accounts at {}; {email} is not one, so Crewline kept nothing.",
                domain.unwrap_or_default()
            ));
        }
        let hd = claims["hd"].as_str().map(str::to_string);
        // Only a token of the link's own account shares its grant.
        let keep_grant = link_email.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(&email));
        Ok(Granted {
            email,
            refresh,
            access: t.access_token,
            expires_in: t.expires_in,
            hd,
            scopes: granted.join(" "),
            keep_grant,
        })
    })
    .await
    .unwrap_or_else(|e| Err(format!("worker failed: {e}")));
    match result {
        Ok(granted) => {
            let email = granted.email.clone();
            let confirm = FlowStatus::Confirm { email: email.clone() };
            if let Some(unkept) = set_status(st, flow_id, confirm, Some(granted)) {
                let app2 = app.clone();
                let _ = tokio::task::spawn_blocking(move || revoke_unkept(&app2.slices.calendar.google, vec![unkept]))
                    .await;
                return "This connection attempt has ended, so Crewline kept nothing. Start again in Crewline.".into();
            }
            format!("Crewline is connected to {email}. You can close this tab and go back to Crewline.")
        }
        Err(message) => {
            set_status(st, flow_id, FlowStatus::Failed { message: message.clone() }, None);
            message
        }
    }
}

/// The page shown in the browser tab after Google's reply.
pub fn reply_page(message: &str) -> Response {
    let esc = crate::features::server::markdown::to_safe_html(message);
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>Crewline</title>\
         <body style=\"font:15px system-ui,sans-serif;max-width:560px;margin:60px auto;padding:0 20px;color:#1c1b19;background:#f6f4ef\">\
         <h1 style=\"font-size:20px\">Crewline and Google Calendar</h1>{esc}</body>"
    );
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'"),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        body,
    )
        .into_response()
}

/// The one-time listener: one exact path, the expected state, nothing else.
async fn listen(app: Arc<App>, listener: tokio::net::TcpListener, stop: tokio::sync::oneshot::Receiver<()>) {
    let router = Router::new()
        .route(LISTENER_PATH, get(loopback_reply))
        .fallback(|| async { (StatusCode::NOT_FOUND, "Not found") })
        .with_state(app);
    let _ = axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = stop => {},
                _ = tokio::time::sleep(FLOW_LIFETIME) => {},
            }
        })
        .await;
}

async fn loopback_reply(State(app): State<Arc<App>>, Query(r): Query<Reply>) -> Response {
    let Some(flow_id) = r.state.as_deref().and_then(|s| flow_for(&app.slices.calendar.google, s)) else {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    };
    let msg = handle_reply(&app, &flow_id, r).await;
    reply_page(&msg)
}

pub const FLOW_COOKIE: &str = "crewline_gcal_flow";

pub fn flow_set_cookie(nonce: &str, secure: bool) -> String {
    let sec = if secure { "; Secure" } else { "" };
    format!("{FLOW_COOKIE}={nonce}; HttpOnly; SameSite=Lax; Path=/api/calendar/google/callback; Max-Age=600{sec}")
}

fn flow_clear_cookie(secure: bool) -> String {
    let sec = if secure { "; Secure" } else { "" };
    format!("{FLOW_COOKIE}=; HttpOnly; SameSite=Lax; Path=/api/calendar/google/callback; Max-Age=0{sec}")
}

fn flow_cookie_value(headers: &axum::http::HeaderMap) -> Option<String> {
    for hv in headers.get_all(header::COOKIE) {
        let Ok(s) = hv.to_str() else { continue };
        for part in s.split(';') {
            if let Some((k, v)) = part.trim().split_once('=')
                && k.trim() == FLOW_COOKIE
                && !v.trim().is_empty()
            {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

enum FlowLookup {
    Ok(String),
    WrongSession,
    NotFound,
}

/// Checks state AND (when bound) session cookie hash in one lock before
/// consuming `state_hash`, so a wrong-session hit never burns the single-use
/// state of a legitimate in-progress flow.
fn flow_for_bound(st: &GoogleState, state: &str, cookie_hash: Option<&str>) -> FlowLookup {
    let h = util::sha256_hex(state);
    let mut flows = st.flows.lock().unwrap_or_else(|e| e.into_inner());
    let Some((id, f)) = flows.iter_mut().find(|(_, f)| {
        use subtle::ConstantTimeEq;
        !f.state_hash.is_empty()
            && bool::from(f.state_hash.as_bytes().ct_eq(h.as_bytes()))
            && matches!(f.status, FlowStatus::Waiting)
            && !f.expired()
    }) else {
        return FlowLookup::NotFound;
    };
    if let Some(expected_hash) = f.session_hash.as_deref() {
        let matched = cookie_hash.is_some_and(|got| crate::features::server::crypto::same(got, expected_hash));
        if !matched {
            return FlowLookup::WrongSession;
        }
    }
    f.state_hash = String::new();
    FlowLookup::Ok(id.clone())
}

/// The server's callback route (`GET /api/calendar/google/callback`).
pub async fn callback(app: &Arc<App>, headers: &axum::http::HeaderMap, r: Reply) -> Response {
    let cookie_hash = if app.kind == AppKind::Server {
        flow_cookie_value(headers).map(|v| crate::features::server::crypto::sha256_hex(&v))
    } else {
        None
    };
    let Some(state) = r.state.as_deref() else {
        return reply_page("This link has expired or was already used. Start again in Crewline.");
    };
    let flow_id = match flow_for_bound(&app.slices.calendar.google, state, cookie_hash.as_deref()) {
        FlowLookup::Ok(id) => id,
        FlowLookup::WrongSession => {
            return reply_page("Start Google Calendar sign-in from the same browser session in Crewline.");
        }
        FlowLookup::NotFound => {
            return reply_page("This link has expired or was already used. Start again in Crewline.");
        }
    };
    let msg = handle_reply(app, &flow_id, r).await;
    let mut res = reply_page(&msg);
    if app.kind == AppKind::Server {
        let secure = crate::features::server::runtime(app).is_some_and(|rt| rt.cfg.public_url.starts_with("https://"));
        if let Ok(hv) = axum::http::HeaderValue::from_str(&flow_clear_cookie(secure)) {
            res.headers_mut().append(header::SET_COOKIE, hv);
        }
    }
    res
}
