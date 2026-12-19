//! S2 "Done looks like" 6 and 7 (docs/dev/SYNC.md, 12.6 and 13.2): a
//! create whose answer was lost makes no duplicate when resent after 31
//! days, and a copied app folder triggers client_state_mismatch without
//! skipping anything.
//!
//! The "expired, then sign in again with device_id" leg of item 6 is S1's
//! device check; here the device identity simply carries on.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use std::path::Path;

use crewline_core::clock;
use crewline_core::features::sync_s2::client::Submitted;
use serde_json::json;

fn age_receipts(auth: &support::Auth, days: i64) {
    let when = (chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    auth.svc.store().write(|tx| Ok(tx.execute("UPDATE op_receipt SET created_at = ?1", [when])?)).unwrap();
}

fn lost_create(auth: &support::Auth) -> (support::Dev, String) {
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let dev = support::device(auth, &ravi, "Ravi's ThinkPad");
    dev.link.inner.lose_next_answer();
    let id = clock::new_id();
    let s = dev.submit("create_task", json!({"id": id, "project_id": web, "title": "Book the venue"}));
    // Online, but the answer was lost: queued, shown from the working copy.
    assert!(matches!(s, Submitted::Queued { .. }), "{s:?}");
    assert_eq!(auth.count("SELECT count(*) FROM task WHERE title = 'Book the venue'"), 1);
    assert_eq!(dev.task(&id)["title"], "Book the venue");
    (dev, id)
}

#[test]
fn lost_create_answer_resent_after_31_days_makes_no_duplicate() {
    let auth = support::authority();
    let (dev, id) = lost_create(&auth);
    // 31 days offline: receipts of a live client are never pruned.
    age_receipts(&auth, 31);
    auth.svc.prune_receipts().unwrap();
    assert_eq!(auth.count("SELECT count(*) FROM op_receipt"), 1);

    let r = dev.sync();
    assert_eq!(r.applied, 1, "{r:?}");
    assert_eq!(auth.count("SELECT count(*) FROM task WHERE title = 'Book the venue'"), 1);
    assert_eq!(dev.task(&id)["key"], "WEB-1");
    assert!(dev.copy.outbox.is_empty().unwrap());
    assert!(!dev.working_path().exists());
}

#[test]
fn lost_create_answer_resent_with_its_receipt_pruned_makes_no_duplicate() {
    let auth = support::authority();
    let (dev, id) = lost_create(&auth);
    // The receipt is gone: the resend is answered from the log.
    auth.svc.store().write(|tx| Ok(tx.execute("DELETE FROM op_receipt", [])?)).unwrap();
    let r = dev.sync();
    assert_eq!((r.applied, r.rejected), (1, 0), "{r:?}");
    assert_eq!(auth.count("SELECT count(*) FROM task WHERE title = 'Book the venue'"), 1);
    assert_eq!(dev.task(&id)["key"], "WEB-1");
    // No mismatch, so the device kept its client.
    assert_eq!(auth.count("SELECT count(*) FROM sync_client"), 1);
}

fn copy_dir(from: &Path, to: &Path) {
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        let t = to.join(e.file_name());
        if p.is_dir() {
            std::fs::create_dir_all(&t).unwrap();
            copy_dir(&p, &t);
        } else {
            std::fs::copy(&p, &t).unwrap();
        }
    }
}

#[test]
fn copied_app_folder_mismatches_and_skips_nothing() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let a = support::device(&auth, &ravi, "Ravi's ThinkPad");
    let client = a.copy.outbox.client_id().unwrap();
    // The app folder is copied to a second computer, token and all.
    let dir2 = tempfile::tempdir().unwrap();
    copy_dir(a.dir.path(), dir2.path());
    let b = support::device_in(&auth, &ravi, "Ravi's ThinkPad", dir2, Some(&a.identity.device_id));
    assert_eq!(b.copy.outbox.client_id().unwrap(), client);

    a.offline(true);
    b.offline(true);
    let ia = clock::new_id();
    let ib = clock::new_id();
    a.submit("create_task", json!({"id": ia, "project_id": web, "title": "From the first copy"}));
    b.submit("create_task", json!({"id": ib, "project_id": web, "title": "From the second copy"}));
    // Both used device_seq 1 under one client_id.
    assert_eq!(a.copy.outbox.rows().unwrap()[0].device_seq, 1);
    assert_eq!(b.copy.outbox.rows().unwrap()[0].device_seq, 1);

    a.offline(false);
    b.offline(false);
    assert_eq!(a.sync().applied, 1);
    // The second gets client_state_mismatch, starts a new client and resends.
    let r = b.sync();
    assert_eq!(r.applied, 1, "{r:?}");
    assert_ne!(b.copy.outbox.client_id().unwrap(), client);
    assert_eq!(auth.count("SELECT count(*) FROM task WHERE title LIKE 'From the % copy'"), 2);
    assert_eq!(auth.count("SELECT count(*) FROM sync_client"), 2);
    assert_eq!(auth.count("SELECT count(*) FROM op_receipt WHERE client_id IS NOT NULL"), 2);
    // Nothing waits or failed on either computer.
    for d in [&a, &b] {
        assert!(d.copy.outbox.is_empty().unwrap());
        assert!(d.copy.outbox.failed(false).unwrap().is_empty());
    }
}

#[test]
fn a_resend_after_the_answer_was_lost_is_replayed_from_its_receipt() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "One", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("update_task", json!({"id": t, "patch": {"progress": 40}}));
    dev.submit("update_task", json!({"id": t, "patch": {"progress": 50}}));
    dev.offline(false);
    dev.link.inner.lose_next_answer();
    assert!(!dev.sync().reachable);
    let r = dev.sync();
    assert_eq!(r.applied, 2, "{r:?}");
    assert_eq!(auth.row(&t)["progress"], 50);
    assert_eq!(auth.count("SELECT count(*) FROM activity_event WHERE action = 'updated' AND entity_type = 'task'"), 2);
}
