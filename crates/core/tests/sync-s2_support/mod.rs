#![allow(dead_code)]
//! Helpers for S2's tests (docs/dev/SYNC.md, 13.1): an authority on a temp
//! data folder, and devices that reach it in process.
//!
//! S1's confirmed copy is not on this branch, so [`BackupPull`] stands in
//! for it: each pull copies the authority's file with SQLite's backup API
//! and shapes it as section 7.4 says a replica is (no append-only or
//! updated_at triggers, `activity_event.pending`, `replica_meta`,
//! `instance.mode = 'replica'`, no receipts, holds, clients, and no
//! client_op_id or origin_device_id on events, which the feed never sends).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use rusqlite::backup::{Backup, StepResult};
use serde_json::{Map, Value, json};
use teambrew_core::clock;
use teambrew_core::features::sync_s2::authority::Authority;
use teambrew_core::features::sync_s2::client::transport::InProcess;
use teambrew_core::features::sync_s2::client::{CallError, ConfirmedCopy, Paths, TeamCopy};
use teambrew_core::features::sync_s2::hooks::{DeviceIdentity, Hooks};
use teambrew_core::features::sync_s2::protocol::Command;
use teambrew_core::service::project::{self, NewProject};
use teambrew_core::service::task::{self, NewTask};
use teambrew_core::service::{Actor, Service, Via, fields};

use crate::common;

pub fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

/// The authority: a workspace with its owner, and S2's push side.
pub struct Auth {
    pub ws: common::Ws,
    pub svc: Arc<Service>,
    pub authority: Arc<Authority>,
    pub owner: String,
    /// client_op_ids whose commands fail with a temporary error
    /// (the `authority_busy` fault).
    pub busy: Arc<Mutex<HashSet<String>>>,
    /// The host sleeps: no device reaches it.
    pub asleep: Arc<AtomicBool>,
}

pub fn authority() -> Auth {
    authority_with(Hooks::default())
}

/// An authority whose commands run with these schedule and team hooks.
pub fn authority_with(hooks: Hooks) -> Auth {
    let ws = common::workspace();
    let svc = Arc::new(Service::new(ws.svc.store_arc()));
    let busy: Arc<Mutex<HashSet<String>>> = Arc::default();
    let b = busy.clone();
    let mut a = Authority::new(svc.clone(), hooks);
    a.busy = Some(Arc::new(move |op: &str| b.lock().unwrap().contains(op)));
    let owner = ws.owner.user_id.clone().unwrap();
    Auth { ws, svc, authority: Arc::new(a), owner, busy, asleep: Arc::default() }
}

impl Auth {
    pub fn actor(&self, user: &str) -> Actor {
        Actor { user_id: Some(user.to_string()), via: Via::Web, agent: None }
    }

    pub fn instance_id(&self) -> String {
        self.svc.store().read(|c| Ok(c.query_row("SELECT instance_id FROM instance", [], |r| r.get(0))?)).unwrap()
    }

