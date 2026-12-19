//! Google Drive on the Google link (docs/GOOGLE.md) against a fake Google
//! that keeps one grant per account (as Google does: a revoke of any token
//! ends the whole grant, and a new consent with include_granted_scopes adds
//! to it) and a fake Drive (files.create for folders, multipart and
//! resumable uploads, files.list with Crewline's queries, files.get, media
//! downloads, trash, about).
//!
//! Covers: incremental consent adds drive.file only (never a broader Drive
//! scope) and never revokes the shared grant; the folders are made once and
//! found again; reports are saved, recorded and logged, and refresh marks
//! the ones deleted or trashed in Drive; backups go up encrypted, without
//! the secrets file or any token, and the last N stay; restore from Drive
//! goes through the hostile-file checks, also with an exported key file on
//! another computer; Disconnect Drive keeps the files and revokes only when
//! Calendar is off too; the weekly report; a locked workspace; no token in
//! the log or the exports.

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use crewline_core::api::{App, AppKind, Mode};
use crewline_core::features::calendar::google::{self, Endpoints, Timing, crypt, drive, oauth, push};
use crewline_core::features::calendar::{export, service as cal, util};
use crewline_core::ops::{backup, restore};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Service};
use serde_json::{Value, json};

const CLIENT_ID: &str = "fake-client.apps.googleusercontent.com";
const CLIENT_SECRET: &str = "GOCSPX-fake-desktop-secret";
const CAL: &str = "https://www.googleapis.com/auth/calendar.app.created";
const DRIVE: &str = "https://www.googleapis.com/auth/drive.file";

// ---- The fake Google ----

#[derive(Default, Clone)]
struct Grant {
    scopes: BTreeSet<String>,
    revoked: bool,
}

#[derive(Default, Clone, Debug)]
struct FFile {
    name: String,
    mime: String,
    parents: Vec<String>,
    props: serde_json::Map<String, Value>,
    trashed: bool,
    data: Vec<u8>,
    owner: String,
}

#[derive(Default)]
struct Fake {
    /// code -> (challenge, redirect, requested scopes)
    codes: HashMap<String, (String, String, BTreeSet<String>)>,
    grants: HashMap<String, Grant>,
    /// token (refresh or access) -> account
    tokens: HashMap<String, String>,
    next_email: String,
    /// A scope the person unticks on Google's page.
    untick: Option<String>,
    /// Every auth page request's query.
    auth_requests: Vec<HashMap<String, String>>,
    revokes: usize,
    files: BTreeMap<String, FFile>,
    /// upload id -> (metadata, total, bytes so far)
    sessions: HashMap<String, (Value, usize, Vec<u8>)>,
    multipart: usize,
    resumable: usize,
    calendars: BTreeMap<String, BTreeMap<String, Value>>,
    n: u64,
    port: u16,
}

type FakeState = Arc<Mutex<Fake>>;

fn bad(status: StatusCode, err: &str) -> Response {
    (status, Json(json!({ "error": err }))).into_response()
}

fn api_err(status: StatusCode, reason: &str) -> Response {
    (status, Json(json!({ "error": { "message": reason, "errors": [{ "reason": reason }] } }))).into_response()
}

async fn auth(State(f): State<FakeState>, Query(q): Query<HashMap<String, String>>) -> Response {
    let mut f = f.lock().unwrap();
    f.auth_requests.push(q.clone());
    assert_eq!(q["client_id"], CLIENT_ID);
    f.n += 1;
    let code = format!("code-{}", f.n);
    let scopes: BTreeSet<String> = q["scope"].split(' ').map(str::to_string).collect();
    f.codes.insert(code.clone(), (q["code_challenge"].clone(), q["redirect_uri"].clone(), scopes));
    let loc = format!("{}?code={code}&state={}", q["redirect_uri"], google::http::enc(&q["state"]));
    (StatusCode::FOUND, [(header::LOCATION, loc)]).into_response()
}

fn b64(v: &Value) -> String {
    util::b64url(v.to_string().as_bytes())
}

async fn token(State(f): State<FakeState>, Form(p): Form<HashMap<String, String>>) -> Response {
    let mut f = f.lock().unwrap();
    if p.get("client_id").map(String::as_str) != Some(CLIENT_ID)
        || p.get("client_secret").map(String::as_str) != Some(CLIENT_SECRET)
    {
        return bad(StatusCode::UNAUTHORIZED, "invalid_client");
    }
    f.n += 1;
    let n = f.n;
    match p["grant_type"].as_str() {
        "authorization_code" => {
            let Some((challenge, redirect, mut asked)) = f.codes.remove(&p["code"]) else {
                return bad(StatusCode::BAD_REQUEST, "invalid_grant");
            };
            if util::b64url(&util::sha256(p["code_verifier"].as_bytes())) != challenge || p["redirect_uri"] != redirect
            {
                return bad(StatusCode::BAD_REQUEST, "invalid_grant");
            }
            if let Some(u) = f.untick.clone() {
                asked.remove(&u);
            }
            let email = f.next_email.clone();
            // One grant per account: a new consent adds to it (a revoked
            // grant starts again).
            let g = f.grants.entry(email.clone()).or_default();
            if g.revoked {
                *g = Grant::default();
            }
            g.scopes.extend(asked.into_iter().filter(|s| s.starts_with("https://")));
            let scope = g.scopes.iter().cloned().collect::<Vec<_>>().join(" ");
            let refresh = format!("1//refresh-{n}");
            let access = format!("ya29.access-{n}");
            f.tokens.insert(refresh.clone(), email.clone());
            f.tokens.insert(access.clone(), email.clone());
            let id_token = format!("{}.{}.sig", b64(&json!({"alg": "RS256"})), b64(&json!({ "email": email })));
            Json(json!({
                "access_token": access, "refresh_token": refresh, "expires_in": 3599,
                "scope": format!("openid {scope}"), "token_type": "Bearer", "id_token": id_token,
            }))
            .into_response()
        }
        "refresh_token" => {
            let r = p["refresh_token"].clone();
            let Some(email) = f.tokens.get(&r).cloned() else { return bad(StatusCode::BAD_REQUEST, "invalid_grant") };
            if f.grants.get(&email).is_none_or(|g| g.revoked) {
                return bad(StatusCode::BAD_REQUEST, "invalid_grant");
            }
            let access = format!("ya29.access-{n}");
            f.tokens.insert(access.clone(), email);
            Json(json!({ "access_token": access, "expires_in": 3599, "token_type": "Bearer" })).into_response()
        }
        _ => bad(StatusCode::BAD_REQUEST, "unsupported_grant_type"),
    }
}

