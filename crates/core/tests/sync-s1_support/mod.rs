#![allow(dead_code)]
//! Helpers for the offline-copy tests (SYNC.md, 13.1): an authority on a
//! temp data folder, reached through the in-process transport, and devices
//! with their own temp data folders whose worker runs one turn per `step()`,
//! with no timers. Time is never faked: tests age rows and files by
//! rewriting their timestamps.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::http::HeaderMap;
use crewline_core::api::{App, AppKind, Mode};
use crewline_core::clock;
use crewline_core::config::Storage;
use crewline_core::db::{self, Store};
use crewline_core::features::sync_s1::authority::{self, Credentials, device, epoch};
use crewline_core::features::sync_s1::client::engine::{SignInError, SignInForm, TeamStatus, TeamWorker};
use crewline_core::features::sync_s1::client::keyring::{SecretStore, SessionStore, TokenStorage};
use crewline_core::features::sync_s1::client::settings::{Choice, CopySettings};
use crewline_core::features::sync_s1::client::transport::InProcess;
use crewline_core::features::sync_s1::client::{Paths, replica};
use crewline_core::features::sync_s1::error::{SyncError, SyncResult};
use crewline_core::features::sync_s1::protocol::{Epoch, SignInRequest};
use crewline_core::ops::{DataLock, upgrade};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::setup::{SetupInput, setup};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Service, Via, W, fields};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};

pub const PASSWORD: &str = "correct horse battery staple";

/// The test's sign-in check: every person's password is [`PASSWORD`]. The
/// server slice's real check (password hash, two-factor, limiter) replaces
/// it at integration.
pub struct TestCredentials;

impl Credentials for TestCredentials {
    fn check(&self, c: &Connection, form: &SignInRequest, _: &HeaderMap, _: Option<IpAddr>) -> SyncResult<String> {
        let id: Option<String> = c
            .query_row("SELECT id FROM user WHERE email = ?1 AND deleted_at IS NULL", [&form.email], |r| r.get(0))
            .optional()
            .map_err(SyncError::from)?;
        match id {
            Some(id) if form.password == PASSWORD => Ok(id),
            _ => Err(SyncError::bad_credentials()),
        }
    }
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().expect("an object")
}

pub struct Authority {
    pub dir: tempfile::TempDir,
    pub app: Arc<App>,
    pub owner_id: String,
    pub owner_email: String,
}

impl Authority {
    /// A server-kind authority with its owner able to sign in.
    pub fn start() -> Authority {
        let dir = tempfile::tempdir().unwrap();
        crewline_core::config::prepare_data_dir(dir.path()).unwrap();
        let lock = Arc::new(DataLock::try_acquire(dir.path()).unwrap());
        let store = match upgrade::open_desktop(&lock).unwrap() {
            upgrade::Opened::Ready { store, .. } => store,
            _ => panic!("a new file opens"),
        };
        let svc = Arc::new(Service::new(Arc::new(store)));
        let system = Actor { user_id: None, via: Via::App, agent: None };
        let res = svc
            .command(&system, None, |w| {
                setup(
                    w,
                    &SetupInput {
                        your_name: "Asha Rao".into(),
                        workspace_name: "Northwind".into(),
                        timezone: Some("UTC".into()),
                    },
                )
            })
            .unwrap();
        let storage = Storage::inspect(dir.path());
        let app = Arc::new(
            App::new(Mode::Normal(svc), 0, "not-used".into(), lock, storage).with_kind(AppKind::Server),
        );
        authority::settings(&app).set_credentials(Arc::new(TestCredentials));
        let a = Authority { dir, app, owner_id: res.owner_id.clone(), owner_email: "asha@example.test".into() };
        let owner = res.owner_id;
        a.run(|w| {
            set_access(w, &owner, "can_sign_in", json!(true))?;
            set_user_field(w, &owner, "email", json!("asha@example.test"))
        });
        a
    }

    pub fn svc(&self) -> Arc<Service> {
        self.app.service().expect("the authority serves")
    }

    pub fn owner(&self) -> Actor {
        Actor { user_id: Some(self.owner_id.clone()), via: Via::Web, agent: None }
    }

