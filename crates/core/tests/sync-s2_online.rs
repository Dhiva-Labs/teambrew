//! S2 "Done looks like" 9 (docs/dev/SYNC.md, 12.5 and 13.2): online edits
//! on a desktop set to "Read and edit" never create a working copy.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use serde_json::json;
use teambrew_core::clock;
use teambrew_core::features::sync_s2::client::transport::InProcess;
use teambrew_core::features::sync_s2::client::{CallError, ConfirmedCopy, Paths, Submitted, TeamCopy};
use teambrew_core::features::sync_s2::hooks::{DeviceIdentity, Hooks};
use teambrew_core::features::sync_s2::protocol::Command;

#[test]
fn online_edits_never_make_a_working_copy() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", true);
    let t1 = auth.task(&web, "Plan", json!({"planned_start": "2027-04-05", "planned_end": "2027-04-06"}));
    let t2 = auth.task(&web, "Do", json!({"planned_start": "2027-04-07", "planned_end": "2027-04-08"}));
    let dev = support::device(&auth, &ravi, "Ravi's ThinkPad");
    let working = dev.working_path();
    let mut n = 0;
    let mut check = |s: Submitted| {
        n += 1;
        assert!(matches!(s, Submitted::Applied { .. }), "edit {n}: {s:?}");
        assert!(!working.exists(), "edit {n} made a working copy");
        assert!(dev.copy.outbox.is_empty().unwrap());
    };
    let link = clock::new_id();
    check(dev.submit("add_dependency", json!({"id": link, "predecessor_id": t1, "successor_id": t2, "lag_days": 0})));
    for i in 0..10 {
        check(dev.submit("update_task", json!({"id": t1, "patch": {"title": format!("Plan {i}")}})));
        check(
            dev.submit("set_status", json!({"id": t2, "status": if i % 2 == 0 { "in_progress" } else { "planned" }})),
        );
        check(dev.submit("move_task", json!({"id": t1, "planned_start": format!("2027-04-{:02}", 5 + i), "planned_end": format!("2027-04-{:02}", 6 + i)})));
        let id = clock::new_id();
        check(dev.submit("create_task", json!({"id": id, "project_id": web, "title": format!("New {i}")})));
        // Bulk commands ask the authority's preview first.
        if i % 2 == 0 {
            check(dev.submit("move_tasks", json!({"ids": [id], "days": 1})));
        } else {
            check(dev.submit("shift_project", json!({"project_id": web, "days": 1, "from": "2027-05-01"})));
        }
    }
    check(dev.submit("update_dependency", json!({"id": link, "lag_days": 1})));
    assert!(n >= 50, "{n} edits");
    // Every edit shows at once on the confirmed copy, with real keys.
    assert_eq!(dev.confirmed_task(&t1)["title"], "Plan 9");
    assert_eq!(auth.row(&t1)["title"], "Plan 9");
    assert!(!working.exists());
    assert_eq!(dev.link.inner.pushes(), 52);
}

#[test]
fn a_rejected_online_command_goes_back_to_the_form() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Plan", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    let s = dev.submit("set_status", json!({"id": t, "status": "no-such-status"}));
    let Submitted::Rejected { reason, .. } = s else { panic!("{s:?}") };
    assert!(reason.contains("not a status"), "{reason}");
    // Not queued, not under "Couldn't be applied": the form shows it.
    assert!(dev.copy.outbox.is_empty().unwrap());
    assert!(dev.copy.outbox.failed(false).unwrap().is_empty());
    assert!(!dev.working_path().exists());
}

/// S1's pull as the integration wave wires it: nudge the worker and wait
/// for its step, which pushes the outbox before it pulls. A step that never
/// runs is no answer after 5 s.
struct WorkerPull {
    inner: Arc<support::BackupPull>,
    copy: OnceLock<Weak<TeamCopy>>,
}

impl ConfirmedCopy for WorkerPull {
    fn pull(&self) -> Result<bool, CallError> {
        let copy = self.copy.get().and_then(Weak::upgrade);
        let inner = self.inner.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if let Some(c) = copy {
                let _ = c.push_outbox();
            }
            let _ = tx.send(inner.pull());
        });
        rx.recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| Err(CallError::Unreachable("the worker's step never ran".into())))
    }
}

#[test]
fn an_online_edit_pulls_through_the_worker_without_a_deadlock() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Plan", json!({}));
    let dir = tempfile::tempdir().unwrap();
    let identity = DeviceIdentity {
        device_id: clock::new_id(),
        user_id: ravi.clone(),
        name: "Ravi's ThinkPad".into(),
        level: "read_edit".into(),
    };
    let paths = Paths::new(dir.path(), &auth.instance_id()).unwrap();
    let backup = Arc::new(support::BackupPull {
        from: auth.ws.path(),
        paths: paths.clone(),
        user_id: ravi.clone(),
        device_id: identity.device_id.clone(),
        offline: AtomicBool::new(false),
        asleep: auth.asleep.clone(),
    });
    backup.build().unwrap();
    let worker = Arc::new(WorkerPull { inner: backup, copy: OnceLock::new() });
    let link = Arc::new(support::Link {
        inner: InProcess::new(auth.authority.clone(), identity.clone()),
        asleep: auth.asleep.clone(),
    });
    let copy = Arc::new(TeamCopy::open(paths, "Northwind", identity, worker.clone(), link, Hooks::default()).unwrap());
    worker.copy.set(Arc::downgrade(&copy)).ok().unwrap();
    let title = |copy: &TeamCopy| {
        let id = t.clone();
        copy.read(false, move |c| {
            Ok(serde_json::to_value(teambrew_core::service::query::task(c, &id)?)?["title"].clone())
        })
        .unwrap()
    };

    let started = Instant::now();
    let s = copy.submit(Command::new("update_task", json!({"id": t, "patch": {"title": "Plan v2"}}))).unwrap();
    assert!(matches!(s, Submitted::Applied { .. }), "{s:?}");
    assert!(copy.reachable(), "the pull after an online edit timed out");
    assert_eq!(title(&copy), "Plan v2");
    // An online Ctrl+Z goes the same way.
    let s = copy.undo().unwrap();
    assert!(matches!(s, Submitted::Applied { .. }), "{s:?}");
    assert!(copy.reachable(), "the pull after an online undo timed out");
    assert_eq!(title(&copy), "Plan");
    assert_eq!(auth.row(&t)["title"], "Plan");
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert!(copy.outbox.is_empty().unwrap());
    assert!(!copy.has_working_copy());
}