/// A revoke of any token ends the account's whole grant, as at Google.
async fn revoke(State(f): State<FakeState>, Form(p): Form<HashMap<String, String>>) -> Response {
    let mut f = f.lock().unwrap();
    f.revokes += 1;
    let Some(email) = f.tokens.get(&p["token"]).cloned() else { return bad(StatusCode::BAD_REQUEST, "invalid_token") };
    if let Some(g) = f.grants.get_mut(&email) {
        g.revoked = true;
    }
    StatusCode::OK.into_response()
}

/// The account a bearer token acts for, when its grant has `scope`.
fn who(f: &Fake, h: &HeaderMap, scope: &str) -> Result<String, Response> {
    let t = h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("");
    let Some(email) = f.tokens.get(t) else { return Err(api_err(StatusCode::UNAUTHORIZED, "authError")) };
    match f.grants.get(email) {
        Some(g) if !g.revoked && g.scopes.contains(scope) => Ok(email.clone()),
        Some(g) if !g.revoked => Err(api_err(StatusCode::FORBIDDEN, "insufficientPermissions")),
        _ => Err(api_err(StatusCode::UNAUTHORIZED, "authError")),
    }
}

fn file_json(id: &str, f: &FFile) -> Value {
    json!({
        "id": id, "name": f.name, "mimeType": f.mime, "parents": f.parents, "trashed": f.trashed,
        "size": f.data.len().to_string(), "appProperties": f.props,
        "webViewLink": format!("https://drive.google.com/file/d/{id}/view"),
        "createdTime": "2026-12-20T10:00:00.000Z",
    })
}

fn quoted_after<'a>(q: &'a str, marker: &str) -> Option<&'a str> {
    let i = q.find(marker)? + marker.len();
    let rest = q[i..].trim_start().strip_prefix('\'')?;
    Some(&rest[..rest.find('\'')?])
}

/// Crewline's queries: parents, mimeType, one appProperties pair, trashed = false.
fn matches(q: &str, f: &FFile) -> bool {
    if q.contains("trashed = false") && f.trashed {
        return false;
    }
    if let Some(n) = quoted_after(q, "name contains")
        && !f.name.contains(n)
    {
        return false;
    }
    if let Some(i) = q.find(" in parents") {
        let lit = q[..i].trim_end().trim_end_matches('\'');
        let parent = &lit[lit.rfind('\'').map(|j| j + 1).unwrap_or(0)..];
        if !f.parents.iter().any(|p| p == parent) {
            return false;
        }
    }
    if let Some(m) = quoted_after(q, "mimeType =")
        && f.mime != m
    {
        return false;
    }
    if let (Some(k), Some(v)) = (quoted_after(q, "key="), quoted_after(q, "value=")) {
        return f.props.get(k).and_then(Value::as_str) == Some(v);
    }
    true
}

impl Fake {
    fn new_id(&mut self) -> String {
        self.n += 1;
        format!("f{}", self.n)
    }

    fn add(&mut self, meta: &Value, data: Vec<u8>, owner: &str) -> String {
        let id = self.new_id();
        let file = FFile {
            name: meta["name"].as_str().unwrap_or_default().into(),
            mime: meta["mimeType"].as_str().unwrap_or("application/octet-stream").into(),
            parents: meta["parents"]
                .as_array()
                .map(|a| a.iter().filter_map(|p| p.as_str().map(String::from)).collect())
                .unwrap_or_default(),
            props: meta["appProperties"].as_object().cloned().unwrap_or_default(),
            trashed: false,
            data,
            owner: owner.into(),
        };
        self.files.insert(id.clone(), file);
        id
    }
}

async fn about(State(f): State<FakeState>, h: HeaderMap) -> Response {
    let f = f.lock().unwrap();
    match who(&f, &h, DRIVE) {
        Ok(email) => {
            Json(json!({ "user": { "emailAddress": email }, "storageQuota": { "limit": "16106127360", "usage": "1" } }))
                .into_response()
        }
        Err(r) => r,
    }
}

async fn files(
    State(f): State<FakeState>,
    h: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let mut f = f.lock().unwrap();
    let email = match who(&f, &h, DRIVE) {
        Ok(e) => e,
        Err(r) => return r,
    };
    if method == Method::POST {
        let meta: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(meta["mimeType"], "application/vnd.google-apps.folder", "only folders are made without an upload");
        let id = f.add(&meta, vec![], &email);
        return Json(file_json(&id, &f.files[&id])).into_response();
    }
    let query = q.get("q").cloned().unwrap_or_default();
    let list: Vec<Value> = f
        .files
        .iter()
        .filter(|(_, x)| x.owner == email && matches(&query, x))
        .map(|(id, x)| file_json(id, x))
        .collect();
    Json(json!({ "files": list })).into_response()
}

async fn one_file(
    State(f): State<FakeState>,
    h: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let mut f = f.lock().unwrap();
    let email = match who(&f, &h, DRIVE) {
        Ok(e) => e,
        Err(r) => return r,
    };
    let Some(file) = f.files.get_mut(&id).filter(|x| x.owner == email) else {
        return api_err(StatusCode::NOT_FOUND, "notFound");
    };
    if method == Method::PATCH {
        let b: Value = serde_json::from_slice(&body).unwrap();
        if let Some(t) = b["trashed"].as_bool() {
            file.trashed = t;
        }
    }
    if q.get("alt").map(String::as_str) == Some("media") {
        return (StatusCode::OK, file.data.clone()).into_response();
    }
    Json(file_json(&id, file)).into_response()
}

fn multipart(ct: &str, body: &[u8]) -> (Value, Vec<u8>) {
    let boundary = ct.split("boundary=").nth(1).unwrap();
    let sep = format!("--{boundary}\r\n");
    let s = body;
    let find = |hay: &[u8], needle: &[u8], from: usize| {
        hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
    };
    let first = find(s, sep.as_bytes(), 0).unwrap() + sep.len();
    let meta_start = find(s, b"\r\n\r\n", first).unwrap() + 4;
    let meta_end = find(s, format!("\r\n--{boundary}\r\n").as_bytes(), meta_start).unwrap();
    let meta: Value = serde_json::from_slice(&s[meta_start..meta_end]).unwrap();
    let data_start = find(s, b"\r\n\r\n", meta_end + 4).unwrap() + 4;
    let data_end = find(s, format!("\r\n--{boundary}--").as_bytes(), data_start).unwrap();
    (meta, s[data_start..data_end].to_vec())
}