    /// Runs one command as the owner.
    pub fn run<T: serde::Serialize + serde::de::DeserializeOwned>(
        &self,
        f: impl FnOnce(&mut W<'_>) -> crewline_core::Result<T>,
    ) -> T {
        self.svc().command(&self.owner(), None, f).unwrap()
    }

    pub fn read<T>(&self, f: impl FnOnce(&Connection) -> crewline_core::Result<T>) -> T {
        self.svc().store().read(f).unwrap()
    }

    pub fn instance_id(&self) -> String {
        self.read(|c| epoch::instance_id(c))
    }

    pub fn transport(&self, name: &str) -> Arc<InProcess> {
        Arc::new(InProcess::new(self.app.clone(), name))
    }

    /// A person who may sign in: role owner, admin, member or guest.
    pub fn add_person(&self, name: &str, email: &str, role: &str) -> String {
        let (name, email, role) = (name.to_string(), email.to_string(), role.to_string());
        self.run(move |w| {
            let id = clock::new_id();
            let user = obj(json!({ "name": name, "colour": "#CFE0D8", "timezone": "UTC", "email": email }));
            let access = obj(json!({ "role": role, "can_sign_in": true, "disabled": false }));
            let mut row = user.clone();
            row.extend(access.clone());
            fields::insert(
                w.tx,
                "user",
                &fields::logged_columns("user"),
                &row,
                &[
                    ("id", id.clone().into()),
                    ("workspace_id", w.workspace_id.clone().into()),
                    ("created_at", w.at.clone().into()),
                    ("updated_at", w.at.clone().into()),
                ],
            )?;
            w.event("user", &id, None, "created", &fields::created(fields::USER, &user))?;
            w.event("user_access", &id, None, "updated", &fields::created(fields::USER_ACCESS, &access))?;
            Ok(id)
        })
    }

    pub fn set_role(&self, user_id: &str, role: &str) {
        let (id, role) = (user_id.to_string(), role.to_string());
        self.run(move |w| set_access(w, &id, "role", json!(role)));
    }

    pub fn set_disabled(&self, user_id: &str, disabled: bool) {
        let id = user_id.to_string();
        self.run(move |w| set_access(w, &id, "disabled", json!(disabled)));
    }

    pub fn rename_person(&self, user_id: &str, name: &str) {
        let (id, name) = (user_id.to_string(), name.to_string());
        self.run(move |w| set_user_field(w, &id, "name", json!(name)));
    }

    pub fn set_policy(&self, patch: Value) {
        let patch = obj(patch);
        self.run(move |w| crewline_core::features::sync_s1::service::set_policy(w, &patch));
    }

    pub fn add_project(&self, key: &str, name: &str) -> String {
        let input = NewProject { key: key.into(), name: name.into(), colour: None, description: None, status: None };
        self.run(move |w| project::create(w, &input))
    }

    pub fn add_task(&self, project_id: &str, title: &str) -> String {
        let (pid, input) = (project_id.to_string(), NewTask { title: title.into(), rest: Map::new() });
        self.run(move |w| task::create(w, &pid, &input))
    }

    pub fn add_task_with(&self, project_id: &str, title: &str, rest: Value) -> String {
        let (pid, input) = (project_id.to_string(), NewTask { title: title.into(), rest: obj(rest) });
        self.run(move |w| task::create(w, &pid, &input))
    }

    pub fn update_task(&self, id: &str, patch: Value) {
        let (id, patch) = (id.to_string(), obj(patch));
        self.run(move |w| task::update(w, &id, &patch));
    }

    /// Adds a person to a project (a membership row), which raises their
    /// access_version.
    pub fn add_member(&self, project_id: &str, user_id: &str, role: &str) -> String {
        let (pid, uid, role) = (project_id.to_string(), user_id.to_string(), role.to_string());
        self.run(move |w| {
            let id = clock::new_id();
            let row = obj(json!({ "project_id": pid, "user_id": uid, "role": role }));
            fields::insert(
                w.tx,
                "membership",
                fields::MEMBERSHIP,
                &row,
                &[
                    ("id", id.clone().into()),
                    ("workspace_id", w.workspace_id.clone().into()),
                    ("created_at", w.at.clone().into()),
                    ("updated_at", w.at.clone().into()),
                ],
            )?;
            w.event("membership", &id, Some(&pid), "created", &fields::created(fields::MEMBERSHIP, &row))?;
            Ok(id)
        })
    }

    /// Revokes a device as an admin would.
    pub fn revoke_device(&self, device_id: &str) {
        let id = device_id.to_string();
        self.run(move |w| device::revoke(w, &id, None, "revoked"));
    }

    /// A consistent copy of the authority's file (a backup).
    pub fn backup(&self, name: &str) -> PathBuf {
        let dest = self.dir.path().join(name);
        let src = self.svc().store().path().to_path_buf();
        let c = db::connect(&src).unwrap();
        crewline_core::ops::vacuum_into(&c, &dest).unwrap();
        dest
    }

    /// Serves `file` from now on, as a restore does, at `epoch` (None keeps
    /// the epoch: a power cut that rolled the file back). The epoch columns
    /// are the server slice's (step 4); the test adds them to the file.
    pub fn restore(&self, file: &Path, epoch: Option<Epoch>) {
        if let Some(e) = epoch {
            set_epoch_on(file, &e);
        }
        let store = Store::open(file).unwrap();
        *self.app.mode.write().unwrap() = Mode::Normal(Arc::new(Service::new(Arc::new(store))));
    }

    /// Sets the epoch of the file served now.
    pub fn set_epoch(&self, e: &Epoch) {
        let path = self.svc().store().path().to_path_buf();
        set_epoch_on(&path, e);
    }

    pub fn device_row(&self, device_id: &str) -> Map<String, Value> {
        let id = device_id.to_string();
        self.read(move |c| {
            let mut stmt = c.prepare("SELECT * FROM device WHERE id = ?1")?;
            let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
            Ok(stmt.query_row([&id], |r| {
                let mut m = Map::new();
                for (i, n) in names.iter().enumerate() {
                    m.insert(n.clone(), crewline_core::features::sync_s1::authority::feed::sql_value(r.get_ref(i)?));
                }
                Ok(m)
            })?)
        })
    }

    /// Rewrites a raw SQL statement on the authority's file (ageing rows).
    pub fn raw(&self, sql: &str, params: &[&dyn rusqlite::ToSql]) {
        let c = db::connect(self.svc().store().path()).unwrap();
        c.execute(sql, params).unwrap();
    }
}

fn set_epoch_on(file: &Path, e: &Epoch) {
    let c = db::connect(file).unwrap();
    if !epoch::has_column(&c, "instance", "epoch_counter").unwrap() {
        c.execute_batch(
            "ALTER TABLE instance ADD COLUMN epoch_counter INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE instance ADD COLUMN epoch_nonce TEXT NOT NULL DEFAULT '';",
        )
        .unwrap();
    }
    c.execute("UPDATE instance SET epoch_counter = ?1, epoch_nonce = ?2", rusqlite::params![e.counter, e.nonce])
        .unwrap();
}

/// Changes one access field (role, can_sign_in, disabled) through a
/// `user_access` event, as the server slice does.
pub fn set_access(w: &mut W<'_>, id: &str, field: &str, value: Value) -> crewline_core::Result<()> {
    let old = fields::read(w.tx, "user", fields::USER_ACCESS, id)?.unwrap();
    let mut new = old.clone();
    new.insert(field.to_string(), value);
    let changes = fields::diff(fields::USER_ACCESS, &old, &new);
    fields::apply(w.tx, "user", fields::USER_ACCESS, id, &changes, &w.at)?;
    w.event("user_access", id, None, "updated", &changes)?;
    Ok(())
}

pub fn set_user_field(w: &mut W<'_>, id: &str, field: &str, value: Value) -> crewline_core::Result<()> {
    let old = fields::read(w.tx, "user", fields::USER, id)?.unwrap();
    let mut new = old.clone();
    new.insert(field.to_string(), value);
    let changes = fields::diff(fields::USER, &old, &new);
    fields::apply(w.tx, "user", fields::USER, id, &changes, &w.at)?;
    w.event("user", id, None, "updated", &changes)?;
    Ok(())
}

/// A desktop data folder keeping a copy of one team.
pub struct Device {
    pub dir: tempfile::TempDir,
    pub lock: Arc<DataLock>,
    pub transport: Arc<InProcess>,
    pub secrets: Arc<dyn SecretStore>,
    pub worker: TeamWorker,
}

impl Device {
    pub fn new(a: &Authority, name: &str) -> Device {
        Device::with_secrets(a, name, Arc::new(SessionStore::default()))
    }

