//! S2 "Done looks like" 8 and the crash-safety rows of docs/dev/SYNC.md,
//! 13.3. The child is this test binary run again with CREWLINE_SYNC_CHILD
//! set, as in tests/processes.rs; it stops at a kill point, and the parent
//! kills it with SIGKILL, then reopens the files.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::process::{Command as Proc, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewline_core::features::sync_s2::authority::Authority;
use crewline_core::features::sync_s2::client::outbox::Outbox;
use crewline_core::features::sync_s2::client::transport::InProcess;
use crewline_core::features::sync_s2::client::{CallError, ConfirmedCopy, Paths, TeamCopy};
use crewline_core::features::sync_s2::hooks::{DeviceIdentity, Hooks};
use crewline_core::features::sync_s2::protocol::Command;
use crewline_core::service::Service;
use serde_json::json;

struct Offline;
impl ConfirmedCopy for Offline {
    fn pull(&self) -> Result<bool, CallError> {
        Err(CallError::Unreachable("offline".into()))
    }
}

fn env(k: &str) -> String {
    std::env::var(k).unwrap()
}

/// The child's body. A no-op when run as an ordinary test.
#[test]
fn child_crash() {
    let Ok(mode) = std::env::var("CREWLINE_SYNC_CHILD") else { return };
    let paths = Paths::new(Path::new(&env("CREWLINE_SYNC_DIR")), &env("CREWLINE_SYNC_INSTANCE")).unwrap();
    if mode == "renumber" {
        let outbox = Outbox::open(&paths.outbox(), &paths.instance_id, &env("CREWLINE_SYNC_USER"), "d").unwrap();
        outbox.renumber("new-client").unwrap();
        return;
    }
    let store = common::open_store(Path::new(&env("CREWLINE_SYNC_AUTH_DB")));
    let authority = Arc::new(Authority::new(Arc::new(Service::new(Arc::new(store))), Hooks::default()));
    let identity = DeviceIdentity {
        device_id: env("CREWLINE_SYNC_DEVICE"),
        user_id: env("CREWLINE_SYNC_USER"),
        name: "Child".into(),
        level: "read_edit".into(),
    };
    let link = Arc::new(InProcess::new(authority, identity.clone()));
    link.set_offline(true);
    let copy = TeamCopy::open(paths, "Northwind", identity, Arc::new(Offline), link, Hooks::default()).unwrap();
    copy.set_reachable(false);
    copy.submit(Command::new(
        "update_task",
        json!({"id": env("CREWLINE_SYNC_TASK"), "patch": {"title": "Killed mid-write"}}),
    ))
    .unwrap();
}

struct Setup {
    auth: support::Auth,
    dir: tempfile::TempDir,
    device_id: String,
    user: String,
    task: String,
}

fn setup() -> Setup {
    let auth = support::authority();
    let user = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let task = auth.task(&web, "Before the crash", json!({}));
    let dev = support::device(&auth, &user, "Ravi's ThinkPad");
    let support::Dev { dir, identity, .. } = dev;
    Setup { auth, dir, device_id: identity.device_id, user, task }
}

fn run_child(s: &Setup, mode: &str, fault: &str) {
    let marker: PathBuf = s.dir.path().join(format!("{fault}.hit"));
    let mut child = Proc::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_crash", "--nocapture", "--test-threads=1"])
        .env("CREWLINE_SYNC_CHILD", mode)
        .env("CREWLINE_SYNC_DIR", s.dir.path())
        .env("CREWLINE_SYNC_INSTANCE", s.auth.instance_id())
        .env("CREWLINE_SYNC_AUTH_DB", s.auth.ws.path())
        .env("CREWLINE_SYNC_USER", &s.user)
        .env("CREWLINE_SYNC_DEVICE", &s.device_id)
        .env("CREWLINE_SYNC_TASK", &s.task)
        .env("CREWLINE_SYNC_FAULT", fault)
        .env("CREWLINE_SYNC_FAULT_MARKER", &marker)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !marker.exists() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("the child ended before {fault}: {status}");
        }
        assert!(start.elapsed() < Duration::from_secs(60), "the child never reached {fault}");
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().unwrap(); // SIGKILL, at the kill point
    child.wait().unwrap();
}

fn reopen(s: Setup) -> (support::Auth, support::Dev, String) {
    let dev = support::device_in(&s.auth, &s.user, "Ravi's ThinkPad", s.dir, Some(&s.device_id));
    (s.auth, dev, s.task)
}