async fn upload(
    State(f): State<FakeState>,
    h: HeaderMap,
    method: Method,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let mut f = f.lock().unwrap();
    let email = match who(&f, &h, DRIVE) {
        Ok(e) => e,
        Err(r) => return r,
    };
    match (method, q.get("uploadType").map(String::as_str)) {
        (Method::POST, Some("multipart")) => {
            f.multipart += 1;
            let ct = h[header::CONTENT_TYPE].to_str().unwrap().to_string();
            assert!(ct.starts_with("multipart/related"), "{ct}");
            let (meta, data) = multipart(&ct, &body);
            let id = f.add(&meta, data, &email);
            Json(file_json(&id, &f.files[&id])).into_response()
        }
        (Method::POST, Some("resumable")) => {
            f.resumable += 1;
            let meta: Value = serde_json::from_slice(&body).unwrap();
            let total: usize = h["x-upload-content-length"].to_str().unwrap().parse().unwrap();
            f.n += 1;
            let uid = format!("u{}", f.n);
            f.sessions.insert(uid.clone(), (meta, total, Vec::new()));
            let loc = format!("http://127.0.0.1:{}/upload/drive/v3/files?uploadType=resumable&upload_id={uid}", f.port);
            (StatusCode::OK, [(header::LOCATION, loc)]).into_response()
        }
        (Method::PUT, _) => {
            let uid = q["upload_id"].clone();
            let range = h["content-range"].to_str().unwrap().to_string();
            let (meta, total, mut got) = f.sessions.remove(&uid).unwrap();
            let start: usize =
                range.trim_start_matches("bytes ").split('-').next().unwrap().parse().unwrap_or(got.len());
            assert_eq!(start, got.len(), "pieces arrive in order");
            got.extend_from_slice(&body);
            if got.len() < total {
                let r = format!("bytes=0-{}", got.len() - 1);
                f.sessions.insert(uid, (meta, total, got));
                return (StatusCode::PERMANENT_REDIRECT, [("range", r)]).into_response();
            }
            let id = f.add(&meta, got, &email);
            Json(file_json(&id, &f.files[&id])).into_response()
        }
        _ => bad(StatusCode::BAD_REQUEST, "badRequest"),
    }
}

// A small Calendar, enough for a push.
async fn calendars(State(f): State<FakeState>, h: HeaderMap) -> Response {
    let mut f = f.lock().unwrap();
    if let Err(r) = who(&f, &h, CAL) {
        return r;
    }
    f.n += 1;
    let id = format!("c{}@group.calendar.google.com", f.n);
    f.calendars.insert(id.clone(), BTreeMap::new());
    Json(json!({ "id": id })).into_response()
}

async fn one_cal(State(f): State<FakeState>, h: HeaderMap, Path(id): Path<String>) -> Response {
    let f = f.lock().unwrap();
    if let Err(r) = who(&f, &h, CAL) {
        return r;
    }
    if !f.calendars.contains_key(&id) {
        return api_err(StatusCode::NOT_FOUND, "notFound");
    }
    Json(json!({ "id": id, "description": "" })).into_response()
}

async fn events(
    State(f): State<FakeState>,
    h: HeaderMap,
    method: Method,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let mut f = f.lock().unwrap();
    if let Err(r) = who(&f, &h, CAL) {
        return r;
    }
    let Some(cal) = f.calendars.get_mut(&id) else { return api_err(StatusCode::NOT_FOUND, "notFound") };
    if method == Method::GET {
        let items: Vec<Value> = cal.values().filter(|e| e["status"] != "cancelled").cloned().collect();
        return Json(json!({ "items": items })).into_response();
    }
    let b: Value = serde_json::from_slice(&body).unwrap();
    cal.insert(b["id"].as_str().unwrap().into(), b.clone());
    Json(b).into_response()
}

async fn one_event(
    State(f): State<FakeState>,
    h: HeaderMap,
    method: Method,
    Path((id, eid)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let mut f = f.lock().unwrap();
    if let Err(r) = who(&f, &h, CAL) {
        return r;
    }
    let Some(cal) = f.calendars.get_mut(&id) else { return api_err(StatusCode::NOT_FOUND, "notFound") };
    match method {
        Method::DELETE => {
            if let Some(e) = cal.get_mut(&eid) {
                e["status"] = json!("cancelled");
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Method::PUT => {
            let b: Value = serde_json::from_slice(&body).unwrap();
            cal.insert(eid, b.clone());
            Json(b).into_response()
        }
        _ => match cal.get(&eid) {
            Some(e) => Json(e.clone()).into_response(),
            None => api_err(StatusCode::NOT_FOUND, "notFound"),
        },
    }
}

fn start_fake(rt: &tokio::runtime::Runtime) -> FakeState {
    let f: FakeState = Arc::new(Mutex::new(Fake { next_email: "asha@example.com".into(), ..Default::default() }));
    let router = Router::new()
        .route("/o/oauth2/v2/auth", get(auth))
        .route("/token", post(token))
        .route("/revoke", post(revoke))
        .route("/drive/v3/about", get(about))
        .route("/drive/v3/files", get(files).post(files))
        .route("/drive/v3/files/{id}", get(one_file).patch(one_file))
        .route("/upload/drive/v3/files", post(upload).put(upload))
        .route("/calendar/v3/calendars", post(calendars))
        .route("/calendar/v3/calendars/{id}", get(one_cal).patch(one_cal))
        .route("/calendar/v3/calendars/{id}/events", get(events).post(events))
        .route("/calendar/v3/calendars/{id}/events/{eid}", get(one_event).put(one_event).delete(one_event))
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(f.clone());
    let l = rt.block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0))).unwrap();
    f.lock().unwrap().port = l.local_addr().unwrap().port();
    rt.spawn(async move { axum::serve(l, router).await.unwrap() });
    f
}

// ---- The Crewline side ----

struct Env {
    rt: tokio::runtime::Runtime,
    app: Arc<App>,
    svc: Arc<Service>,
    owner: Actor,
    me: String,
    fake: FakeState,
    dir: std::path::PathBuf,
    _tmp: tempfile::TempDir,
}

fn env_with(fake: Option<FakeState>, rt: Option<tokio::runtime::Runtime>) -> Env {
    let rt = rt
        .unwrap_or_else(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap());
    let fake = fake.unwrap_or_else(|| start_fake(&rt));
    let common::Ws { dir: tmp, lock, svc, owner } = common::workspace();
    let me = owner.user_id.clone().unwrap();
    let me2 = me.clone();
    svc.command(&owner, None, move |w| {
        let web = project::create(
            w,
            &NewProject { key: "WEB".into(), name: "Website".into(), colour: None, description: None, status: None },
        )?;
        let t = |title: &str, rest: Value| NewTask { title: title.into(), rest: rest.as_object().unwrap().clone() };
        task::create(
            w,
            &web,
            &t("Content <script>alert(1)</script> audit", json!({"planned_end": "2026-12-11", "assignee_id": me2})),
        )?;
        let done = task::create(w, &web, &t("Wireframes & sitemap", json!({"planned_end": "2026-12-09"})))?;
        task::update(w, &done, json!({"status": "done", "completed_at": "2026-12-10"}).as_object().unwrap())?;
        Ok(())
    })
    .unwrap();
    let svc = Arc::new(Service::new(svc.store_arc()));
    let storage = crewline_core::config::Storage::inspect(tmp.path());
    let app = Arc::new(
        App::new(Mode::Normal(svc.clone()), 1, "a".repeat(64), Arc::new(lock), storage).with_kind(AppKind::Desktop),
    );
    let st = &app.slices.calendar.google;
    let port = fake.lock().unwrap().port;
    *st.endpoints.write().unwrap() = Endpoints::at(&format!("http://127.0.0.1:{port}"));
    *st.timing.write().unwrap() = Timing {
        gather: Duration::ZERO,
        backoff: Duration::from_millis(5),
        retries: 2,
        poll: Duration::from_secs(3600),
        full_check: chrono::Duration::hours(24),
        listener_port: None,
    };
    let dir = tmp.path().to_path_buf();
    let json = json!({"installed": {"client_id": CLIENT_ID, "client_secret": CLIENT_SECRET}}).to_string();
    google::set_client(
        &svc,
        &owner,
        &dir,
        &google::ClientInput { kind: "desktop".into(), json: Some(json), ..Default::default() },
    )
    .unwrap();
    Env { rt, app, svc, owner, me, fake, dir, _tmp: tmp }
}

