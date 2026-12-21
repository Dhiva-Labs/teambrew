//! Google Calendar (D23, section 8) against a fake Google: OAuth (auth page,
//! token endpoint with PKCE, refresh, revoke, ID tokens) and the Calendar
//! API (calendars, events, tagged lists, 409 on a used event id, 429).
//!
//! Covers the one-time listener's rules, the granted-scope check, the
//! "Connect <address>?" step, encrypted tokens, the first push, incremental
//! pushes (task edits, a project key rename, deletions), "Check now" putting
//! back what was changed in Google and leaving hand-made events, the seq
//! cursor check, backoff, "Reconnect Google", the fence, a calendar deleted
//! in Google, the server callback, the admin policy and domain, and
//! Disconnect.

mod common;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use teambrew_core::api::{self, App, AppKind, Mode};
use teambrew_core::features::calendar::google::{self, Endpoints, Timing, oauth, push};
use teambrew_core::features::calendar::{export, service as cal, util};
use teambrew_core::service::project::{self, NewProject};
use teambrew_core::service::task::{self, NewTask};
use teambrew_core::service::{Actor, Service};

const CLIENT_ID: &str = "fake-client.apps.googleusercontent.com";
const CLIENT_SECRET: &str = "GOCSPX-fake-desktop-secret";

// ---- The fake Google ----

#[derive(Default)]
struct Fake {
    /// code -> (challenge, redirect_uri, scope)
    codes: HashMap<String, (String, String)>,
    /// refresh token -> revoked
    refresh: HashMap<String, bool>,
    /// access token -> refresh token it came from
    access: HashMap<String, String>,
    revoked_access: HashSet<String>,
    calendars: BTreeMap<String, Cal>,
    n: u64,
    next_email: String,
    next_hd: Option<String>,
    next_scope: String,
    deny: bool,
    rate_limit: u32,
    requests: u64,
    token_requests: Vec<String>,
    /// The port the fake listens on.
    port: u16,
    /// Sync tokens from before this counter are gone (410), as Google
    /// forgets old ones.
    sync_floor: u64,
    /// Event writes Teambrew made (insert, update, delete).
    event_writes: u64,
}

#[derive(Default, Clone)]
struct Cal {
    summary: String,
    description: String,
    events: BTreeMap<String, Value>,
    /// When each event last changed, by the fake's counter, for sync tokens.
    changed: BTreeMap<String, u64>,
}

type FakeState = Arc<Mutex<Fake>>;

fn b64(v: &Value) -> String {
    util::b64url(v.to_string().as_bytes())
}

async fn auth(State(f): State<FakeState>, Query(q): Query<HashMap<String, String>>) -> Response {
    let mut f = f.lock().unwrap();
    for (k, v) in [("response_type", "code"), ("code_challenge_method", "S256"), ("access_type", "offline")] {
        assert_eq!(q.get(k).map(String::as_str), Some(v), "{k}");
    }
    // Consent is forced (a refresh token every time) and Google shows its account picker.
    let prompt: Vec<&str> = q.get("prompt").map(|p| p.split(' ').collect()).unwrap_or_default();
    assert!(prompt.contains(&"consent") && prompt.contains(&"select_account"), "prompt");
    assert_eq!(q["client_id"], CLIENT_ID);
    assert!(q["scope"].split(' ').any(|s| s == "https://www.googleapis.com/auth/calendar.app.created"));
    assert!(q["scope"].split(' ').any(|s| s == "openid") && q["scope"].split(' ').any(|s| s == "email"));
    let redirect = q["redirect_uri"].clone();
    let state = q["state"].clone();
    let loc = if f.deny {
        format!("{redirect}?error=access_denied&state={}", google::http::enc(&state))
    } else {
        f.n += 1;
        let code = format!("code-{}", f.n);
        f.codes.insert(code.clone(), (q["code_challenge"].clone(), redirect.clone()));
        format!("{redirect}?code={code}&state={}&scope=x", google::http::enc(&state))
    };
    (StatusCode::FOUND, [(header::LOCATION, loc)]).into_response()
}

fn bad(status: StatusCode, err: &str) -> Response {
    (status, Json(json!({ "error": err }))).into_response()
}

async fn token(State(f): State<FakeState>, Form(p): Form<HashMap<String, String>>) -> Response {
    let mut f = f.lock().unwrap();
    f.token_requests.push(p["grant_type"].clone());
    if p.get("client_id").map(String::as_str) != Some(CLIENT_ID)
        || p.get("client_secret").map(String::as_str) != Some(CLIENT_SECRET)
    {
        return bad(StatusCode::UNAUTHORIZED, "invalid_client");
    }
    f.n += 1;
    let n = f.n;
    match p["grant_type"].as_str() {
        "authorization_code" => {
            let Some((challenge, redirect)) = f.codes.remove(&p["code"]) else {
                return bad(StatusCode::BAD_REQUEST, "invalid_grant");
            };
            let verifier = &p["code_verifier"];
            if util::b64url(&util::sha256(verifier.as_bytes())) != challenge {
                return bad(StatusCode::BAD_REQUEST, "invalid_grant");
            }
            if p["redirect_uri"] != redirect {
                return bad(StatusCode::BAD_REQUEST, "redirect_uri_mismatch");
            }
            let refresh = format!("1//refresh-{n}");
            let access = format!("ya29.access-{n}");
            f.refresh.insert(refresh.clone(), false);
            f.access.insert(access.clone(), refresh.clone());
            let mut claims =
                json!({ "iss": "https://accounts.google.com", "email": f.next_email, "email_verified": true });
            if let Some(hd) = &f.next_hd {
                claims["hd"] = json!(hd);
            }
            let id_token = format!("{}.{}.sig", b64(&json!({"alg": "RS256"})), b64(&claims));
            Json(json!({
                "access_token": access, "refresh_token": refresh, "expires_in": 3599,
                "scope": f.next_scope, "token_type": "Bearer", "id_token": id_token,
            }))
            .into_response()
        }
        "refresh_token" => {
            let r = p["refresh_token"].clone();
            if f.refresh.get(&r) != Some(&false) {
                return bad(StatusCode::BAD_REQUEST, "invalid_grant");
            }
            let access = format!("ya29.access-{n}");
            f.access.insert(access.clone(), r);
            Json(json!({ "access_token": access, "expires_in": 3599, "scope": f.next_scope, "token_type": "Bearer" }))
                .into_response()
        }
        _ => bad(StatusCode::BAD_REQUEST, "unsupported_grant_type"),
    }
}

async fn revoke(State(f): State<FakeState>, Form(p): Form<HashMap<String, String>>) -> Response {
    let mut f = f.lock().unwrap();
    let t = p["token"].clone();
    if let Some(r) = f.refresh.get_mut(&t) {
        *r = true;
    } else if f.access.contains_key(&t) {
        f.revoked_access.insert(t);
    } else {
        return bad(StatusCode::BAD_REQUEST, "invalid_token");
    }
    StatusCode::OK.into_response()
}