fn inode(p: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).unwrap().ino()
}

#[test]
fn kill_between_outbox_and_working_copy_loses_nothing() {
    if std::env::var_os("CREWLINE_SYNC_CHILD").is_some() {
        return;
    }
    let s = setup();
    run_child(&s, "submit", "after_outbox_commit");
    // The command is in the outbox; the working copy never got it.
    let paths = Paths::new(s.dir.path(), &s.auth.instance_id()).unwrap();
    {
        let c = rusqlite::Connection::open(paths.working()).unwrap();
        let applied: i64 = c.query_row("SELECT applied_local_seq FROM replica_meta", [], |r| r.get(0)).unwrap();
        assert_eq!(applied, 0);
        let o = Outbox::open(&paths.outbox(), &paths.instance_id, &s.user, &s.device_id).unwrap();
        assert_eq!(o.rows().unwrap().len(), 1);
    }
    // Start rebuilds the working copy with it.
    let before = inode(&paths.working());
    let (auth, dev, task) = reopen(s);
    assert_ne!(inode(&dev.working_path()), before, "the working copy was rebuilt");
    dev.offline(true);
    assert_eq!(dev.task(&task)["title"], "Killed mid-write");
    // The push applies it once.
    dev.offline(false);
    assert_eq!(dev.sync().applied, 1);
    assert_eq!(auth.row(&task)["title"], "Killed mid-write");
    assert_eq!(auth.count("SELECT count(*) FROM activity_event WHERE action = 'updated' AND entity_type = 'task'"), 1);
    assert!(!dev.working_path().exists());
}

#[test]
fn kill_after_working_copy_commit_runs_once() {
    if std::env::var_os("CREWLINE_SYNC_CHILD").is_some() {
        return;
    }
    let s = setup();
    run_child(&s, "submit", "after_working_commit");
    let paths = Paths::new(s.dir.path(), &s.auth.instance_id()).unwrap();
    let before = inode(&paths.working());
    let (auth, dev, task) = reopen(s);
    // No rebuild was needed, and the command shows once.
    assert_eq!(inode(&dev.working_path()), before);
    dev.offline(true);
    assert_eq!(dev.task(&task)["title"], "Killed mid-write");
    let pending: i64 = dev
        .copy
        .read(true, |c| Ok(c.query_row("SELECT count(*) FROM activity_event WHERE pending = 1", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(pending, 1);
    dev.offline(false);
    assert_eq!(dev.sync().applied, 1);
    assert_eq!(auth.count("SELECT count(*) FROM activity_event WHERE action = 'updated' AND entity_type = 'task'"), 1);
}

#[test]
fn kill_during_renumber_keeps_one_numbering() {
    if std::env::var_os("CREWLINE_SYNC_CHILD").is_some() {
        return;
    }
    let s = setup();
    let (paths, user) = (Paths::new(s.dir.path(), &s.auth.instance_id()).unwrap(), s.user.clone());
    {
        let o = Outbox::open(&paths.outbox(), &paths.instance_id, &user, "d").unwrap();
        for i in 0..3 {
            let cmd = Command::new("update_task", json!({"id": s.task, "patch": {"progress": i}}));
            let op = crewline_core::clock::new_id();
            o.enqueue(&crewline_core::features::sync_s2::client::outbox::NewRow {
                client_op_id: &op,
                command: &cmd,
                batch_ref: &op,
                summary: "x",
                state: "queued",
            })
            .unwrap();
        }
    }
    let before: Vec<(String, i64)> = {
        let o = Outbox::open(&paths.outbox(), &paths.instance_id, &user, "d").unwrap();
        o.rows().unwrap().into_iter().map(|r| (r.client_id, r.device_seq)).collect()
    };
    run_child(&s, "renumber", "renumber_mid");
    let o = Outbox::open(&paths.outbox(), &paths.instance_id, &user, "d").unwrap();
    let after: Vec<(String, i64)> = o.rows().unwrap().into_iter().map(|r| (r.client_id, r.device_seq)).collect();
    assert_eq!(after, before, "all old or all new");
    assert_eq!(o.synchronous().unwrap(), 2);
}

#[test]
fn outbox_runs_with_full_sync() {
    if std::env::var_os("CREWLINE_SYNC_CHILD").is_some() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let o = Outbox::open(&dir.path().join("outbox/x.db"), "x", "u", "d").unwrap();
    assert_eq!(o.synchronous().unwrap(), 2);
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(o.path()).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}