fn env() -> Env {
    env_with(None, None)
}

fn fetch(url: &str) -> (u16, Option<String>, String) {
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).build().into();
    let mut res = agent.get(url).call().unwrap();
    let loc = res.headers().get("location").map(|v| v.to_str().unwrap().to_string());
    (res.status().as_u16(), loc, res.body_mut().read_to_string().unwrap_or_default())
}

impl Env {
    fn st(&self) -> &google::GoogleState {
        &self.app.slices.calendar.google
    }

    /// One consent, played through the browser; answers the browser tab's text.
    fn consent(&self, purpose: oauth::Purpose) -> (String, String) {
        let started = self.rt.block_on(oauth::start_for(&self.app, &self.me, None, "mine", vec![], purpose)).unwrap();
        let (status, loc, _) = fetch(&started.auth_url);
        assert_eq!(status, 302);
        let (_, _, body) = fetch(&loc.unwrap());
        (started.flow_id, body)
    }

    fn connect(&self, purpose: oauth::Purpose) -> String {
        let (flow, page) = self.consent(purpose);
        assert!(page.contains("Crewline is connected to"), "{page}");
        let c = oauth::take_confirmed(self.st(), &flow, &self.me).unwrap();
        push::save_confirmed(&self.svc, self.st(), AppKind::Desktop, &self.owner, &self.dir, &c).unwrap()
    }

    fn link(&self) -> Option<push::Link> {
        self.svc.store().read(|c| push::link_of_user(c, &self.me)).unwrap()
    }

    fn session(&self) -> drive::Session<'_> {
        drive::Session::open(&self.svc, self.st(), AppKind::Desktop, &self.me).unwrap()
    }

    fn folders(&self) -> drive::Folders {
        self.session().folders(&self.owner).unwrap()
    }

    fn grant_live(&self) -> bool {
        self.fake.lock().unwrap().grants.get("asha@example.com").is_some_and(|g| !g.revoked)
    }

    fn files_named(&self, prefix: &str) -> Vec<FFile> {
        self.fake.lock().unwrap().files.values().filter(|f| f.name.starts_with(prefix)).cloned().collect()
    }

    fn count(&self, sql: &str) -> i64 {
        self.svc.store().read(|c| Ok(c.query_row(sql, [], |r| r.get(0))?)).unwrap()
    }

    fn save(&self, name: &str, mime: &str, body: &str) -> drive::SavedFile {
        drive::save(&self.svc, self.st(), AppKind::Desktop, &self.owner, "report", name, mime, body.as_bytes()).unwrap()
    }

    fn backups_on(&self, keep: i64) {
        let me = self.me.clone();
        self.svc.command(&self.owner, None, move |w| cal::drive_backup_set(w, Some(&me), keep)).unwrap();
    }

    fn backup_now(&self, fresh: bool) -> drive::BackupOutcome {
        drive::backup_now(&self.svc, self.st(), AppKind::Desktop, &self.dir, fresh).unwrap()
    }
}