    pub fn with_secrets(a: &Authority, name: &str, secrets: Arc<dyn SecretStore>) -> Device {
        let dir = tempfile::tempdir().unwrap();
        crewline_core::config::prepare_data_dir(dir.path()).unwrap();
        let lock = Arc::new(DataLock::try_acquire(dir.path()).unwrap());
        let transport = a.transport(&format!("{name}.example.test"));
        let worker = TeamWorker::open(dir.path(), &a.instance_id(), transport.clone(), secrets.clone()).unwrap();
        Device { dir, lock, transport, secrets, worker }
    }

    pub fn sign_in(&mut self, email: &str, choice: Choice) -> Result<TeamStatus, SignInError> {
        self.worker.sign_in(&SignInForm {
            email: email.into(),
            password: PASSWORD.into(),
            code: None,
            device_name: "Test laptop".into(),
            choice,
            token_storage: TokenStorage::Session,
        })
    }

    pub fn step(&mut self) -> TeamStatus {
        self.worker.step()
    }

    pub fn offline(&self, off: bool) {
        self.transport.set_offline(off);
    }

    pub fn paths(&self) -> Paths {
        self.worker.paths.clone()
    }

    pub fn has_copy(&self) -> bool {
        self.paths().replica().exists()
    }

    pub fn token(&self) -> Option<String> {
        self.secrets.get(&self.worker.settings.instance_id).unwrap()
    }