    /// A member, written as the team slice would: a logged user row.
    pub fn add_person(&self, name: &str) -> String {
        let owner = self.ws.owner.clone();
        let name = name.to_string();
        self.svc
            .command(&owner, None, move |w| {
                let id = clock::new_id();
                let user = obj(json!({"name": name, "colour": "#3A63C9", "timezone": "UTC"}));
                let access = obj(json!({"role": "member", "can_sign_in": true, "disabled": false}));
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
            .unwrap()
    }

    pub fn project(&self, key: &str, auto_schedule: bool) -> String {
        let key = key.to_string();
        self.svc
            .command(&self.ws.owner, None, move |w| {
                let id = project::create(
                    w,
                    &NewProject { key: key.clone(), name: key, colour: None, description: None, status: None },
                )?;
                if auto_schedule {
                    project::update(w, &id, &obj(json!({"auto_schedule": true})))?;
                }
                Ok(id)
            })
            .unwrap()
    }

    pub fn task(&self, project_id: &str, title: &str, rest: Value) -> String {
        let (p, t) = (project_id.to_string(), title.to_string());
        self.svc
            .command(&self.ws.owner, None, move |w| task::create(w, &p, &NewTask { title: t, rest: obj(rest) }))
            .unwrap()
    }

    /// A teammate's live edit, as a Connected window makes it.
    pub fn edit(&self, user: &str, task_id: &str, patch: Value) {
        let id = task_id.to_string();
        self.svc.command(&self.actor(user), None, move |w| task::update(w, &id, &obj(patch))).unwrap();
    }

    pub fn row(&self, task_id: &str) -> Map<String, Value> {
        let id = task_id.to_string();
        self.svc.store().write(|tx| Ok(fields::read(tx, "task", fields::TASK, &id)?.unwrap())).unwrap()
    }

    pub fn count(&self, sql: &str) -> i64 {
        let sql = sql.to_string();
        self.svc.store().read(move |c| Ok(c.query_row(&sql, [], |r| r.get(0))?)).unwrap()
    }

    pub fn key(&self, task_id: &str) -> String {
        let id = task_id.to_string();
        self.svc.store().read(move |c| Ok(teambrew_core::service::query::task(c, &id)?.key)).unwrap()
    }
}

/// The stand-in for S1's confirmed copy and its pull.
pub struct BackupPull {
    pub from: PathBuf,
    pub paths: Paths,
    pub user_id: String,
    pub device_id: String,
    pub offline: AtomicBool,
    pub asleep: Arc<AtomicBool>,
}

fn head(c: &Connection) -> i64 {
    c.query_row("SELECT coalesce(max(seq), 0) FROM activity_event", [], |r| r.get(0)).unwrap_or(-1)
}

impl BackupPull {
    pub fn build(&self) -> rusqlite::Result<bool> {
        let target = self.paths.replica();
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        let building = PathBuf::from(format!("{}.building", target.display()));
        let _ = std::fs::remove_file(&building);
        let src = Connection::open(&self.from)?;
        src.busy_timeout(std::time::Duration::from_secs(15))?;
        let mut dst = Connection::open(&building)?;
        {
            let b = Backup::new(&src, &mut dst)?;
            while b.step(-1)? != StepResult::Done {}
        }
        let mut drops = String::new();
        let mut stmt = dst.prepare("SELECT name FROM sqlite_schema WHERE type = 'trigger'")?;
        let names: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        for n in names {
            if !n.starts_with("task_fts") {
                drops.push_str(&format!("DROP TRIGGER \"{n}\";"));
            }
        }
        dst.execute_batch(&drops)?;
        dst.execute_batch(&format!(
            "ALTER TABLE activity_event ADD COLUMN pending INTEGER NOT NULL DEFAULT 1;
             UPDATE activity_event SET pending = 0, client_op_id = NULL, origin_device_id = NULL;
             DELETE FROM op_receipt; DELETE FROM sync_client; DELETE FROM sync_hold;
             UPDATE instance SET mode = 'replica';
             CREATE TABLE replica_meta (
               id INTEGER PRIMARY KEY CHECK (id = 1), kind TEXT NOT NULL, instance_id TEXT NOT NULL,
               workspace_id TEXT NOT NULL, user_id TEXT NOT NULL, device_id TEXT NOT NULL,
               epoch_counter INTEGER NOT NULL, epoch_nonce TEXT NOT NULL, cursor_seq INTEGER NOT NULL,
               cursor_event_id TEXT, access_version INTEGER NOT NULL, level TEXT NOT NULL, protocol INTEGER NOT NULL,
               schema_tag TEXT NOT NULL, built_at TEXT NOT NULL, synced_at TEXT NOT NULL, applied_local_seq INTEGER);
             INSERT INTO replica_meta VALUES (1, 'confirmed', (SELECT instance_id FROM instance),
               (SELECT id FROM workspace), '{u}', '{d}', 1, 'n', (SELECT coalesce(max(seq), 0) FROM activity_event),
               NULL, 1, 'read_edit', 2, 'test', '{now}', '{now}', NULL);
             PRAGMA wal_checkpoint(TRUNCATE);",
            u = self.user_id,
            d = self.device_id,
            now = clock::now()
        ))?;
        let new_head = head(&dst);
        dst.pragma_update(None, "journal_mode", "DELETE")?;
        drop(dst);
        let old_head = Connection::open(&target).map(|c| head(&c)).unwrap_or(-1);
        for ext in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", target.display()));
        }
        std::fs::rename(&building, &target).unwrap();
        Ok(old_head != new_head)
    }
}

impl ConfirmedCopy for BackupPull {
    fn pull(&self) -> Result<bool, CallError> {
        if self.offline.load(Ordering::SeqCst) || self.asleep.load(Ordering::SeqCst) {
            return Err(CallError::Unreachable("connection refused".into()));
        }
        self.build().map_err(|e| CallError::Unreachable(e.to_string()))
    }
}

/// The InProcess transport, also stopped by the authority's sleep.
pub struct Link {
    pub inner: InProcess,
    pub asleep: Arc<AtomicBool>,
}

impl teambrew_core::features::sync_s2::client::transport::PushTransport for Link {
    fn push(
        &self,
        req: &teambrew_core::features::sync_s2::protocol::PushRequest,
    ) -> Result<teambrew_core::features::sync_s2::protocol::PushResponse, CallError> {
        if self.asleep.load(Ordering::SeqCst) {
            return Err(CallError::Unreachable("host asleep".into()));
        }
        self.inner.push(req)
    }
    fn preview(
        &self,
        req: &teambrew_core::features::sync_s2::protocol::PreviewRequest,
    ) -> Result<teambrew_core::features::sync_s2::protocol::Preview, CallError> {
        if self.asleep.load(Ordering::SeqCst) {
            return Err(CallError::Unreachable("host asleep".into()));
        }
        self.inner.preview(req)
    }
    fn holds(&self, open: bool) -> Result<Vec<teambrew_core::features::sync_s2::protocol::Hold>, CallError> {
        if self.asleep.load(Ordering::SeqCst) {
            return Err(CallError::Unreachable("host asleep".into()));
        }
        self.inner.holds(open)
    }
    fn resolve(
        &self,
        id: &str,
        req: &teambrew_core::features::sync_s2::protocol::ResolveRequest,
    ) -> Result<teambrew_core::features::sync_s2::protocol::ResolveResponse, CallError> {
        if self.asleep.load(Ordering::SeqCst) {
            return Err(CallError::Unreachable("host asleep".into()));
        }
        self.inner.resolve(id, req)
    }
}

/// One computer with a "Read and edit" copy of the team.
pub struct Dev {
    pub dir: tempfile::TempDir,
    pub identity: DeviceIdentity,
    pub link: Arc<Link>,
    pub pull: Arc<BackupPull>,
    pub copy: Arc<TeamCopy>,
}

pub fn device(auth: &Auth, user_id: &str, name: &str) -> Dev {
    let dir = tempfile::tempdir().unwrap();
    device_in(auth, user_id, name, dir, None)
}

/// A device in `dir`; `device_id` keeps an existing identity (a copied
/// app folder, or the same computer after a restart).
pub fn device_in(auth: &Auth, user_id: &str, name: &str, dir: tempfile::TempDir, device_id: Option<&str>) -> Dev {
    device_with(auth, user_id, name, dir, device_id, Hooks::default())
}

/// A device whose working copy runs commands with these hooks.
pub fn device_with(
    auth: &Auth,
    user_id: &str,
    name: &str,
    dir: tempfile::TempDir,
    device_id: Option<&str>,
    hooks: Hooks,
) -> Dev {
    let identity = DeviceIdentity {
        device_id: device_id.map(str::to_string).unwrap_or_else(clock::new_id),
        user_id: user_id.to_string(),
        name: name.to_string(),
        level: "read_edit".into(),
    };
    let paths = Paths::new(dir.path(), &auth.instance_id()).unwrap();
    let pull = Arc::new(BackupPull {
        from: auth.ws.path(),
        paths: paths.clone(),
        user_id: user_id.into(),
        device_id: identity.device_id.clone(),
        offline: AtomicBool::new(false),
        asleep: auth.asleep.clone(),
    });
    if !paths.replica().exists() {
        pull.build().unwrap();
    }
    let link =
        Arc::new(Link { inner: InProcess::new(auth.authority.clone(), identity.clone()), asleep: auth.asleep.clone() });
    let copy =
        Arc::new(TeamCopy::open(paths, "Northwind", identity.clone(), pull.clone(), link.clone(), hooks).unwrap());
    Dev { dir, identity, link, pull, copy }
}

impl Dev {
    /// This computer goes offline (or comes back).
    pub fn offline(&self, yes: bool) {
        self.link.inner.set_offline(yes);
        self.pull.offline.store(yes, Ordering::SeqCst);
        self.copy.set_reachable(!yes);
    }

    pub fn submit(&self, cmd: &str, args: Value) -> teambrew_core::features::sync_s2::client::Submitted {
        self.copy.submit(Command::new(cmd, args)).unwrap()
    }

    /// Reconnects and sends everything, clearing back-offs (tests never
    /// fake time).
    pub fn sync(&self) -> teambrew_core::features::sync_s2::client::engine::PushReport {
        self.copy.set_reachable(true);
        self.copy.outbox.clear_backoff().unwrap();
        self.copy.sync().unwrap()
    }

    pub fn working_path(&self) -> PathBuf {
        self.copy.paths.working()
    }

    /// A task as this copy shows it (pending included).
    pub fn task(&self, id: &str) -> Value {
        let id = id.to_string();
        self.copy.read(true, move |c| Ok(serde_json::to_value(teambrew_core::service::query::task(c, &id)?)?)).unwrap()
    }

    pub fn confirmed_task(&self, id: &str) -> Value {
        let id = id.to_string();
        self.copy.read(false, move |c| Ok(serde_json::to_value(teambrew_core::service::query::task(c, &id)?)?)).unwrap()
    }
}

pub fn exists(p: &Path) -> bool {
    p.exists()
}