fn tar_entries(path: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut a = tar::Archive::new(std::fs::File::open(path).unwrap());
    for e in a.entries().unwrap() {
        let mut e = e.unwrap();
        let name = e.path().unwrap().to_string_lossy().to_string();
        let mut data = Vec::new();
        e.read_to_end(&mut data).unwrap();
        out.push((name, data));
    }
    out
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

// ---- The tests ----

#[test]
fn drive_joins_the_calendar_link_with_incremental_consent_and_folders_are_made_once() {
    let e = env();
    let link = e.connect(oauth::Purpose::Calendar);
    // Adding Drive: the same link, asking for exactly what it will use.
    let drive_link = e.connect(oauth::Purpose::Drive);
    assert_eq!(drive_link, link, "one Google link per person");
    {
        let f = e.fake.lock().unwrap();
        let q = f.auth_requests.last().unwrap();
        let scopes: BTreeSet<&str> = q["scope"].split(' ').collect();
        assert_eq!(scopes, BTreeSet::from([CAL, DRIVE, "openid", "email"]), "{q:?}");
        assert_eq!(q.get("include_granted_scopes").map(String::as_str), Some("true"));
        for q in &f.auth_requests {
            for s in q["scope"].split(' ') {
                assert!(!s.contains("/auth/drive") || s == DRIVE, "never a broader Drive scope: {s}");
            }
        }
        assert_eq!(f.revokes, 0, "the shared grant is never revoked");
    }
    let l = e.link().unwrap();
    assert!(l.calendar_on && l.drive_on);
    assert!(l.scopes.as_deref().unwrap().contains(DRIVE));
    assert!(e.grant_live());
    // The folders: made once, recorded and logged.
    let f1 = e.folders();
    let f2 = e.folders();
    assert_eq!(f1, f2);
    let folders: Vec<FFile> = e
        .fake
        .lock()
        .unwrap()
        .files
        .values()
        .filter(|f| f.mime == "application/vnd.google-apps.folder")
        .cloned()
        .collect();
    assert_eq!(folders.len(), 3, "{folders:?}");
    assert!(folders.iter().any(|f| f.name == "Crewline – Northwind Studio" && f.parents.is_empty()));
    assert!(folders.iter().any(|f| f.name == "Backups" && f.parents == vec![f1.root.clone()]));
    assert!(folders.iter().any(|f| f.name == "Reports" && f.parents == vec![f1.root.clone()]));
    assert_eq!(
        e.count("SELECT count(*) FROM activity_event WHERE entity_type = 'google_drive' AND action = 'created'"),
        1
    );
    // The record lost (a link removed and made again): found by the tag,
    // never made twice.
    e.svc.store().write(|tx| Ok(tx.execute("DELETE FROM google_drive", []).map(|_| ())?)).unwrap();
    assert_eq!(e.folders(), f1);
    // The root trashed in Drive: a new one, with new subfolders.
    e.fake.lock().unwrap().files.get_mut(&f1.root).unwrap().trashed = true;
    let f3 = e.folders();
    assert_ne!(f3.root, f1.root);
    assert_ne!(f3.backups, f1.backups);
}

#[test]
fn an_unticked_drive_box_or_another_account_keeps_nothing_and_never_ends_calendar() {
    let e = env();
    e.connect(oauth::Purpose::Calendar);
    e.fake.lock().unwrap().untick = Some(DRIVE.into());
    let (_, page) = e.consent(oauth::Purpose::Drive);
    assert!(page.contains("Google Drive access was not allowed"), "{page}");
    assert!(!e.link().unwrap().drive_on);
    assert!(e.grant_live(), "Calendar's grant is not revoked");
    e.fake.lock().unwrap().untick = None;
    // Another Google account for Drive than Calendar's: refused, and that
    // account's own new grant is given back.
    e.fake.lock().unwrap().next_email = "bob@example.com".into();
    let (flow, _) = e.consent(oauth::Purpose::Drive);
    let c = oauth::take_confirmed(e.st(), &flow, &e.me).unwrap();
    let err = push::save_confirmed(&e.svc, e.st(), AppKind::Desktop, &e.owner, &e.dir, &c).unwrap_err().to_string();
    assert!(err.contains("one Google account for both"), "{err}");
    assert!(e.fake.lock().unwrap().grants["bob@example.com"].revoked);
    assert!(e.grant_live());
    let l = e.link().unwrap();
    assert_eq!((l.google_email.as_str(), l.drive_on, l.calendar_on), ("asha@example.com", false, true));
}

#[test]
fn reports_are_saved_recorded_logged_and_refresh_marks_files_gone_from_drive() {
    let e = env();
    // Drive alone: a link with Calendar off.
    e.connect(oauth::Purpose::Drive);
    let l = e.link().unwrap();
    assert!(l.drive_on && !l.calendar_on);
    assert!(e.fake.lock().unwrap().auth_requests[0]["scope"].split(' ').all(|s| s != CAL));
    let report = e
        .svc
        .store()
        .read(|c| {
            crewline_core::features::calendar::report::done_report(
                c,
                "2026-12-01",
                "2026-12-31",
                util::date("2026-12-20").unwrap(),
            )
        })
        .unwrap();
    let html = crewline_core::features::calendar::report::done_html(&report);
    assert!(html.contains("Wireframes &amp; sitemap"));
    assert!(!html.contains("<script>"), "every string is escaped, and the page has no script");
    let a = e.save("crewline-done-2026-12-01-to-2026-12-31.html", "text/html", &html);
    let csv = e.svc.store().read(|c| export::tasks_csv(c, &export::TaskFilter::default())).unwrap();
    let b = drive::save(
        &e.svc,
        e.st(),
        AppKind::Desktop,
        &e.owner,
        "export",
        "crewline-tasks.csv",
        "text/csv",
        csv.as_bytes(),
    )
    .unwrap();
    let folders = e.folders();
    {
        let f = e.fake.lock().unwrap();
        let fa = &f.files[&a.drive_file_id];
        assert_eq!(fa.parents, vec![folders.reports.clone()]);
        assert_eq!(fa.data, html.as_bytes());
        assert_eq!(f.files[&b.drive_file_id].mime, "text/csv");
    }
    assert!(a.web_view_link.as_deref().unwrap().starts_with("https://drive.google.com/"));
    // Recorded, and logged as the person who saved it.
    let rows = e.svc.store().read(|c| drive::saved_files(c, &e.me, false)).unwrap();
    assert_eq!(rows.len(), 2);
    let logged: Vec<(String, Option<String>)> = e
        .svc
        .store()
        .read(|c| {
            let mut s = c.prepare("SELECT entity_id, actor_id FROM activity_event WHERE entity_type = 'drive_file' AND action = 'created'")?;
            Ok(s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap();
    assert_eq!(logged.len(), 2);
    assert!(logged.iter().all(|(_, who)| who.as_deref() == Some(e.me.as_str())));
    // One trashed in Drive and one deleted there: refresh marks both, once.
    {
        let mut f = e.fake.lock().unwrap();
        f.files.get_mut(&a.drive_file_id).unwrap().trashed = true;
        f.files.remove(&b.drive_file_id);
    }
    assert_eq!(drive::refresh(&e.svc, e.st(), AppKind::Desktop, &e.owner, false).unwrap(), 2);
    assert_eq!(drive::refresh(&e.svc, e.st(), AppKind::Desktop, &e.owner, false).unwrap(), 0);
    let rows = e.svc.store().read(|c| drive::saved_files(c, &e.me, false)).unwrap();
    assert!(rows.iter().all(|r| r.deleted));
    assert_eq!(e.count("SELECT count(*) FROM activity_event WHERE entity_type = 'drive_file' AND action = 'updated' AND changes LIKE '%in_drive%'"), 2);
}

#[test]
fn backups_go_up_encrypted_without_secrets_or_tokens_and_the_last_n_stay() {
    let e = env();
    e.connect(oauth::Purpose::Calendar);
    e.connect(oauth::Purpose::Drive);
    // The secrets file exists (the token key is in it) and joins local backups.
    assert!(google::secrets_path(&e.dir).exists());
    e.backups_on(2);
    let first = e.backup_now(true);
    let up = first.uploaded.clone().unwrap();
    assert!(up.name.starts_with("crewline-backup-") && up.name.ends_with(".tar.crwl"), "{}", up.name);
    let local = backup::last_backup(&e.dir).unwrap();
    assert!(tar_entries(&local).iter().any(|(n, _)| n == "secrets.json"), "the local backup has the secrets file");
    let data = e.fake.lock().unwrap().files[&up.drive_file_id].data.clone();
    assert!(data.starts_with(crypt::MAGIC));
    assert!(!contains(&data, b"SQLite format 3"), "encrypted");
    // Decrypted with this install's key: the manifest and the database only,
    // with no refresh token left in it.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("b.crwl"), &data).unwrap();
    crypt::decrypt_file(&crypt::backup_key(&e.dir).unwrap(), &tmp.path().join("b.crwl"), &tmp.path().join("b.tar"))
        .unwrap();
    let entries = tar_entries(&tmp.path().join("b.tar"));
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, vec!["manifest.json", "crewline.db"]);
    let db = &entries[1].1;
    let sealed = e.link().unwrap().refresh_token.unwrap();
    assert!(!contains(db, sealed.as_bytes()), "the sealed refresh token is not in the copy");
    let secrets = std::fs::read(google::secrets_path(&e.dir)).unwrap();
    let secrets: Value = serde_json::from_slice(&secrets).unwrap();
    for v in secrets
        .as_object()
        .unwrap()
        .values()
        .flat_map(|v| v.as_object().cloned().unwrap_or_default().into_values().chain([v.clone()]))
    {
        if let Some(s) = v.as_str().filter(|s| s.len() >= 16) {
            assert!(!contains(db, s.as_bytes()) && !contains(&data, s.as_bytes()), "a secret went up");
        }
    }
    std::fs::write(tmp.path().join("c.db"), db).unwrap();
    let c = rusqlite::Connection::open(tmp.path().join("c.db")).unwrap();
    let left: i64 = c.query_row("SELECT count(refresh_token) FROM google_link", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
    restore::check_hostile(&tmp.path().join("c.db"), "desktop").unwrap();
    // The worker uploads a new local backup once, and only once.
    std::thread::sleep(Duration::from_millis(1100));
    backup::backup(&e.dir, None).unwrap();
    let today = util::today();
    drive::tick(&e.svc, e.st(), AppKind::Desktop, &e.dir, today);
    drive::tick(&e.svc, e.st(), AppKind::Desktop, &e.dir, today);
    assert_eq!(e.files_named("crewline-backup-").len(), 2);
    // A third: the oldest goes to Drive's trash, and its record is marked.
    std::thread::sleep(Duration::from_millis(1100));
    let third = e.backup_now(true);
    assert_eq!(third.trashed, 1);
    let live: Vec<FFile> = e.files_named("crewline-backup-").into_iter().filter(|f| !f.trashed).collect();
    assert_eq!(live.len(), 2);
    assert!(e.fake.lock().unwrap().files[&up.drive_file_id].trashed);
    assert_eq!(e.count("SELECT count(*) FROM drive_file WHERE kind = 'backup' AND deleted = 1"), 1);
    let s = e.svc.store().read(drive::backup_settings).unwrap();
    assert!(s.last_success_at.is_some() && s.last_error.is_none());
    assert_eq!(s.last_uploaded.as_deref(), backup::last_backup(&e.dir).unwrap().file_name().and_then(|n| n.to_str()));
}

#[test]
fn a_large_file_goes_up_in_pieces() {
    let e = env();
    e.connect(oauth::Purpose::Drive);
    let s = e.session();
    let tmp = tempfile::tempdir().unwrap();
    let big = tmp.path().join("big");
    let data: Vec<u8> = (0..(google::http::CHUNK + 3 * 1024 * 1024)).map(|i| (i % 253) as u8).collect();
    std::fs::write(&big, &data).unwrap();
    let token = e.st().access.lock().unwrap().values().next().unwrap().0.clone();
    let g = google::http::Google::new(e.st().endpoints(), e.st().timing());
    let f = g
        .drive_upload_file(
            &token,
            &json!({"name": "big.bin", "parents": [e.folders().backups]}),
            "application/octet-stream",
            &big,
        )
        .unwrap();
    let fake = e.fake.lock().unwrap();
    assert_eq!((fake.resumable, fake.files[&f.id].data.len()), (1, data.len()));
    assert_eq!(fake.files[&f.id].data, data);
    drop(s);
}

#[test]
fn restore_from_drive_goes_through_the_hostile_file_checks() {
    let e = env();
    e.connect(oauth::Purpose::Drive);
    e.backups_on(14);
    let up = e.backup_now(true).uploaded.unwrap();
    let list = drive::list_backups(&e.svc, e.st(), AppKind::Desktop, &e.me).unwrap();
    assert_eq!(list.iter().map(|f| f.id.clone()).collect::<Vec<_>>(), vec![up.drive_file_id.clone()]);
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("restored.tar");
    let name =
        drive::fetch_backup(&e.svc, e.st(), AppKind::Desktop, &e.dir, &e.me, &up.drive_file_id, None, &dest).unwrap();
    assert!(name.ends_with(".tar") && !name.ends_with(".crwl.tar"), "{name}");
    let p = restore::prepare(&e.dir, restore::Source::File(dest.clone())).unwrap();
    assert_eq!(p.info.instance_id, e.svc.store().read(crewline_core::ops::file_info).unwrap().instance_id);
    p.discard();
    // Through the desktop's own restore flow (the picked file's checks).
    let picked = crewline_core::features::moves::replace::pick(&e.app, dest.clone(), false, name).unwrap();
    assert_eq!(picked.workspace_name.as_deref(), Some("Northwind Studio"));
    // A file changed in Drive: refused, nothing left behind.
    let bad = tmp.path().join("bad.tar");
    {
        let mut f = e.fake.lock().unwrap();
        let d = &mut f.files.get_mut(&up.drive_file_id).unwrap().data;
        let i = d.len() / 2;
        d[i] ^= 0x40;
    }
    let err = drive::fetch_backup(&e.svc, e.st(), AppKind::Desktop, &e.dir, &e.me, &up.drive_file_id, None, &bad)
        .unwrap_err();
    assert!(err.to_string().contains("damaged"), "{err}");
    assert!(!bad.exists());
    // A hostile file, encrypted with the right key and tagged as a backup:
    // it decrypts, and the restore checks refuse it.
    let evil = tmp.path().join("evil.db");
    rusqlite::Connection::open(&evil).unwrap().execute_batch("CREATE TABLE x(a); PRAGMA user_version = 3;").unwrap();
    let enc = tmp.path().join("evil.crwl");
    crypt::encrypt_file(&crypt::backup_key(&e.dir).unwrap(), &evil, &enc).unwrap();
    let id = {
        let mut f = e.fake.lock().unwrap();
        let meta = json!({"name": "crewline-backup-20261220-000000.tar.crwl", "parents": [], "appProperties": {"crewline_backup": "x"}});
        f.add(&meta, std::fs::read(&enc).unwrap(), "asha@example.com")
    };
    let out = tmp.path().join("evil.tar");
    drive::fetch_backup(&e.svc, e.st(), AppKind::Desktop, &e.dir, &e.me, &id, None, &out).unwrap();
    assert!(restore::prepare(&e.dir, restore::Source::File(out.clone())).is_err());
    assert!(crewline_core::features::moves::replace::pick(&e.app, out.clone(), false, "evil.tar".into()).is_err());
    // Something that isn't one of Crewline's backups is never downloaded.
    let other = e.save("notes.html", "text/html", "<p>hi</p>");
    let err = drive::fetch_backup(&e.svc, e.st(), AppKind::Desktop, &e.dir, &e.me, &other.drive_file_id, None, &out)
        .unwrap_err();
    assert!(err.to_string().contains("not one of Crewline's backups"), "{err}");
}

#[test]
fn another_computer_restores_with_the_exported_key_file() {
    let a = env();
    a.connect(oauth::Purpose::Drive);
    a.backups_on(14);
    let up = a.backup_now(true).uploaded.unwrap();
    let key_file =
        crypt::export_key(&crypt::backup_key(&a.dir).unwrap(), Some("long enough phrase"), "Northwind Studio").unwrap();
    // A new computer, the same Google account.
    let Env { rt, fake, .. } = a;
    let b = env_with(Some(fake.clone()), Some(rt));
    b.connect(oauth::Purpose::Drive);
    // B has its own instance id and folder, and still finds A's backup.
    let list = drive::list_backups(&b.svc, b.st(), AppKind::Desktop, &b.me).unwrap();
    assert!(list.iter().any(|f| f.id == up.drive_file_id), "{list:?}");
    let tmp = tempfile::tempdir().unwrap();
    let dest = tmp.path().join("r.tar");
    let err = drive::fetch_backup(&b.svc, b.st(), AppKind::Desktop, &b.dir, &b.me, &up.drive_file_id, None, &dest)
        .unwrap_err();
    assert!(err.to_string().contains("another backup key"), "{err}");
    assert!(crypt::import_key(&key_file, Some("wrong phrase!")).is_err());
    let key = crypt::import_key(&key_file, Some("long enough phrase")).unwrap();
    drive::fetch_backup(&b.svc, b.st(), AppKind::Desktop, &b.dir, &b.me, &up.drive_file_id, Some(key), &dest).unwrap();
    restore::prepare(&b.dir, restore::Source::File(dest)).unwrap().discard();
}

#[test]
fn disconnect_drive_keeps_the_files_and_revokes_only_when_calendar_is_off_too() {
    let e = env();
    let link = e.connect(oauth::Purpose::Calendar);
    e.connect(oauth::Purpose::Drive);
    let folders = e.folders();
    let saved = e.save("r.csv", "text/csv", "a,b\n");
    e.backups_on(14);
    // Drive off, Calendar on: nothing revoked, the files and records stay,
    // and backups to Drive stop.
    let msg = drive::disconnect(&e.svc, e.st(), AppKind::Desktop, &e.owner, &e.me).unwrap();
    assert!(msg.contains("stay in your Google Drive"), "{msg}");
    let l = e.link().unwrap();
    assert!(l.calendar_on && !l.drive_on);
    assert!(e.grant_live());
    assert!(e.fake.lock().unwrap().files.contains_key(&saved.drive_file_id));
    assert_eq!(e.count("SELECT count(*) FROM drive_file"), 1);
    assert!(e.svc.store().read(drive::backup_settings).unwrap().user_id.is_none());
    assert!(drive::Session::open(&e.svc, e.st(), AppKind::Desktop, &e.me).is_err());
    // Back on: the same folders.
    e.connect(oauth::Purpose::Drive);
    assert_eq!(e.folders(), folders);
    // Calendar off, Drive on: the link stays, nothing revoked.
    push::push_link(&e.svc, e.st(), AppKind::Desktop, &link, true).unwrap();
    assert!(e.link().unwrap().calendar_id.is_some());
    let out = push::disconnect(&e.svc, e.st(), AppKind::Desktop, &e.owner, &link, "disconnected").unwrap();
    assert!(!out.revoked && !out.pending, "{out:?}");
    let l = e.link().unwrap();
    assert!(!l.calendar_on && l.drive_on && l.calendar_id.is_none());
    assert!(e.grant_live());
    assert!(push::push_due(&e.svc, e.st(), AppKind::Desktop).unwrap().is_empty(), "Calendar is off: nothing to push");
    e.save("still.csv", "text/csv", "ok\n");
    // Drive off as well: the link goes, and Crewline's access is revoked.
    drive::disconnect(&e.svc, e.st(), AppKind::Desktop, &e.owner, &e.me).unwrap();
    assert!(e.link().is_none());
    assert!(!e.grant_live());
    assert_eq!(e.files_named("r.csv").len(), 1, "the files stay in Drive");
}

#[test]
fn the_weekly_report_is_saved_once_each_monday() {
    let e = env();
    e.connect(oauth::Purpose::Drive);
    let wed = util::date("2026-12-16").unwrap();
    drive::set_weekly(&e.svc, &e.owner, true, wed).unwrap();
    assert_eq!(drive::weekly(&e.svc, e.st(), AppKind::Desktop, wed).unwrap(), 0, "the first one is next Monday's");
    let mon = util::date("2026-12-21").unwrap();
    assert_eq!(drive::weekly(&e.svc, e.st(), AppKind::Desktop, mon).unwrap(), 1);
    assert_eq!(drive::weekly(&e.svc, e.st(), AppKind::Desktop, util::date("2026-12-22").unwrap()).unwrap(), 0);
    let names: BTreeSet<String> = e.files_named("crewline-done-").into_iter().map(|f| f.name).collect();
    assert_eq!(
        names,
        BTreeSet::from([
            "crewline-done-2026-12-14-to-2026-12-20.html".to_string(),
            "crewline-done-2026-12-14-to-2026-12-20.csv".to_string()
        ])
    );
    drive::set_weekly(&e.svc, &e.owner, false, mon).unwrap();
    assert_eq!(drive::weekly(&e.svc, e.st(), AppKind::Desktop, util::date("2026-12-28").unwrap()).unwrap(), 0);
}

#[test]
fn a_locked_workspace_saves_nothing_to_drive() {
    let e = env();
    e.connect(oauth::Purpose::Drive);
    e.backups_on(14);
    e.svc
        .store()
        .write(|tx| {
            Ok(tx
                .execute("UPDATE instance SET lock = 'moved', moved_to = 'https://plan.example.com'", [])
                .map(|_| ())?)
        })
        .unwrap();
    let err = drive::save(&e.svc, e.st(), AppKind::Desktop, &e.owner, "report", "x.csv", "text/csv", b"x").unwrap_err();
    assert!(err.to_string().contains("plan.example.com"), "{err}");
    assert!(drive::backup_now(&e.svc, e.st(), AppKind::Desktop, &e.dir, true).is_err());
    assert!(e.files_named("x.csv").is_empty());
}

#[test]
fn no_token_reaches_the_log_the_exports_or_drive() {
    let e = env();
    e.connect(oauth::Purpose::Calendar);
    e.connect(oauth::Purpose::Drive);
    e.backups_on(14);
    e.backup_now(true);
    let ws = e.svc.store().read(export::workspace_json).unwrap().to_string();
    e.save("ws.json", "application/json", &ws);
    let tokens: Vec<String> = e.fake.lock().unwrap().tokens.keys().cloned().collect();
    assert!(!tokens.is_empty());
    let log: Vec<String> = e
        .svc
        .store()
        .read(|c| {
            let mut s = c.prepare("SELECT changes FROM activity_event")?;
            Ok(s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap();
    let log = log.join("\n");
    let drive_bytes: Vec<Vec<u8>> = e.fake.lock().unwrap().files.values().map(|f| f.data.clone()).collect();
    for t in &tokens {
        assert!(!log.contains(t.as_str()), "a token in the log");
        assert!(!ws.contains(t.as_str()), "a token in the export");
        assert!(drive_bytes.iter().all(|d| !contains(d, t.as_bytes())), "a token in Drive");
    }
    assert!(!log.contains(CLIENT_SECRET) && !ws.contains(CLIENT_SECRET));
    for t in ["drive_file", "google_drive", "google_link"] {
        assert!(!ws.contains(&format!("\"{t}\"")), "{t} is not exported");
    }
}

/// A self-hosted team server with no Google client of its own connects
/// through the Dhiva Labs relay: the relay signs a state that names the
/// server, forwards Google's reply only there, and does the exchange and
/// refreshes with the client secret; the server keeps the PKCE verifier and
/// its own single-use state, and the relay keeps nothing.
#[test]
fn a_team_server_connects_through_the_relay() {
    use crewline_core::features::calendar::google::relay;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let fake = start_fake(&rt);
    let fport = fake.lock().unwrap().port;
    // The relay.
    let rl = rt.block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0))).unwrap();
    let relay_url = format!("http://127.0.0.1:{}", rl.local_addr().unwrap().port());
    let cfg = relay::RelayConfig {
        public_url: relay_url.clone(),
        client_id: CLIENT_ID.into(),
        client_secret: CLIENT_SECRET.into(),
        key: vec![7u8; 32],
        google: Endpoints::at(&format!("http://127.0.0.1:{fport}")),
        allow_loopback: true,
    };
    rt.spawn(async move { axum::serve(rl, relay::router(cfg)).await.unwrap() });
    // The team server: no client of its own, its public address set.
    let common::Ws { dir: tmp, lock, svc, owner } = common::workspace();
    let me = owner.user_id.clone().unwrap();
    let svc = Arc::new(Service::new(svc.store_arc()));
    let storage = crewline_core::config::Storage::inspect(tmp.path());
    let app = Arc::new(
        App::new(Mode::Normal(svc.clone()), 1, "a".repeat(64), Arc::new(lock), storage).with_kind(AppKind::Server),
    );
    let st = &app.slices.calendar.google;
    *st.endpoints.write().unwrap() = Endpoints::at(&format!("http://127.0.0.1:{fport}"));
    *st.relay.write().unwrap() = Some(relay_url.clone());
    let al = rt.block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0))).unwrap();
    let server_url = format!("http://127.0.0.1:{}", al.local_addr().unwrap().port());
    let u = server_url.clone();
    svc.store().write(|tx| crewline_core::features::server::store::set_setting(tx, "public_url", &json!(u))).unwrap();
    let router = crewline_core::api::routes().with_state(app.clone());
    rt.spawn(async move { axum::serve(al, router).await.unwrap() });
    let dir = tmp.path().to_path_buf();
    let c = svc.store().read(|c| google::client_for(c, &dir, AppKind::Server, st)).unwrap().unwrap();
    assert!(c.bundled && c.relay.as_deref() == Some(relay_url.as_str()) && c.secret.is_none());

    let started = rt.block_on(oauth::start_for(&app, &me, None, "mine", vec![], oauth::Purpose::Drive)).unwrap();
    let url = &started.auth_url;
    assert!(url.contains(&format!("client_id={}", google::http::enc(CLIENT_ID))), "{url}");
    assert!(url.contains(&google::http::enc(&format!("{relay_url}/google/callback"))), "{url}");
    // Google -> the relay -> this server's callback.
    let (status, to_relay, _) = fetch(url);
    assert_eq!(status, 302);
    let to_relay = to_relay.unwrap();
    assert!(to_relay.starts_with(&format!("{relay_url}/google/callback?")), "{to_relay}");
    let (status, to_server, _) = fetch(&to_relay);
    assert_eq!(status, 303);
    let to_server = to_server.unwrap();
    assert!(to_server.starts_with(&format!("{server_url}/api/calendar/google/callback?")), "{to_server}");
    let (_, _, page) = fetch(&to_server);
    assert!(page.contains("Crewline is connected to"), "{page}");
    // The server's own state is single-use, through the relay too.
    let (_, _, page) = fetch(&to_server);
    assert!(page.contains("expired or was already used"), "{page}");
    let confirmed = oauth::take_confirmed(st, &started.flow_id, &me).unwrap();
    push::save_confirmed(&svc, st, AppKind::Server, &owner, &dir, &confirmed).unwrap();
    // A refresh goes through the relay too (it holds the secret).
    st.access.lock().unwrap().clear();
    let saved = drive::save(&svc, st, AppKind::Server, &owner, "report", "r.csv", "text/csv", b"a\n").unwrap();
    assert!(fake.lock().unwrap().files.contains_key(&saved.drive_file_id));
    // A state the relay did not sign, or one pointing elsewhere, goes nowhere.
    let q = to_relay.split_once('?').unwrap().1;
    let forged = q.replace("state=", "state=x");
    let (status, loc, _) = fetch(&format!("{relay_url}/google/callback?{forged}"));
    assert_eq!((status, loc), (400, None));
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let r = agent
        .post(&format!("{relay_url}/google/start"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send("server_url=https%3A%2F%2F10.0.0.5&state=abcdefghijklmnopqrstuvwxyz0123456789")
        .unwrap();
    assert_eq!(r.status().as_u16(), 400);
    // No token passed through the server's log.
    let log: Vec<String> = svc
        .store()
        .read(|c| {
            let mut s = c.prepare("SELECT changes FROM activity_event")?;
            Ok(s.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap();
    let tokens: Vec<String> = fake.lock().unwrap().tokens.keys().cloned().collect();
    assert!(tokens.iter().all(|t| !log.join("\n").contains(t.as_str())));
}

/// The wrong Google account at "Connect <address>?", for a person who has a
/// link: Cancel gives back that account's own new grant, and never the link's.
#[test]
fn cancelling_another_accounts_consent_revokes_only_its_grant() {
    let e = env();
    e.connect(oauth::Purpose::Calendar);
    e.fake.lock().unwrap().next_email = "bob@example.com".into();
    let (flow, page) = e.consent(oauth::Purpose::Drive);
    assert!(page.contains("Crewline is connected to"), "{page}");
    oauth::cancel(e.st(), &flow, &e.me);
    assert!(e.fake.lock().unwrap().grants["bob@example.com"].revoked);
    assert!(e.grant_live());
    // The same account's consent, cancelled: its grant is the link's, kept.
    e.fake.lock().unwrap().next_email = "asha@example.com".into();
    let (flow, _) = e.consent(oauth::Purpose::Drive);
    oauth::cancel(e.st(), &flow, &e.me);
    assert!(e.grant_live());
}
