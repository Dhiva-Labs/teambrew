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
    if mode == "push" {
        // Online: send the outbox; the kill comes inside the push.
        let copy = TeamCopy::open(paths, "Northwind", identity, Arc::new(Offline), link, Hooks::default()).unwrap();
        copy.push_outbox().unwrap();
        return;
    }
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

/// Queues title edits offline in this process, then closes the copy.
fn queue_offline(s: &mut Setup, titles: &[&str]) {
    let dir = std::mem::replace(&mut s.dir, tempfile::tempdir().unwrap());
    let dev = support::device_in(&s.auth, &s.user, "Ravi's ThinkPad", dir, Some(&s.device_id));
    dev.offline(true);
    for t in titles {
        dev.submit("update_task", json!({"id": s.task, "patch": {"title": t}}));
    }
    s.dir = dev.dir;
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
fn rebuild_after_crash_replays_in_order() {
    if std::env::var_os("CREWLINE_SYNC_CHILD").is_some() {
        return;
    }
    let mut s = setup();
    queue_offline(&mut s, &["v1", "v2", "v3", "v4"]);
    run_child(&s, "submit", "after_outbox_commit");
    let paths = Paths::new(s.dir.path(), &s.auth.instance_id()).unwrap();
    {
        let c = rusqlite::Connection::open(paths.working()).unwrap();
        let applied: i64 = c.query_row("SELECT applied_local_seq FROM replica_meta", [], |r| r.get(0)).unwrap();
        let o = Outbox::open(&paths.outbox(), &paths.instance_id, &s.user, &s.device_id).unwrap();
        let rows = o.rows().unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(applied, rows[3].local_seq, "the fifth never reached the working copy");
    }
    let (auth, dev, task) = reopen(s);
    dev.offline(true);
    // The working copy is the confirmed copy plus the five, in order.
    let titles: Vec<String> = dev
        .copy
        .read(true, |c| {
            let mut stmt = c.prepare("SELECT changes FROM activity_event WHERE pending = 1 ORDER BY seq")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for ch in rows {
                let v: serde_json::Value = serde_json::from_str(&ch?)?;
                out.push(v[0]["new"].as_str().unwrap_or_default().to_string());
            }
            Ok(out)
        })
        .unwrap();
    assert_eq!(titles, ["v1", "v2", "v3", "v4", "Killed mid-write"]);
    assert_eq!(dev.task(&task)["title"], "Killed mid-write");
    assert_eq!(dev.confirmed_task(&task)["title"], "Before the crash");
    dev.offline(false);
    assert_eq!(dev.sync().applied, 5);
    assert_eq!(auth.row(&task)["title"], "Killed mid-write");
    let seen: Vec<String> = auth
        .svc
        .store()
        .read(|c| {
            let mut stmt = c.prepare(
                "SELECT json_extract(changes, '$[0].new') FROM activity_event
                 WHERE entity_type = 'task' AND action = 'updated' ORDER BY seq",
            )?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap();
    assert_eq!(seen, ["v1", "v2", "v3", "v4", "Killed mid-write"]);
}

#[test]
fn kill_before_push_result_is_recorded_replays() {
    if std::env::var_os("CREWLINE_SYNC_CHILD").is_some() {
        return;
    }
    let mut s = setup();
    queue_offline(&mut s, &["Sent before the crash"]);
    run_child(&s, "push", "after_push_response");
    // The authority applied it; the device never recorded the answer.
    assert_eq!(s.auth.row(&s.task)["title"], "Sent before the crash");
    assert_eq!(s.auth.count("SELECT count(*) FROM op_receipt"), 1);
    let paths = Paths::new(s.dir.path(), &s.auth.instance_id()).unwrap();
    {
        let o = Outbox::open(&paths.outbox(), &paths.instance_id, &s.user, &s.device_id).unwrap();
        assert_eq!(o.rows().unwrap().len(), 1);
    }
    let (auth, dev, _task) = reopen(s);
    // The resend is replayed from its receipt: nothing runs twice.
    let r = dev.sync();
    assert_eq!((r.applied, r.held, r.rejected), (1, 0, 0));
    assert!(dev.copy.outbox.rows().unwrap().is_empty());
    assert_eq!(auth.count("SELECT count(*) FROM activity_event WHERE action = 'updated' AND entity_type = 'task'"), 1);
    assert_eq!(auth.count("SELECT count(*) FROM op_receipt"), 1);
    assert_eq!(auth.count("SELECT last_device_seq FROM sync_client"), 1);
    assert!(!dev.working_path().exists());
}

#[test]
fn authority_killed_inside_command_commits_nothing() {
    if std::env::var_os("CREWLINE_SYNC_CHILD").is_some() {
        return;
    }
    let mut s = setup();
    queue_offline(&mut s, &["Sent into a crash"]);
    run_child(&s, "push", "authority_after_effect");
    // No effect, no receipt, and the lineage did not move.
    assert_eq!(s.auth.row(&s.task)["title"], "Before the crash");
    assert_eq!(s.auth.count("SELECT count(*) FROM op_receipt"), 0);
    assert_eq!(s.auth.count("SELECT coalesce(max(last_device_seq), 0) FROM sync_client"), 0);
    let (auth, dev, task) = reopen(s);
    // The resend applies once.
    assert_eq!(dev.sync().applied, 1);
    assert_eq!(auth.row(&task)["title"], "Sent into a crash");
    assert_eq!(auth.count("SELECT count(*) FROM activity_event WHERE action = 'updated' AND entity_type = 'task'"), 1);
    assert_eq!(auth.count("SELECT count(*) FROM op_receipt"), 1);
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

#[test]
fn a_working_copy_write_that_fails_after_the_outbox_queues_nothing() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    let first = crewline_core::clock::new_id();
    dev.submit("create_task", json!({"id": first, "project_id": web, "title": "First"}));
    // The working copy's own write fails after the outbox row committed, as
    // a full disk would make it.
    let c = rusqlite::Connection::open(dev.working_path()).unwrap();
    c.execute_batch("CREATE TRIGGER full BEFORE UPDATE ON replica_meta BEGIN SELECT RAISE(FAIL, 'disk is full'); END;")
        .unwrap();
    let id = crewline_core::clock::new_id();
    let e = dev
        .copy
        .submit(Command::new("create_task", json!({"id": id, "project_id": web, "title": "Again"})))
        .unwrap_err();
    assert!(e.to_string().contains("disk is full"), "{e}");
    // The form shows the error, and nothing of it is queued or shown.
    assert_eq!(dev.copy.outbox.rows().unwrap().len(), 1);
    c.execute_batch("DROP TRIGGER full").unwrap();
    let shown = dev.copy.read(true, move |c| Ok(crewline_core::service::query::task(c, &id).is_ok())).unwrap();
    assert!(!shown);
    assert_eq!(dev.task(&first)["title"], "First");
    // The person enters it again, and it is made once.
    dev.submit("create_task", json!({"id": crewline_core::clock::new_id(), "project_id": web, "title": "Again"}));
    dev.offline(false);
    assert_eq!(dev.sync().applied, 2);
    assert_eq!(auth.count("SELECT count(*) FROM task WHERE title = 'Again'"), 1);
    assert_eq!(auth.count("SELECT last_device_seq FROM sync_client"), 2);
}
