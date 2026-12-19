//! S2 "Done looks like" 5 (docs/dev/SYNC.md, 12.5 and 13.2): a command that
//! keeps failing stops blocking after its limit.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use crewline_core::features::sync_s2::client::Submitted;
use crewline_core::features::sync_s2::client::outbox::MAX_TRIES;
use serde_json::json;

fn op(s: &Submitted) -> String {
    match s {
        Submitted::Queued { client_op_id } | Submitted::Applied { client_op_id, .. } => client_op_id.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn failing_command_stops_blocking_after_its_limit() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let x = auth.task(&web, "Stuck", json!({"planned_start": "2027-03-01", "planned_end": "2027-03-02"}));
    let y = auth.task(&web, "After it", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    let first =
        op(&dev.submit("move_task", json!({"id": x, "planned_start": "2027-03-08", "planned_end": "2027-03-09"})));
    dev.submit("update_task", json!({"id": y, "patch": {"title": "After it, renamed"}}));
    dev.offline(false);

    // The authority keeps answering "busy" for the first command.
    auth.busy.lock().unwrap().insert(first.clone());
    for i in 1..=MAX_TRIES {
        let r = dev.sync();
        assert_eq!((r.retry, r.applied), (1, 0), "try {i}: {r:?}");
        // The command after it waits: order holds.
        assert_eq!(auth.row(&y)["title"], "After it");
        let row = dev.copy.outbox.row(&first).unwrap().unwrap();
        assert_eq!(row.tries, i);
        assert!(row.next_try_at.is_some());
    }
    // At its limit the device abandons it; the next command goes through.
    let r = dev.sync();
    assert_eq!((r.rejected, r.applied), (1, 1), "{r:?}");
    let failed = dev.copy.outbox.failed(false).unwrap();
    assert_eq!(failed.len(), 1);
    assert!(failed[0].given_up);
    assert_eq!(failed[0].reason, "Given up after retries");
    assert_eq!(auth.row(&y)["title"], "After it, renamed");
    assert_eq!(auth.row(&x)["planned_start"], "2027-03-01");
    assert!(dev.copy.outbox.is_empty().unwrap());
    // The authority recorded the abandon as processed: no seq was skipped.
    assert_eq!(auth.count("SELECT last_device_seq FROM sync_client"), 2);
    // A back-off blocks the commands after it until it passes.
    assert!(!dev.working_path().exists());
}

#[test]
fn abandon_of_an_applied_command_returns_applied() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let x = auth.task(&web, "Lost answer", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    op(&dev.submit("update_task", json!({"id": x, "patch": {"title": "Applied after all"}})));
    dev.offline(false);
    // It applies, but the answer never arrives.
    dev.link.inner.lose_next_answer();
    let r = dev.sync();
    assert!(!r.reachable);
    assert_eq!(auth.row(&x)["title"], "Applied after all");
    // Pretend it then failed until its limit, so the device abandons it.
    let conn = rusqlite::Connection::open(dev.copy.outbox.path()).unwrap();
    conn.execute("UPDATE command SET tries = ?1", [MAX_TRIES]).unwrap();
    let r = dev.sync();
    assert_eq!((r.applied, r.rejected), (1, 0), "{r:?}");
    assert!(dev.copy.outbox.failed(false).unwrap().is_empty());
    assert!(dev.copy.outbox.is_empty().unwrap());
    assert_eq!(auth.count("SELECT count(*) FROM activity_event WHERE action = 'updated' AND entity_type = 'task'"), 1);
}

#[test]
fn a_command_given_up_leaves_the_view_at_once() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let x = auth.task(&web, "Stuck", json!({"planned_start": "2027-03-01", "planned_end": "2027-03-02"}));
    let y = auth.task(&web, "After it", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    let first =
        op(&dev.submit("move_task", json!({"id": x, "planned_start": "2027-03-08", "planned_end": "2027-03-09"})));
    let second = op(&dev.submit("update_task", json!({"id": y, "patch": {"title": "After it, renamed"}})));
    assert_eq!(dev.task(&x)["planned_start"], "2027-03-08");
    dev.offline(false);
    // X has reached its limit, and the host is busy for Y.
    let conn = rusqlite::Connection::open(dev.copy.outbox.path()).unwrap();
    conn.execute("UPDATE command SET tries = ?1 WHERE client_op_id = ?2", rusqlite::params![MAX_TRIES, first]).unwrap();
    auth.busy.lock().unwrap().insert(second);
    let r = dev.sync();
    assert_eq!((r.rejected, r.retry), (1, 1), "{r:?}");
    assert_eq!(dev.copy.outbox.failed(false).unwrap().len(), 1);
    // The pull brought nothing new, but X no longer shows as pending.
    assert_eq!(dev.task(&x)["planned_start"], "2027-03-01");
    assert_eq!(dev.task(&y)["title"], "After it, renamed");
    // A later offline move of X starts from the authority's dates.
    dev.offline(true);
    dev.submit("move_task", json!({"id": x, "planned_start": "2027-03-15", "planned_end": "2027-03-16"}));
    let row = dev.copy.outbox.rows().unwrap().pop().unwrap();
    assert_eq!(row.command.base[&format!("task:{x}")]["planned_start"], "2027-03-01");
}