    pub fn settings_on_disk(&self) -> CopySettings {
        CopySettings::load(&self.paths()).unwrap().unwrap()
    }

    /// Opens the confirmed copy read-only.
    pub fn copy(&self) -> (Connection, replica::ReplicaMeta) {
        match replica::open_read(&self.paths().replica()) {
            Ok(x) => x,
            Err(e) => panic!("the copy opens: {e:?}"),
        }
    }

    pub fn copy_count(&self, sql: &str) -> i64 {
        self.copy().0.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    pub fn archives(&self) -> Vec<PathBuf> {
        let Ok(rd) = std::fs::read_dir(self.paths().archive_dir()) else { return Vec::new() };
        rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "db")).collect()
    }

    pub fn device_id(&self) -> String {
        self.worker.settings.device_id.clone().expect("signed in")
    }
}

/// A copy view, called in this process (tower's oneshot), with the right
/// Host and launch secret unless a test sends others.
pub struct View {
    pub app: Arc<App>,
    router: axum::Router,
    rt: tokio::runtime::Runtime,
    pub port: u16,
    pub secret: String,
}

pub struct Answer {
    pub status: u16,
    pub json: Value,
    pub headers: axum::http::HeaderMap,
}

impl View {
    pub fn open(dev: &mut Device) -> View {
        use crewline_core::features::sync_s1::client::view;
        let port = 47221;
        let secret = "view-secret-for-tests".to_string();
        let app = view::view_app(dev.lock.clone(), &dev.worker.settings.instance_id, port, secret.clone()).unwrap();
        dev.worker.set_view(app.clone());
        let router = view::router(app.clone());
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        View { app, router, rt, port, secret }
    }

    pub fn request(&self, method: &str, path: &str, headers: &[(&str, String)], body: Option<Value>) -> Answer {
        use tower::ServiceExt;
        let mut b = axum::http::Request::builder().method(method).uri(path);
        for (k, v) in headers {
            b = b.header(*k, v);
        }
        let body = match body {
            Some(v) => {
                b = b.header("content-type", "application/json");
                axum::body::Body::from(v.to_string())
            }
            None => axum::body::Body::empty(),
        };
        let req = b.body(body).unwrap();
        let router = self.router.clone();
        self.rt.block_on(async move {
            let res = router.oneshot(req).await.unwrap();
            let status = res.status().as_u16();
            let headers = res.headers().clone();
            let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
            let json = serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into()));
            Answer { status, json, headers }
        })
    }

    fn good_headers(&self, write: bool) -> Vec<(&'static str, String)> {
        let mut h = vec![("host", format!("127.0.0.1:{}", self.port)), ("x-crewline-launch", self.secret.clone())];
        if write {
            h.push(("origin", format!("http://127.0.0.1:{}", self.port)));
        }
        h
    }

    pub fn get(&self, path: &str) -> Answer {
        self.request("GET", path, &self.good_headers(false), None)
    }

    pub fn send(&self, method: &str, path: &str, body: Value) -> Answer {
        self.request(method, path, &self.good_headers(true), Some(body))
    }
}