/// The checks every Calendar call goes through: rate limit, bearer token.
fn gate(f: &mut Fake, h: &HeaderMap) -> Option<Response> {
    f.requests += 1;
    if f.rate_limit > 0 {
        f.rate_limit -= 1;
        return Some(
            (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error": {"message": "Rate Limit Exceeded"}}))).into_response(),
        );
    }
    let t = h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    let ok = f.access.get(t).is_some_and(|r| f.refresh.get(r) == Some(&false)) && !f.revoked_access.contains(t);
    if !ok {
        return Some(
            (StatusCode::UNAUTHORIZED, Json(json!({"error": {"message": "Invalid Credentials"}}))).into_response(),
        );
    }
    None
}

async fn create_cal(State(f): State<FakeState>, h: HeaderMap, Json(b): Json<Value>) -> Response {
    let mut f = f.lock().unwrap();
    if let Some(r) = gate(&mut f, &h) {
        return r;
    }
    f.n += 1;
    let id = format!("c{}@group.calendar.google.com", f.n);
    let cal = Cal {
        summary: b["summary"].as_str().unwrap_or_default().into(),
        description: b["description"].as_str().unwrap_or_default().into(),
        events: BTreeMap::new(),
        changed: BTreeMap::new(),
    };
    f.calendars.insert(id.clone(), cal);
    Json(json!({ "id": id, "summary": b["summary"], "description": b["description"] })).into_response()
}

async fn one_cal(
    State(f): State<FakeState>,
    h: HeaderMap,
    method: axum::http::Method,
    Path(id): Path<String>,
    body: Option<Json<Value>>,
) -> Response {
    let mut f = f.lock().unwrap();
    if let Some(r) = gate(&mut f, &h) {
        return r;
    }
    let Some(cal) = f.calendars.get_mut(&id) else { return bad(StatusCode::NOT_FOUND, "notFound") };
    if method == axum::http::Method::PATCH {
        let b = body.map(|Json(b)| b).unwrap_or_default();
        if let Some(s) = b["summary"].as_str() {
            cal.summary = s.into();
        }
        if let Some(s) = b["description"].as_str() {
            cal.description = s.into();
        }
    }
    Json(json!({ "id": id, "summary": cal.summary, "description": cal.description })).into_response()
}

async fn events_of(
    State(f): State<FakeState>,
    h: HeaderMap,
    method: axum::http::Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    body: Option<Json<Value>>,
) -> Response {
    let mut f = f.lock().unwrap();
    if let Some(r) = gate(&mut f, &h) {
        return r;
    }
    f.n += 1;
    let n = f.n;
    let floor = f.sync_floor;
    if method != axum::http::Method::GET {
        f.event_writes += 1;
    }
    let Some(cal) = f.calendars.get_mut(&id) else { return bad(StatusCode::NOT_FOUND, "notFound") };
    if method == axum::http::Method::GET {
        if let Some(p) = q.get("privateExtendedProperty") {
            // Google refuses a sync token with a property filter.
            if q.contains_key("syncToken") {
                return bad(StatusCode::BAD_REQUEST, "invalid");
            }
            let (k, v) = p.split_once('=').unwrap();
            let items: Vec<Value> = cal
                .events
                .values()
                .filter(|e| e["status"] != "cancelled" && e["extendedProperties"]["private"][k] == v)
                .cloned()
                .collect();
            return Json(json!({ "items": items })).into_response();
        }
        // Incremental lists: what changed since the token, cancelled events
        // included; without one, every live event.
        let items: Vec<Value> = match q.get("syncToken") {
            Some(t) => {
                let since: u64 = t.strip_prefix("sync-").and_then(|n| n.parse().ok()).unwrap_or(0);
                if since < floor {
                    return bad(StatusCode::GONE, "fullSyncRequired");
                }
                cal.events
                    .iter()
                    .filter(|(id, _)| cal.changed.get(*id).is_some_and(|c| *c > since))
                    .map(|(_, e)| e.clone())
                    .collect()
            }
            None => cal.events.values().filter(|e| e["status"] != "cancelled").cloned().collect(),
        };
        return Json(json!({ "items": items, "nextSyncToken": format!("sync-{n}") })).into_response();
    }
    let mut b = body.map(|Json(b)| b).unwrap_or_default();
    let eid = b["id"].as_str().unwrap_or_default().to_string();
    assert!(eid.len() >= 5 && eid.chars().all(|c| c.is_ascii_digit() || ('a'..='v').contains(&c)), "id {eid}");
    if cal.events.contains_key(&eid) {
        return bad(StatusCode::CONFLICT, "duplicate");
    }
    b["etag"] = json!(format!("\"{n}\""));
    cal.changed.insert(eid.clone(), n);
    cal.events.insert(eid, b.clone());
    Json(b).into_response()
}

async fn one_event(
    State(f): State<FakeState>,
    h: HeaderMap,
    method: axum::http::Method,
    Path((id, eid)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> Response {
    let mut f = f.lock().unwrap();
    if let Some(r) = gate(&mut f, &h) {
        return r;
    }
    f.n += 1;
    let n = f.n;
    if method != axum::http::Method::GET {
        f.event_writes += 1;
    }
    let Some(cal) = f.calendars.get_mut(&id) else { return bad(StatusCode::NOT_FOUND, "notFound") };
    match method {
        axum::http::Method::PUT => {
            if !cal.events.contains_key(&eid) {
                return bad(StatusCode::NOT_FOUND, "notFound");
            }
            let mut b = body.map(|Json(b)| b).unwrap_or_default();
            b["etag"] = json!(format!("\"{n}\""));
            cal.changed.insert(eid.clone(), n);
            cal.events.insert(eid, b.clone());
            Json(b).into_response()
        }
        axum::http::Method::DELETE => match cal.events.get_mut(&eid) {
            Some(e) if e["status"] != "cancelled" => {
                e["status"] = json!("cancelled");
                cal.changed.insert(eid.clone(), n);
                StatusCode::NO_CONTENT.into_response()
            }
            _ => bad(StatusCode::GONE, "deleted"),
        },
        _ => match cal.events.get(&eid) {
            Some(e) => Json(e.clone()).into_response(),
            None => bad(StatusCode::NOT_FOUND, "notFound"),
        },
    }
}

/// Binds a fixed test port. The slice's ports sit inside Linux's ephemeral
/// range, so another program's outgoing connection may hold one: retry for
/// a while, then take any free port rather than fail.
async fn bind_port(port: u16) -> tokio::net::TcpListener {
    for _ in 0..100 {
        if let Ok(l) = tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
            return l;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    eprintln!("port {port} stayed busy; using a free port instead");
    tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap()
}

fn start_fake(rt: &tokio::runtime::Runtime, port: u16) -> FakeState {
    let f: FakeState = Arc::new(Mutex::new(Fake {
        next_email: "asha@example.com".into(),
        next_scope:
            "openid https://www.googleapis.com/auth/calendar.app.created https://www.googleapis.com/auth/userinfo.email"
                .into(),
        ..Default::default()
    }));
    let router = Router::new()
        .route("/o/oauth2/v2/auth", get(auth))
        .route("/token", post(token))
        .route("/revoke", post(revoke))
        .route("/calendar/v3/calendars", post(create_cal))
        .route("/calendar/v3/calendars/{id}", get(one_cal).patch(one_cal))
        .route("/calendar/v3/calendars/{id}/events", get(events_of).post(events_of))
        .route("/calendar/v3/calendars/{id}/events/{eid}", get(one_event).put(one_event).delete(one_event))
        .with_state(f.clone());
    let l = rt.block_on(bind_port(port));
    f.lock().unwrap().port = l.local_addr().unwrap().port();
    rt.spawn(async move { axum::serve(l, router).await.unwrap() });
    f
}

// ---- The Teambrew side ----

struct Env {
    rt: tokio::runtime::Runtime,
    app: Arc<App>,
    svc: Arc<Service>,
    owner: Actor,
    me: String,
    web: String,
    fake: FakeState,
    dir: std::path::PathBuf,
    _tmp: tempfile::TempDir,
}

fn t(title: &str, rest: Value) -> NewTask {
    NewTask { title: title.into(), rest: rest.as_object().unwrap().clone() }
}

fn env(kind: AppKind, fake_port: u16, listener_port: u16) -> Env {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let fake = start_fake(&rt, fake_port);
    let common::Ws { dir: tmp, lock, svc, owner } = common::workspace();
    let me = owner.user_id.clone().unwrap();
    let me2 = me.clone();
    let web = svc
        .command(&owner, None, move |w| {
            let web = project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )?;
            task::create(
                w,
                &web,
                &t(
                    "Content audit",
                    json!({"planned_start": "2026-12-07", "planned_end": "2026-12-11", "assignee_id": me2}),
                ),
            )?;
            task::create(w, &web, &t("Launch", json!({"deadline": "2027-01-29", "assignee_id": me2})))?;
            task::create(w, &web, &t("Not mine", json!({"planned_end": "2026-12-20"})))?;
            Ok(web)
        })
        .unwrap();
    let svc = Arc::new(Service::new(svc.store_arc()));
    let storage = teambrew_core::config::Storage::inspect(tmp.path());
    let app = Arc::new(App::new(Mode::Normal(svc.clone()), 1, "a".repeat(64), Arc::new(lock), storage).with_kind(kind));
    let st = &app.slices.calendar.google;
    let fake_port = fake.lock().unwrap().port;
    *st.endpoints.write().unwrap() = Endpoints::at(&format!("http://127.0.0.1:{fake_port}"));
    *st.timing.write().unwrap() = Timing {
        gather: Duration::ZERO,
        backoff: Duration::from_millis(5),
        retries: 3,
        poll: Duration::from_secs(3600),
        full_check: chrono::Duration::hours(24),
        listener_port: Some(listener_port),
    };
    let dir = tmp.path().to_path_buf();
    Env { rt, app, svc, owner, me, web, fake, dir, _tmp: tmp }
}

impl Env {
    fn set_desktop_client(&self) {
        let json = json!({"installed": {"client_id": CLIENT_ID, "client_secret": CLIENT_SECRET,
            "redirect_uris": ["http://localhost"]}})
        .to_string();
        google::set_client(
            &self.svc,
            &self.owner,
            &self.dir,
            &google::ClientInput { kind: "desktop".into(), json: Some(json), ..Default::default() },
        )
        .unwrap();
    }

    fn kind(&self) -> AppKind {
        self.app.kind
    }

    fn st(&self) -> &google::GoogleState {
        &self.app.slices.calendar.google
    }

    /// Starts a flow and plays the browser: Google's page, then the reply.
    fn connect_flow(&self, selection: &str, projects: Vec<String>) -> (String, String) {
        let started = self.rt.block_on(oauth::start(&self.app, &self.me, None, selection, projects)).unwrap();
        let page = browse(&started.auth_url);
        (started.flow_id, page)
    }

    fn confirm(&self, flow: &str) -> String {
        let c = oauth::take_confirmed(self.st(), flow, &self.me).unwrap();
        push::save_confirmed(&self.svc, self.st(), self.kind(), &self.owner, &self.dir, &c).unwrap()
    }

    fn connect(&self) -> String {
        let (flow, page) = self.connect_flow("mine", vec![]);
        assert!(page.contains("Teambrew is connected to"), "{page}");
        self.confirm(&flow)
    }

    fn push_full(&self, link: &str) -> push::PushReport {
        push::push_link(&self.svc, self.st(), self.kind(), link, true).unwrap()
    }

    fn push_due(&self) -> Vec<push::PushReport> {
        push::push_due(&self.svc, self.st(), self.kind()).unwrap()
    }

    fn link(&self, id: &str) -> push::Link {
        self.svc.store().read(|c| push::link(c, id)).unwrap().unwrap()
    }

    fn cal(&self, link: &str) -> Cal {
        let id = self.link(link).calendar_id.unwrap();
        self.fake.lock().unwrap().calendars[&id].clone()
    }

    fn live_events(&self, link: &str) -> Vec<Value> {
        self.cal(link).events.into_values().filter(|e| e["status"] != "cancelled").collect()
    }

    fn task_id(&self, key: &str) -> String {
        self.svc.store().read(|c| teambrew_core::service::query::task(c, key)).unwrap().id
    }

    fn edit(&self, key: &str, patch: Value) {
        let id = self.task_id(key);
        self.svc.command(&self.owner, None, |w| task::update(w, &id, patch.as_object().unwrap())).unwrap();
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).build().into()
}

/// GET without following redirects: (status, Location, body).
fn fetch(url: &str) -> Result<(u16, Option<String>, String), String> {
    let mut res = agent().get(url).call().map_err(|e| e.to_string())?;
    let loc = res.headers().get("location").map(|v| v.to_str().unwrap().to_string());
    Ok((res.status().as_u16(), loc, res.body_mut().read_to_string().unwrap_or_default()))
}

/// The system browser: Google's page answers a redirect, which lands on
/// Teambrew's listener or callback.
fn browse(auth_url: &str) -> String {
    let (status, loc, _) = fetch(auth_url).unwrap();
    assert_eq!(status, 302);
    let (status, _, body) = fetch(&loc.unwrap()).unwrap();
    assert_eq!(status, 200);
    body
}

/// The redirect address in Google's page address.
fn listener_of(auth_url: &str) -> String {
    let q = auth_url.split_once('?').unwrap().1;
    let raw = q.split('&').find_map(|kv| kv.strip_prefix("redirect_uri=")).unwrap();
    let mut out = Vec::new();
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(&raw[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// A port nothing listens on: Google "can't be reached" there.
fn closed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// The google_link events of one link: (action, actor_id, changes).
fn link_events(e: &Env, link: &str) -> Vec<(String, Option<String>, String)> {
    e.svc
        .store()
        .read(|c| {
            let mut s = c.prepare(
                "SELECT action, actor_id, changes FROM activity_event
                  WHERE entity_type = 'google_link' AND entity_id = ?1 ORDER BY seq",
            )?;
            Ok(s.query_map([link], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap()
}

fn unrevoked(e: &Env) -> usize {
    e.fake.lock().unwrap().refresh.values().filter(|revoked| !**revoked).count()
}

fn summaries(events: &[Value]) -> Vec<String> {
    let mut s: Vec<String> = events.iter().map(|e| e["summary"].as_str().unwrap().to_string()).collect();
    s.sort();
    s
}

#[test]
fn connect_push_check_now_and_disconnect() {
    let e = env(AppKind::Desktop, 27182, 27183);
    // No client yet: connecting is refused with a plain reason.
    let err = e.rt.block_on(oauth::start(&e.app, &e.me, None, "mine", vec![])).err().unwrap();
    assert!(err.to_string().contains("Set up the Google client"), "{err}");
    e.set_desktop_client();
    let secrets = std::fs::read_to_string(google::secrets_path(&e.dir)).unwrap();
    assert!(secrets.contains(CLIENT_SECRET));
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(google::secrets_path(&e.dir)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let started = e.rt.block_on(oauth::start(&e.app, &e.me, None, "mine", vec![])).unwrap();
    let url = &started.auth_url;
    for part in ["prompt=consent", "access_type=offline", "code_challenge_method=S256", "code_challenge="] {
        assert!(url.contains(part), "{part} in {url}");
    }
    // The reply goes to the one-time listener on 127.0.0.1 (27183, unless
    // another program held that port and it took a free one).
    let listener = listener_of(url);
    assert!(listener.starts_with("http://127.0.0.1:") && listener.ends_with("/oauth/google"), "{listener}");
    // The one-time listener answers only its path with the expected state.
    let root = listener.trim_end_matches("/oauth/google");
    assert_eq!(fetch(&format!("{root}/")).unwrap().0, 404);
    assert_eq!(fetch(&format!("{listener}?state=wrong&code=x")).unwrap().0, 404);
    let (status, loc, _) = fetch(url).unwrap();
    assert_eq!(status, 302);
    let reply = loc.unwrap();
    let (status, _, page) = fetch(&reply).unwrap();
    assert_eq!(status, 200);
    assert!(page.contains("asha@example.com"), "{page}");
    // Single use, and the listener closes on success.
    let closed = (0..50).any(|_| {
        std::thread::sleep(Duration::from_millis(40));
        fetch(&reply).is_err()
    });
    assert!(closed, "the listener is closed");
    match oauth::status(e.st(), &started.flow_id, &e.me).unwrap() {
        oauth::FlowStatus::Confirm { email } => assert_eq!(email, "asha@example.com"),
        other => panic!("{other:?}"),
    }
    // Nothing is kept until the window confirms.
    let links: i64 =
        e.svc.store().read(|c| Ok(c.query_row("SELECT count(*) FROM google_link", [], |r| r.get(0))?)).unwrap();
    assert_eq!(links, 0);
    assert!(oauth::take_confirmed(e.st(), &started.flow_id, "someone-else").is_err());
    let link = e.confirm(&started.flow_id);
    let l = e.link(&link);
    assert!(l.refresh_token.as_deref().unwrap().starts_with("v1:"));
    assert_eq!(l.status, "active");

    // The client can't change under connected people: their tokens work
    // only with it. Its secret can rotate, and only real changes are logged,
    // never the secret.
    let other = google::ClientInput {
        kind: "desktop".into(),
        client_id: Some("other-client.apps.googleusercontent.com".into()),
        client_secret: Some(CLIENT_SECRET.into()),
        ..Default::default()
    };
    let err = google::set_client(&e.svc, &e.owner, &e.dir, &other).unwrap_err();
    assert!(err.to_string().contains("disconnect"), "{err}");
    assert!(std::fs::read_to_string(google::secrets_path(&e.dir)).unwrap().contains(CLIENT_SECRET));
    let creds = || count(&e, "SELECT count(*) FROM activity_event WHERE entity_type = 'credential'");
    let before = creds();
    e.set_desktop_client();
    assert_eq!(creds(), before, "nothing changed, nothing logged");
    let rotated = google::ClientInput {
        kind: "desktop".into(),
        client_id: Some(CLIENT_ID.into()),
        client_secret: Some("GOCSPX-rotated".into()),
        ..Default::default()
    };
    google::set_client(&e.svc, &e.owner, &e.dir, &rotated).unwrap();
    let last: String = e
        .svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT changes FROM activity_event WHERE entity_type = 'credential' ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert!(last.contains("replaced") && !last.contains("GOCSPX") && !last.contains("google_client_id"), "{last}");
    e.set_desktop_client();

    // First push: the calendar, the fence, my tasks as all-day free events.
    let r = e.push_full(&link);
    assert_eq!((r.inserted, r.stopped.clone()), (2, None), "{r:?}");
    let cal = e.cal(&link);
    assert_eq!(cal.summary, "Teambrew: Northwind Studio");
    let instance = e.svc.store().read(teambrew_core::ops::file_info).unwrap().instance_id.unwrap();
    assert!(cal.description.contains(&format!("crewline-fence: instance={instance} epoch=0:")), "{}", cal.description);
    let evs = e.live_events(&link);
    assert_eq!(summaries(&evs), ["Due: WEB-2 Launch", "WEB-1 Content audit"]);
    let audit = evs.iter().find(|x| x["summary"] == "WEB-1 Content audit").unwrap();
    assert_eq!(audit["start"]["date"], "2026-12-07");
    assert_eq!(audit["end"]["date"], "2026-12-12");
    assert_eq!(audit["transparency"], "transparent");
    assert_eq!(audit["id"], util::event_id_for_task(&e.task_id("WEB-1")));
    assert_eq!(audit["extendedProperties"]["private"]["crewline_instance"], instance.as_str());
    assert!(!audit["description"].as_str().unwrap().contains("Every page"));

    // Nothing changed: nothing is sent (the pull only reads).
    let before = e.fake.lock().unwrap().event_writes;
    assert!(e.push_due().is_empty(), "nothing is due");
    assert!(e.push_due().is_empty(), "nothing is due");
    assert_eq!(e.fake.lock().unwrap().event_writes, before);

    // A task edit, then a project key rename, reach Google as changed rows.
    e.edit("WEB-1", json!({"title": "Content audit, all pages", "planned_end": "2026-12-12"}));
    let r = e.push_due();
    assert_eq!((r[0].full, r[0].updated), (false, 1), "{r:?}");
    let web = e.web.clone();
    e.svc.command(&e.owner, None, |w| project::update(w, &web, json!({"key": "WWW"}).as_object().unwrap())).unwrap();
    let r = e.push_due();
    assert_eq!(r[0].updated, 2, "{r:?}");
    assert_eq!(summaries(&e.live_events(&link)), ["Due: WWW-2 Launch", "WWW-1 Content audit, all pages"]);
    // Unassigning takes the event out of "My tasks"; done tasks say so.
    e.edit("WWW-2", json!({"assignee_id": null}));
    e.edit("WWW-1", json!({"status": "done"}));
    let r = e.push_due();
    assert_eq!((r[0].deleted, r[0].updated), (1, 1), "{r:?}");
    assert_eq!(summaries(&e.live_events(&link)), ["Done: WWW-1 Content audit, all pages"]);
    e.edit("WWW-1", json!({"status": "in_progress"}));
    e.push_due();

    // "Check now" puts back what was changed or deleted in Google, and
    // leaves an event the person added. (With "Bring date changes back from
    // Google" on, moved dates would come back instead: see the two-way tests.
    // Turned off here without the switch, so the log below stays as it was.)
    e.svc.store().write(|tx| Ok(tx.execute("UPDATE google_link SET two_way = 0 WHERE id = ?1", [&link])?)).unwrap();
    let cal_id = e.link(&link).calendar_id.unwrap();
    let eid = util::event_id_for_task(&e.task_id("WWW-1"));
    {
        let mut f = e.fake.lock().unwrap();
        let c = f.calendars.get_mut(&cal_id).unwrap();
        c.events.get_mut(&eid).unwrap()["start"]["date"] = json!("2026-12-01");
        c.events.insert("handmade1".into(), json!({"id": "handmade1", "summary": "Dentist", "status": "confirmed"}));
    }
    let r = e.push_full(&link);
    assert_eq!(r.updated, 1, "{r:?}");
    assert_eq!(e.cal(&link).events[&eid]["start"]["date"], "2026-12-07");
    e.fake.lock().unwrap().calendars.get_mut(&cal_id).unwrap().events.get_mut(&eid).unwrap()["status"] =
        json!("cancelled");
    let r = e.push_full(&link);
    assert_eq!(r.inserted, 1, "{r:?}");
    assert_eq!(e.cal(&link).events[&eid]["status"], "confirmed", "a deleted event comes back under its id");
    assert!(e.cal(&link).events.contains_key("handmade1"));

    // A cursor that no longer matches the log (a restore) runs a full check.
    e.svc
        .store()
        .write(|tx| Ok(tx.execute("UPDATE google_link SET last_event_id = 'gone' WHERE id = ?1", [&link])?))
        .unwrap();
    e.edit("WWW-1", json!({"description": "never sent"}));
    let r = e.push_due();
    assert!(r[0].full, "{r:?}");

    // No readable token in the database file, the log or a JSON export.
    let refresh_tokens: Vec<String> = e.fake.lock().unwrap().refresh.keys().cloned().collect();
    let raw = String::from_utf8_lossy(&std::fs::read(e.dir.join("crewline.db")).unwrap()).into_owned();
    let wal = String::from_utf8_lossy(&std::fs::read(e.dir.join("crewline.db-wal")).unwrap_or_default()).into_owned();
    let export = e.svc.store().read(export::workspace_json).unwrap().to_string();
    for rt in &refresh_tokens {
        assert!(!raw.contains(rt.as_str()) && !wal.contains(rt.as_str()), "token in the database file");
        assert!(!export.contains(rt.as_str()));
    }
    assert!(!export.contains("asha@example.com"));

    // Disconnect: Teambrew's events go, the calendar and the hand-made event
    // stay, the token is revoked, and the link is forgotten.
    let out = push::disconnect(&e.svc, e.st(), e.kind(), &e.owner, &link, "disconnected").unwrap();
    assert_eq!(out.events_removed, 1, "WWW-1; WWW-2 left when it was unassigned");
    assert!(out.revoked);
    assert!(out.message.contains("stays in your Google account"), "{}", out.message);
    let cal = e.fake.lock().unwrap().calendars[&cal_id].clone();
    let live: Vec<_> = cal.events.values().filter(|x| x["status"] != "cancelled").collect();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0]["summary"], "Dentist");
    assert!(e.fake.lock().unwrap().refresh.values().any(|revoked| *revoked));
    assert!(e.svc.store().read(|c| push::link(c, &link)).unwrap().is_none());
    let actions: Vec<String> = e
        .svc
        .store()
        .read(|c| {
            let mut s =
                c.prepare("SELECT action FROM activity_event WHERE entity_type = 'google_link' ORDER BY seq")?;
            Ok(s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap();
    assert_eq!(actions, ["created", "deleted"]);
    // Both carry the person who chose them.
    let who: Vec<_> = link_events(&e, &link).into_iter().map(|(a, actor, _)| (a, actor)).collect();
    assert_eq!(who, [("created".to_string(), Some(e.me.clone())), ("deleted".to_string(), Some(e.me.clone()))]);
    // With nobody connected, the client may change.
    google::set_client(&e.svc, &e.owner, &e.dir, &other).unwrap();
}

#[test]
fn refusals_reconnect_and_backoff() {
    let e = env(AppKind::Desktop, 27184, 27185);
    e.set_desktop_client();
    // Unticking calendar.app.created on Google's page: nothing is kept.
    e.fake.lock().unwrap().next_scope = "openid email".into();
    let (flow, page) = e.connect_flow("mine", vec![]);
    assert!(page.contains("kept nothing"), "{page}");
    assert!(matches!(oauth::status(e.st(), &flow, &e.me).unwrap(), oauth::FlowStatus::Failed { .. }));
    assert!(e.fake.lock().unwrap().refresh.values().all(|revoked| *revoked), "the token is revoked");
    assert!(oauth::take_confirmed(e.st(), &flow, &e.me).is_err());
    // Cancelling on Google's page.
    {
        let mut f = e.fake.lock().unwrap();
        f.next_scope = "openid email https://www.googleapis.com/auth/calendar.app.created".into();
        f.deny = true;
    }
    let (_, page) = e.connect_flow("mine", vec![]);
    assert!(page.contains("cancelled"), "{page}");
    e.fake.lock().unwrap().deny = false;

    // "Connect wrong@example.com?" answered Cancel: the token Google gave
    // for it is revoked, not only dropped.
    e.fake.lock().unwrap().next_email = "wrong@example.com".into();
    let (flow, _) = e.connect_flow("mine", vec![]);
    assert!(matches!(oauth::status(e.st(), &flow, &e.me).unwrap(), oauth::FlowStatus::Confirm { .. }));
    assert_eq!(unrevoked(&e), 1);
    oauth::cancel(e.st(), &flow, &e.me);
    assert_eq!(unrevoked(&e), 0, "cancelled: revoked");
    // A new attempt that replaces one waiting in Confirm revokes its token.
    e.connect_flow("mine", vec![]);
    assert_eq!(unrevoked(&e), 1);
    let (flow, _) = e.connect_flow("mine", vec![]);
    let replaced = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        unrevoked(&e) == 1
    });
    assert!(replaced, "the replaced attempt's token is revoked; only the new one is live");
    // An attempt that expired gives its token back at the worker's next pass.
    match Instant::now().checked_sub(oauth::FLOW_LIFETIME + Duration::from_secs(1)) {
        Some(long_ago) => {
            e.st().flows.lock().unwrap().get_mut(&flow).unwrap().started = long_ago;
            oauth::sweep_expired(e.st());
            assert!(oauth::status(e.st(), &flow, &e.me).is_err(), "the attempt ended");
        }
        None => oauth::cancel(e.st(), &flow, &e.me),
    }
    assert_eq!(unrevoked(&e), 0, "expired: revoked");
    e.fake.lock().unwrap().next_email = "asha@example.com".into();

    let link = e.connect();
    e.push_full(&link);
    let cal_id = e.link(&link).calendar_id.unwrap();

    // Google slows down: backoff, then it goes through.
    e.edit("WEB-1", json!({"title": "Slow"}));
    e.fake.lock().unwrap().rate_limit = 2;
    let r = e.push_due();
    assert_eq!((r[0].updated, r[0].stopped.clone()), (1, None), "{r:?}");
    // Still slowed after every retry: the push stops and says so.
    e.edit("WEB-1", json!({"title": "Slower"}));
    e.fake.lock().unwrap().rate_limit = 100;
    let r = e.push_due();
    assert!(r[0].stopped.as_deref().unwrap().contains("slowing"), "{r:?}");
    assert_eq!(e.link(&link).status, "active");
    assert!(e.link(&link).last_error.unwrap().contains("slowing"));
    e.fake.lock().unwrap().rate_limit = 0;
    e.push_due();
    assert!(e.link(&link).last_error.is_none());

    // Access removed in Google: "Reconnect Google", calendar_id kept.
    {
        let mut f = e.fake.lock().unwrap();
        for v in f.refresh.values_mut() {
            *v = true;
        }
    }
    e.st().access.lock().unwrap().clear();
    e.edit("WEB-1", json!({"title": "After revoke"}));
    let r = e.push_due();
    assert!(r[0].stopped.as_deref().unwrap().starts_with("reconnect"), "{r:?}");
    let l = e.link(&link);
    assert_eq!(l.status, "reconnect");
    assert_eq!(l.calendar_id.as_deref(), Some(cal_id.as_str()));
    assert!(e.push_due().is_empty(), "a link waiting for Reconnect is not pushed");

    // Reconnecting brings the same calendar up to date.
    let link2 = e.connect();
    assert_eq!(link2, link, "the same link");
    let r = e.push_due();
    assert!(r[0].full, "{r:?}");
    assert_eq!(e.link(&link).calendar_id.as_deref(), Some(cal_id.as_str()));
    assert!(summaries(&e.live_events(&link)).contains(&"WEB-1 After revoke".to_string()));
    let calendars = e.fake.lock().unwrap().calendars.len();
    assert_eq!(calendars, 1, "no second calendar");
    // Reconnecting while connected keeps the token it replaces unrevoked:
    // at Google one grant covers the account and client, and a revoke of the
    // old token would end the new one too (calendar_drive.rs models that).
    let before: Vec<String> =
        e.fake.lock().unwrap().refresh.iter().filter(|(_, r)| !**r).map(|(t, _)| t.clone()).collect();
    assert_eq!(before.len(), 1);
    e.connect();
    assert!(!e.fake.lock().unwrap().refresh[&before[0]], "the previous token was not revoked");
    let live = e.link(&link);
    assert_eq!(live.status, "active");

    // Access removed in Google, then reconnected as another Google account:
    // the old account's link ends as Disconnect ends it, and the new one gets
    // a calendar of its own, instead of pausing on one it can't see.
    for v in e.fake.lock().unwrap().refresh.values_mut() {
        *v = true;
    }
    e.st().access.lock().unwrap().clear();
    e.edit("WEB-1", json!({"title": "Before the switch"}));
    e.push_due();
    assert_eq!(e.link(&link).status, "reconnect");
    e.fake.lock().unwrap().next_email = "bob@example.com".into();
    let bob = e.connect();
    assert_ne!(bob, link, "a new link");
    assert!(e.svc.store().read(|c| push::link(c, &link)).unwrap().is_none());
    let l = e.link(&bob);
    assert_eq!((l.google_email.as_str(), l.calendar_id.as_deref()), ("bob@example.com", None));
    e.push_due();
    let l = e.link(&bob);
    assert_eq!((l.status.as_str(), l.paused_reason.as_deref(), l.last_error.as_deref()), ("active", None, None));
    let bob_cal = l.calendar_id.unwrap();
    assert_ne!(bob_cal, cal_id);
    assert_eq!(count(&e, "SELECT count(*) FROM google_calendar_kept WHERE google_email = 'asha@example.com'"), 1);
    let reasons: Vec<String> =
        link_events(&e, &link).into_iter().filter(|(a, _, _)| a == "deleted").map(|(_, _, c)| c).collect();
    assert!(reasons[0].contains("account_changed"), "{reasons:?}");

    // Disconnect while Google can't be reached: nothing is forgotten, the
    // link stops, and the pusher finishes it once Google answers.
    let live_in = |cal: &str| {
        e.fake.lock().unwrap().calendars[cal].events.values().filter(|x| x["status"] != "cancelled").count()
    };
    assert_eq!(live_in(&bob_cal), 2);
    let google_at = e.st().endpoints();
    *e.st().endpoints.write().unwrap() = Endpoints::at(&format!("http://127.0.0.1:{}", closed_port()));
    let out = push::disconnect(&e.svc, e.st(), e.kind(), &e.owner, &bob, "disconnected").unwrap();
    assert!(out.pending && !out.revoked && out.events_removed == 0, "{out:?}");
    assert!(out.message.contains("couldn't reach Google"), "{}", out.message);
    let l = e.link(&bob);
    assert_eq!((l.status.as_str(), l.paused_reason.as_deref()), ("disconnecting", Some("disconnected")));
    assert!(l.refresh_token.is_some(), "the token is kept until Google has revoked it");
    assert!(l.last_error.unwrap().contains("could not reach Google"));
    let r = e.push_due();
    assert_eq!(r[0].stopped.as_deref(), Some("still waiting for Google to disconnect"), "{r:?}");
    assert_eq!(e.link(&bob).status, "disconnecting");
    // Slowed down after every retry counts as not reached too.
    *e.st().endpoints.write().unwrap() = google_at;
    e.fake.lock().unwrap().rate_limit = 100;
    let r = e.push_due();
    assert_eq!(r[0].stopped.as_deref(), Some("still waiting for Google to disconnect"), "{r:?}");
    e.fake.lock().unwrap().rate_limit = 0;
    let r = e.push_due();
    assert_eq!(r[0].stopped.as_deref(), Some("disconnected"), "{r:?}");
    assert!(e.svc.store().read(|c| push::link(c, &bob)).unwrap().is_none());
    assert_eq!(live_in(&bob_cal), 0, "its events left Google");
    assert_eq!(unrevoked(&e), 0, "and its token was revoked");
    // Logged: who asked, and that it finished.
    let ev = link_events(&e, &bob);
    let (a, actor, changes) = &ev[ev.len() - 2];
    assert_eq!((a.as_str(), actor.as_deref()), ("updated", Some(e.me.as_str())));
    assert!(changes.contains("disconnecting"), "{changes}");
    let (a, _, changes) = &ev[ev.len() - 1];
    assert_eq!(a, "deleted");
    assert!(changes.contains("\"disconnected\""), "{changes}");
}

/// Tests that share a pair of ports take turns.
static PORTS_27186: Mutex<()> = Mutex::new(());

fn ports_27186() -> std::sync::MutexGuard<'static, ()> {
    PORTS_27186.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn the_fence_and_a_calendar_deleted_in_google() {
    let _ports = ports_27186();
    let e = env(AppKind::Desktop, 27186, 27187);
    e.set_desktop_client();
    let link = e.connect();
    e.push_full(&link);
    let cal_id = e.link(&link).calendar_id.unwrap();
    // Another copy took the calendar over: this link pauses.
    let theirs = "crewline-fence: instance=0193-another-copy epoch=3:abc";
    e.fake.lock().unwrap().calendars.get_mut(&cal_id).unwrap().description = theirs.into();
    e.edit("WEB-1", json!({"title": "Edited here"}));
    e.push_due();
    let l = e.link(&link);
    assert_eq!((l.status.as_str(), l.paused_reason.as_deref()), ("paused", Some("other_copy")));
    assert!(!summaries(&e.live_events(&link)).iter().any(|s| s.contains("Edited here")), "never written over");
    push::recheck_fences(&e.svc, e.st(), e.kind()).unwrap();
    assert_eq!(e.link(&link).status, "paused");
    // Once the fence is this copy's again (a restore made it the newest), it resumes.
    let instance = e.svc.store().read(teambrew_core::ops::file_info).unwrap().instance_id.unwrap();
    e.fake.lock().unwrap().calendars.get_mut(&cal_id).unwrap().description =
        push::fence_line(&instance, &(0, String::new()));
    push::recheck_fences(&e.svc, e.st(), e.kind()).unwrap();
    assert_eq!(e.link(&link).status, "active");
    e.push_due();
    assert!(summaries(&e.live_events(&link)).iter().any(|s| s.contains("Edited here")));

    // "Make the calendar again" is only for a calendar deleted in Google:
    // on any other link it would make a second calendar, or step past the
    // fence.
    let err = push::recreate(&e.svc, &e.owner, &link).unwrap_err();
    assert!(err.to_string().contains("deleted in Google"), "{err}");
    assert_eq!(e.link(&link).calendar_id.as_deref(), Some(cal_id.as_str()));
    assert_eq!(e.fake.lock().unwrap().calendars.len(), 1);

    // A paused link reads the fence again whenever this copy's epoch
    // changes (the server slice calls after_restore then), not only at start.
    e.fake.lock().unwrap().calendars.get_mut(&cal_id).unwrap().description = theirs.into();
    e.push_full(&link);
    assert_eq!(e.link(&link).paused_reason.as_deref(), Some("other_copy"));
    e.fake.lock().unwrap().calendars.get_mut(&cal_id).unwrap().description =
        push::fence_line(&instance, &(0, String::new()));
    assert!(e.push_due().is_empty(), "a paused link is not pushed");
    assert_eq!(e.link(&link).status, "paused");
    teambrew_core::features::calendar::after_restore(&e.app).unwrap();
    let r = e.push_due();
    assert_eq!(e.link(&link).status, "active");
    assert!(r.iter().any(|r| r.link_id == link && r.full && r.stopped.is_none()), "{r:?}");

    // The fence's rules.
    let mine = (5, "n1".to_string());
    assert_eq!(push::judge_fence(&push::fence_line("i", &mine), "i", &mine), push::Fence::Ours);
    assert_eq!(push::judge_fence(&push::fence_line("i", &(4, "x".into())), "i", &mine), push::Fence::Older);
    assert_eq!(push::judge_fence(&push::fence_line("i", &(6, "x".into())), "i", &mine), push::Fence::Other);
    assert_eq!(push::judge_fence(&push::fence_line("i", &(5, "n2".into())), "i", &mine), push::Fence::Other);
    assert_eq!(push::judge_fence(&push::fence_line("j", &mine), "i", &mine), push::Fence::Other);
    assert_eq!(push::judge_fence("no fence", "i", &mine), push::Fence::Missing);

    // A paused link's Disconnect only forgets the token here.
    e.fake.lock().unwrap().calendars.get_mut(&cal_id).unwrap().description = theirs.into();
    e.push_full(&link);
    assert_eq!(e.link(&link).paused_reason.as_deref(), Some("other_copy"));
    let out = push::disconnect(&e.svc, e.st(), e.kind(), &e.owner, &link, "disconnected").unwrap();
    assert_eq!((out.events_removed, out.revoked), (0, false));
    assert_eq!(e.fake.lock().unwrap().calendars[&cal_id].events.len(), 2, "events stay for the other copy");

    // The calendar deleted in Google: the link pauses and offers to make it again.
    let link = e.connect();
    e.push_full(&link);
    let cal2 = e.link(&link).calendar_id.unwrap();
    e.fake.lock().unwrap().calendars.remove(&cal2);
    e.push_full(&link);
    let l = e.link(&link);
    assert_eq!((l.status.as_str(), l.paused_reason.as_deref()), ("paused", Some("calendar_deleted")));
    push::recreate(&e.svc, &e.owner, &link).unwrap();
    let r = e.push_full(&link);
    assert_eq!(r.inserted, 2, "{r:?}");
    assert_ne!(e.link(&link).calendar_id.unwrap(), cal2);
}

#[test]
fn a_server_callback_the_policy_and_the_domain() {
    let e = env(AppKind::Server, 27188, 27189);
    // A web client: plain http only on loopback; IPs and local names refused.
    for bad in ["http://plan.example.com", "https://10.0.0.5", "https://teambrew.local"] {
        let err = google::set_client(
            &e.svc,
            &e.owner,
            &e.dir,
            &google::ClientInput {
                kind: "web".into(),
                client_id: Some(CLIENT_ID.into()),
                client_secret: Some(CLIENT_SECRET.into()),
                public_url: Some(bad.into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("Google"), "{bad}: {err}");
    }
    // Serve the routes, so Google's reply lands on /api/calendar/google/callback.
    let l = e.rt.block_on(bind_port(27189));
    let address = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    google::set_client(
        &e.svc,
        &e.owner,
        &e.dir,
        &google::ClientInput {
            kind: "web".into(),
            json: Some(json!({"web": {"client_id": CLIENT_ID, "client_secret": CLIENT_SECRET}}).to_string()),
            public_url: Some(address.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let router = api::routes().with_state(e.app.clone());
    e.rt.spawn(async move { axum::serve(l, router).await.unwrap() });

    // The policy: "My tasks only" refuses projects.
    e.svc.command(&e.owner, None, |w| cal::set_policy(w, "my_tasks", Some("example.com"))).unwrap();
    let err = e.rt.block_on(oauth::start(&e.app, &e.me, None, "projects", vec![e.web.clone()])).err().unwrap();
    assert!(err.to_string().contains("only My tasks"), "{err}");
    e.svc.command(&e.owner, None, |w| cal::set_policy(w, "members_choose", Some("example.com"))).unwrap();
    // An account outside the domain is refused, and nothing is kept.
    e.fake.lock().unwrap().next_email = "asha@gmail.com".into();
    let started = e.rt.block_on(oauth::start(&e.app, &e.me, None, "projects", vec![e.web.clone()])).unwrap();
    assert!(started.auth_url.contains(&google::http::enc(&format!("{address}/api/calendar/google/callback"))));
    let (_, loc, _) = fetch(&started.auth_url).unwrap();
    let (_, _, page) = fetch(&loc.clone().unwrap()).unwrap();
    assert!(page.contains("only Google accounts at example.com"), "{page}");
    // The state is single-use.
    let (_, _, page) = fetch(&loc.unwrap()).unwrap();
    assert!(page.contains("expired or was already used"), "{page}");
    // A Workspace account (hd claim) in the domain connects.
    {
        let mut f = e.fake.lock().unwrap();
        f.next_email = "asha@northwind.example".into();
        f.next_hd = Some("example.com".into());
    }
    let (flow, page) = e.connect_flow("projects", vec![e.web.clone()]);
    assert!(page.contains("Teambrew is connected to"), "{page}");
    let link = e.confirm(&flow);
    e.push_full(&link);
    assert_eq!(e.live_events(&link).len(), 3, "all tasks in the project");
    // On a server, each event links to its task at the server's address.
    let audit = e.live_events(&link).into_iter().find(|x| x["summary"] == "WEB-1 Content audit").unwrap();
    assert!(
        audit["description"].as_str().unwrap().ends_with(&format!("Open in Teambrew: {address}/t/WEB-1")),
        "{audit}"
    );

    // Narrowed to "My tasks only": the project's other tasks leave Google.
    e.svc.command(&e.owner, None, |w| cal::set_policy(w, "my_tasks", Some("example.com"))).unwrap();
    push::apply_policy(&e.svc, e.st(), e.kind(), &e.owner).unwrap();
    assert_eq!(e.link(&link).selection, "mine");
    e.push_due();
    assert_eq!(e.live_events(&link).len(), 2);

    // Off: every link is disconnected, as Disconnect does.
    e.svc.command(&e.owner, None, |w| cal::set_policy(w, "off", None)).unwrap();
    let removed = push::apply_policy(&e.svc, e.st(), e.kind(), &e.owner).unwrap();
    assert_eq!(removed, std::slice::from_ref(&link));
    assert!(e.svc.store().read(|c| push::link(c, &link)).unwrap().is_none());
    let err = e.rt.block_on(oauth::start(&e.app, &e.me, None, "mine", vec![])).err().unwrap();
    assert!(err.to_string().contains("turned Google Calendar off"), "{err}");
}

fn count(e: &Env, sql: &str) -> i64 {
    e.svc.store().read(|c| Ok(c.query_row(sql, [], |r| r.get(0))?)).unwrap()
}

#[test]
fn a_kept_calendar_offboarding_and_moves() {
    let _ports = ports_27186();
    let e = env(AppKind::Desktop, 27186, 27187);
    e.set_desktop_client();
    let link = e.connect();
    e.push_full(&link);
    let cal_id = e.link(&link).calendar_id.unwrap();
    e.fake
        .lock()
        .unwrap()
        .calendars
        .get_mut(&cal_id)
        .unwrap()
        .events
        .insert("handmade2".into(), json!({"id": "handmade2", "summary": "Team lunch", "status": "confirmed"}));

    // Disconnect keeps the calendar, and connecting the same account again
    // adopts it rather than making a second "Teambrew: <workspace>".
    let out = push::disconnect(&e.svc, e.st(), e.kind(), &e.owner, &link, "disconnected").unwrap();
    assert_eq!(out.events_removed, 2);
    assert_eq!(count(&e, "SELECT count(*) FROM google_calendar_kept"), 1);
    let again = e.connect();
    assert_ne!(again, link, "a new link");
    assert_eq!(e.link(&again).calendar_id.as_deref(), Some(cal_id.as_str()), "the kept calendar is adopted");
    assert_eq!(count(&e, "SELECT count(*) FROM google_calendar_kept"), 0);
    let r = e.push_due();
    assert_eq!((r[0].full, r[0].inserted), (true, 2), "{r:?}");
    assert_eq!(e.fake.lock().unwrap().calendars.len(), 1, "no second calendar");
    assert_eq!(summaries(&e.live_events(&again)), ["Due: WEB-2 Launch", "Team lunch", "WEB-1 Content audit"]);

    // Another Google account never adopts it.
    push::disconnect(&e.svc, e.st(), e.kind(), &e.owner, &again, "disconnected").unwrap();
    e.fake.lock().unwrap().next_email = "asha.personal@example.org".into();
    let other = e.connect();
    assert!(e.link(&other).calendar_id.is_none());
    e.push_due();
    assert_ne!(e.link(&other).calendar_id.unwrap(), cal_id);
    assert_eq!(e.fake.lock().unwrap().calendars.len(), 2);

    // Offboarding: subscribe links end in the caller's command, logged; a
    // disabled person's Google link goes at the next push, as Disconnect does.
    let me = e.me.clone();
    e.svc
        .command(&e.owner, None, |w| {
            cal::feed_create(w, &me, None, &util::sha256_hex("feed-secret-1"))?;
            cal::feed_create(w, &me, Some(&e.web), &util::sha256_hex("feed-secret-2"))
        })
        .unwrap();
    let ended =
        e.svc.command(&e.owner, None, |w| teambrew_core::features::calendar::revoke_person_feeds(w, &me)).unwrap();
    assert_eq!(ended, 2);
    assert_eq!(count(&e, "SELECT count(*) FROM feed_token WHERE revoked_at IS NULL"), 0);
    assert_eq!(
        count(&e, "SELECT count(*) FROM activity_event WHERE entity_type = 'feed_token' AND action = 'deleted'"),
        2
    );
    let other_cal = e.link(&other).calendar_id.unwrap();
    e.svc.store().write(|tx| Ok(tx.execute("UPDATE user SET disabled = 1 WHERE id = ?1", [&me])?)).unwrap();
    let r = push::push_link(&e.svc, e.st(), e.kind(), &other, false).unwrap();
    assert!(r.stopped.as_deref().unwrap().contains("disabled"), "{r:?}");
    assert!(e.svc.store().read(|c| push::link(c, &other)).unwrap().is_none());
    let live =
        e.fake.lock().unwrap().calendars[&other_cal].events.values().filter(|x| x["status"] != "cancelled").count();
    assert_eq!(live, 0, "their events left Google");
    assert!(e.fake.lock().unwrap().refresh.values().all(|revoked| *revoked), "every token was revoked");
    e.svc.store().write(|tx| Ok(tx.execute("UPDATE user SET disabled = 0 WHERE id = ?1", [&me])?)).unwrap();

    // A disabled person's link goes whatever its status: a link paused
    // because its calendar was deleted still holds a valid token.
    let paused = e.connect();
    e.push_due();
    let gone_cal = e.link(&paused).calendar_id.unwrap();
    e.fake.lock().unwrap().calendars.remove(&gone_cal);
    e.push_full(&paused);
    assert_eq!(e.link(&paused).paused_reason.as_deref(), Some("calendar_deleted"));
    e.svc.store().write(|tx| Ok(tx.execute("UPDATE user SET disabled = 1 WHERE id = ?1", [&me])?)).unwrap();
    let r = e.push_due();
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0].stopped.as_deref(), Some("the person was disabled or removed"), "{r:?}");
    assert!(e.svc.store().read(|c| push::link(c, &paused)).unwrap().is_none());
    assert_eq!(unrevoked(&e), 0, "its token was revoked");
    e.svc.store().write(|tx| Ok(tx.execute("UPDATE user SET disabled = 0 WHERE id = ?1", [&me])?)).unwrap();

    // After a restore, every link runs a full check.
    e.fake.lock().unwrap().next_email = "asha@example.com".into();
    let link = e.connect();
    e.push_due();
    assert!(e.push_due().is_empty());
    teambrew_core::features::calendar::after_restore(&e.app).unwrap();
    let r = e.push_due();
    assert!(r[0].full, "{r:?}");

    // Before a move off this machine, every link is disconnected while this
    // copy still holds the tokens.
    let removed = teambrew_core::features::calendar::disconnect_all(&e.app, &e.owner, "moved").unwrap();
    assert_eq!((removed.disconnected, removed.waiting_for_google), (1, 0));
    assert!(e.svc.store().read(push::links).unwrap().is_empty());
    let reasons: Vec<String> = e
        .svc
        .store()
        .read(|c| {
            let mut s = c.prepare(
                "SELECT json_extract(value, '$.new') FROM activity_event, json_each(changes)
                  WHERE entity_type = 'google_link' AND action = 'deleted' AND json_extract(value, '$.field') = 'reason'
                  ORDER BY seq",
            )?;
            Ok(s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap();
    assert_eq!(reasons, ["disconnected", "disconnected", "person_disabled", "person_disabled", "moved"]);
    let _ = link;
}

/// One-click connect: a Desktop app client that came with Teambrew (here a
/// `google-client.json` in the data folder) is used when the install has
/// none of its own; the status says so but never shows the secret; an own
/// client overrides it, but not while someone is connected through it.
#[test]
fn a_bundled_client_connects_in_one_click() {
    let e = env(AppKind::Desktop, 0, 0);
    let file = e.dir.join(google::BUNDLED_FILE);
    std::fs::write(&file, json!({"installed": {"client_id": CLIENT_ID, "client_secret": CLIENT_SECRET}}).to_string())
        .unwrap();
    let c = e.svc.store().read(|c| google::client(c, &e.dir, "desktop")).unwrap().unwrap();
    assert!(c.bundled);
    assert_eq!(c.client_id, CLIENT_ID);
    // A server never takes a bundled Desktop app client.
    assert!(e.svc.store().read(|c| google::client(c, &e.dir, "web")).unwrap().is_none());
    let status = serde_json::to_string(&c).unwrap();
    assert!(!status.contains(CLIENT_SECRET), "the secret is never serialised: {status}");
    let link = e.connect();
    assert_eq!(e.link(&link).status, "active");
    // Nothing was written to the database or the secrets file for the client.
    assert_eq!(count(&e, "SELECT count(*) FROM google_client"), 0);
    let secrets = std::fs::read_to_string(google::secrets_path(&e.dir)).unwrap_or_default();
    assert!(!secrets.contains(CLIENT_SECRET));
    // An own client with another id would strand the connected person.
    let other =
        json!({"installed": {"client_id": "other.apps.googleusercontent.com", "client_secret": "x"}}).to_string();
    let err = google::set_client(
        &e.svc,
        &e.owner,
        &e.dir,
        &google::ClientInput { kind: "desktop".into(), json: Some(other.clone()), ..Default::default() },
    )
    .unwrap_err();
    assert!(err.to_string().contains("came with Teambrew"), "{err}");
    push::disconnect(&e.svc, e.st(), e.kind(), &e.owner, &link, "disconnected").unwrap();
    google::set_client(
        &e.svc,
        &e.owner,
        &e.dir,
        &google::ClientInput { kind: "desktop".into(), json: Some(other), ..Default::default() },
    )
    .unwrap();
    let c = e.svc.store().read(|c| google::client(c, &e.dir, "desktop")).unwrap().unwrap();
    assert!(!c.bundled, "the install's own client wins");
    assert_eq!(c.client_id, "other.apps.googleusercontent.com");
}

// ---- Two-way dates: changes made in Google come back ----

/// Someone edits one of Teambrew's events in Google: `f` changes it, and
/// the change shows in the next incremental list, as Google's does.
fn in_google(e: &Env, link: &str, task_key: &str, f: impl FnOnce(&mut Value)) {
    let cal_id = e.link(link).calendar_id.unwrap();
    let eid = util::event_id_for_task(&e.task_id(task_key));
    let mut fake = e.fake.lock().unwrap();
    fake.n += 1;
    let n = fake.n;
    let c = fake.calendars.get_mut(&cal_id).unwrap();
    f(c.events.get_mut(&eid).unwrap());
    c.changed.insert(eid, n);
}

/// Moves an event to `start` .. `end` (Google's all-day end: the day after).
fn move_in_google(e: &Env, link: &str, task_key: &str, start: &str, end: &str) {
    in_google(e, link, task_key, |ev| {
        ev["start"] = json!({ "date": start });
        ev["end"] = json!({ "date": end });
    });
}

fn task_of(e: &Env, key: &str) -> teambrew_core::service::query::Task {
    e.svc.store().read(|c| teambrew_core::service::query::task(c, key)).unwrap()
}

fn dates(e: &Env, key: &str) -> (Option<String>, Option<String>, Option<String>) {
    let t = task_of(e, key);
    (t.planned_start, t.planned_end, t.deadline)
}

/// A task's logged events: (actor_id, via, changes).
fn task_events(e: &Env, key: &str) -> Vec<(Option<String>, String, Value)> {
    let id = e.task_id(key);
    e.svc
        .store()
        .read(|c| {
            let mut s = c.prepare(
                "SELECT actor_id, via, changes FROM activity_event WHERE entity_type = 'task' AND entity_id = ?1 ORDER BY seq",
            )?;
            Ok(s.query_map([&id], |r| {
                Ok((r.get(0)?, r.get(1)?, serde_json::from_str(&r.get::<_, String>(2)?).unwrap()))
            })?
            .collect::<rusqlite::Result<_>>()?)
        })
        .unwrap()
}

fn google_dates(e: &Env, link: &str, key: &str) -> (String, String) {
    let ev = e.cal(link).events[&util::event_id_for_task(&e.task_id(key))].clone();
    (ev["start"]["date"].as_str().unwrap().into(), ev["end"]["date"].as_str().unwrap().into())
}

fn writes(e: &Env) -> u64 {
    e.fake.lock().unwrap().event_writes
}

fn pulled(r: &[push::PushReport]) -> (usize, usize) {
    r.iter().fold((0, 0), |(a, b), r| (a + r.pulled, b + r.pull_refused))
}

/// Connects, pushes, and takes the first sync token.
fn connected_two_way(e: &Env) -> String {
    e.set_desktop_client();
    let link = e.connect();
    e.push_full(&link);
    assert!(e.link(&link).two_way, "on by default");
    assert!(e.link(&link).sync_token.is_none());
    assert!(e.push_due().is_empty(), "the first pull only takes a token");
    assert!(e.link(&link).sync_token.is_some());
    link
}

#[test]
fn dates_moved_in_google_come_back_logged_without_an_echo() {
    let e = env(AppKind::Desktop, 0, 0);
    let link = connected_two_way(&e);
    let pushed: (String, String) = e
        .svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT pushed_start, pushed_end FROM google_event WHERE link_id = ?1 AND task_id = ?2",
                [&link, &e.task_id("WEB-1")],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .unwrap();
    assert_eq!(pushed, ("2026-12-07".into(), "2026-12-12".into()));

    // Moved a week later in Google: the task follows, as an edit by the
    // person whose calendar it is, with the old and new dates.
    let before = task_events(&e, "WEB-1").len();
    move_in_google(&e, &link, "WEB-1", "2026-12-14", "2026-12-19");
    let r = e.push_due();
    assert_eq!(pulled(&r), (1, 0), "{r:?}");
    assert_eq!(dates(&e, "WEB-1"), (Some("2026-12-14".into()), Some("2026-12-18".into()), None));
    let evs = task_events(&e, "WEB-1");
    assert_eq!(evs.len(), before + 1);
    let (actor, via, changes) = evs.last().unwrap();
    assert_eq!((actor.as_deref(), via.as_str()), (Some(e.me.as_str()), "system"));
    let by_field = |f: &str| changes.as_array().unwrap().iter().find(|c| c["field"] == f).cloned().unwrap();
    assert_eq!(
        (by_field("planned_start")["old"].clone(), by_field("planned_start")["new"].clone()),
        (json!("2026-12-07"), json!("2026-12-14"))
    );
    assert_eq!(
        (by_field("planned_end")["old"].clone(), by_field("planned_end")["new"].clone()),
        (json!("2026-12-11"), json!("2026-12-18"))
    );
    assert_eq!(google_dates(&e, &link, "WEB-1"), ("2026-12-14".into(), "2026-12-19".into()));

    // No echo: Teambrew's own push comes back in the next list, and nothing
    // is written on either side, however often it runs.
    let (n, w) = (task_events(&e, "WEB-1").len(), writes(&e));
    for _ in 0..3 {
        assert!(e.push_due().is_empty());
    }
    assert_eq!((task_events(&e, "WEB-1").len(), writes(&e)), (n, w));

    // A one-day deadline moved: the deadline moves.
    move_in_google(&e, &link, "WEB-2", "2027-02-01", "2027-02-02");
    assert_eq!(pulled(&e.push_due()), (1, 0));
    assert_eq!(dates(&e, "WEB-2"), (None, None, Some("2027-02-01".into())));

    // A title or description changed in Google is not taken; Check now puts
    // it back.
    in_google(&e, &link, "WEB-1", |ev| {
        ev["summary"] = json!("Renamed in Google");
        ev["description"] = json!("Notes");
    });
    let n = task_events(&e, "WEB-1").len();
    assert!(e.push_due().is_empty());
    assert_eq!(task_of(&e, "WEB-1").title, "Content audit");
    assert_eq!(task_events(&e, "WEB-1").len(), n);
    e.push_full(&link);
    let id = util::event_id_for_task(&e.task_id("WEB-1"));
    assert_eq!(e.cal(&link).events[&id]["summary"], "WEB-1 Content audit");

    // A timed event: its days count.
    in_google(&e, &link, "WEB-1", |ev| {
        ev["start"] = json!({ "dateTime": "2026-12-15T09:00:00+05:30" });
        ev["end"] = json!({ "dateTime": "2026-12-16T17:00:00+05:30" });
    });
    assert_eq!(pulled(&e.push_due()), (1, 0));
    assert_eq!(dates(&e, "WEB-1"), (Some("2026-12-15".into()), Some("2026-12-16".into()), None));
    assert_eq!(google_dates(&e, &link, "WEB-1"), ("2026-12-15".into(), "2026-12-17".into()), "sent back all-day");

    // Deleting the event in Google never deletes the task.
    in_google(&e, &link, "WEB-1", |ev| ev["status"] = json!("cancelled"));
    e.push_due();
    assert!(task_of(&e, "WEB-1").deleted_at.is_none());
    e.push_full(&link);
    assert_eq!(e.cal(&link).events[&id]["status"], "confirmed");

    // A copy of the event made in Google carries the same properties under
    // another id: it is not the task's event, and changes nothing.
    {
        let cal_id = e.link(&link).calendar_id.unwrap();
        let mut f = e.fake.lock().unwrap();
        f.n += 1;
        let n = f.n;
        let c = f.calendars.get_mut(&cal_id).unwrap();
        let mut copy = c.events[&id].clone();
        copy["id"] = json!("copyofevent1");
        copy["start"] = json!({"date": "2027-03-01"});
        copy["end"] = json!({"date": "2027-03-02"});
        c.events.insert("copyofevent1".into(), copy);
        c.changed.insert("copyofevent1".into(), n);
    }
    assert!(e.push_due().is_empty());
    assert_eq!(dates(&e, "WEB-1").0.as_deref(), Some("2026-12-15"));
}

#[test]
fn refused_and_conflicting_date_changes_go_back() {
    let e = env(AppKind::Desktop, 0, 0);
    let link = connected_two_way(&e);
    let web = e.web.clone();
    let me = e.me.clone();

    // Someone who may only view the project: nothing changes, nothing is
    // logged, and the event goes back to Teambrew's dates at once.
    e.svc
        .store()
        .write(|tx| {
            tx.execute("UPDATE user SET role = 'member' WHERE id = ?1", [&me])?;
            tx.execute(
                "INSERT INTO membership (id, workspace_id, project_id, user_id, role, created_at, updated_at)
                 SELECT 'm-viewer', workspace_id, id, ?1, 'viewer', created_at, updated_at FROM project WHERE id = ?2",
                [&me, &web],
            )?;
            Ok(())
        })
        .unwrap();
    let n = task_events(&e, "WEB-1").len();
    move_in_google(&e, &link, "WEB-1", "2026-12-21", "2026-12-24");
    let r = e.push_due();
    assert_eq!(pulled(&r), (0, 1), "{r:?}");
    assert_eq!(dates(&e, "WEB-1"), (Some("2026-12-07".into()), Some("2026-12-11".into()), None));
    assert_eq!(task_events(&e, "WEB-1").len(), n);
    assert_eq!(google_dates(&e, &link, "WEB-1"), ("2026-12-07".into(), "2026-12-12".into()));
    // Teambrew's put-back is its own push: no loop.
    assert!(e.push_due().is_empty());
    e.svc
        .store()
        .write(|tx| {
            tx.execute("DELETE FROM membership WHERE id = 'm-viewer'", [])?;
            tx.execute("UPDATE user SET role = 'owner' WHERE id = ?1", [&me])?;
            Ok(())
        })
        .unwrap();

    // Changed on both sides before a push: Teambrew's dates win.
    move_in_google(&e, &link, "WEB-1", "2026-12-21", "2026-12-24");
    e.edit("WEB-1", json!({"planned_end": "2026-12-15"}));
    let r = e.push_due();
    assert_eq!(pulled(&r), (0, 1), "{r:?}");
    assert_eq!(dates(&e, "WEB-1"), (Some("2026-12-07".into()), Some("2026-12-15".into()), None));
    assert_eq!(google_dates(&e, &link, "WEB-1"), ("2026-12-07".into(), "2026-12-16".into()));

    // A local edit not pushed yet is never undone by the event's old dates.
    e.edit("WEB-1", json!({"planned_start": "2026-12-08"}));
    in_google(&e, &link, "WEB-1", |ev| ev["summary"] = json!("Touched"));
    e.push_due();
    assert_eq!(dates(&e, "WEB-1").0.as_deref(), Some("2026-12-08"));
    assert_eq!(google_dates(&e, &link, "WEB-1"), ("2026-12-08".into(), "2026-12-16".into()));

    // A workspace that moved away (read-only here) takes nothing, and keeps
    // the change for when it can.
    e.svc.store().write(|tx| Ok(tx.execute("UPDATE instance SET lock = 'moved'", [])?)).unwrap();
    let token = e.link(&link).sync_token;
    move_in_google(&e, &link, "WEB-1", "2026-12-28", "2026-12-31");
    assert_eq!(pulled(&e.push_due()), (0, 0));
    assert_eq!(dates(&e, "WEB-1").0.as_deref(), Some("2026-12-08"));
    assert_eq!(e.link(&link).sync_token, token);
    e.svc.store().write(|tx| Ok(tx.execute("UPDATE instance SET lock = NULL", [])?)).unwrap();
    assert_eq!(pulled(&e.push_due()), (1, 0));
    assert_eq!(dates(&e, "WEB-1"), (Some("2026-12-28".into()), Some("2026-12-30".into()), None));
}

#[test]
fn a_forgotten_sync_token_events_from_before_and_the_switch() {
    let e = env(AppKind::Desktop, 0, 0);
    let link = connected_two_way(&e);

    // Google forgot the token (410): everything is listed again, applied,
    // and a new token kept.
    let old = e.link(&link).sync_token;
    {
        let mut f = e.fake.lock().unwrap();
        f.sync_floor = f.n + 1;
    }
    move_in_google(&e, &link, "WEB-1", "2026-12-14", "2026-12-19");
    assert_eq!(pulled(&e.push_due()), (1, 0));
    assert_eq!(dates(&e, "WEB-1").0.as_deref(), Some("2026-12-14"));
    assert!(e.link(&link).sync_token.is_some() && e.link(&link).sync_token != old);
    assert!(e.push_due().is_empty());

    // An event pushed before Teambrew kept its dates is never taken.
    e.svc
        .store()
        .write(|tx| Ok(tx.execute("UPDATE google_event SET pushed_start = NULL, pushed_end = NULL", [])?))
        .unwrap();
    move_in_google(&e, &link, "WEB-1", "2026-12-21", "2026-12-22");
    assert_eq!(pulled(&e.push_due()), (0, 0));
    assert_eq!(dates(&e, "WEB-1").0.as_deref(), Some("2026-12-14"));
    e.push_full(&link);
    assert_eq!(google_dates(&e, &link, "WEB-1"), ("2026-12-14".into(), "2026-12-19".into()));
    // The full check kept the dates it sent: from then on, moves are taken.
    move_in_google(&e, &link, "WEB-1", "2026-12-16", "2026-12-19");
    assert_eq!(pulled(&e.push_due()), (1, 0));
    assert_eq!(dates(&e, "WEB-1").0.as_deref(), Some("2026-12-16"));
    move_in_google(&e, &link, "WEB-1", "2026-12-14", "2026-12-19");
    assert_eq!(pulled(&e.push_due()), (1, 0));

    // Turned off: logged, and date changes in Google stay out until Check
    // now puts them back.
    e.svc.command(&e.owner, None, |w| cal::link_two_way(w, &link, false)).unwrap();
    let ev = link_events(&e, &link).pop().unwrap();
    assert_eq!(ev.0, "updated");
    assert!(ev.2.contains("\"two_way\""), "{}", ev.2);
    assert!(!e.link(&link).two_way);
    move_in_google(&e, &link, "WEB-1", "2026-12-21", "2026-12-22");
    assert_eq!(pulled(&e.push_due()), (0, 0));
    assert_eq!(dates(&e, "WEB-1").0.as_deref(), Some("2026-12-14"));

    // Turned on again: it starts from now; what was moved while it was off
    // is not taken, and Check now puts it back.
    e.svc.command(&e.owner, None, |w| cal::link_two_way(w, &link, true)).unwrap();
    assert!(e.link(&link).sync_token.is_none());
    assert_eq!(pulled(&e.push_due()), (0, 0));
    assert_eq!(dates(&e, "WEB-1").0.as_deref(), Some("2026-12-14"));
    e.push_full(&link);
    assert_eq!(google_dates(&e, &link, "WEB-1"), ("2026-12-14".into(), "2026-12-19".into()));
    // And then it works again.
    move_in_google(&e, &link, "WEB-1", "2026-12-15", "2026-12-20");
    assert_eq!(pulled(&e.push_due()), (1, 0));
    assert_eq!(dates(&e, "WEB-1"), (Some("2026-12-15".into()), Some("2026-12-19".into()), None));
}
