//! Resets after the host was restored from a backup (docs/dev/SYNC.md, 9.2
//! steps 5 and 8, for S2): the outbox goes on under a new client_id, stale
//! commands are held by their bases, and the device never follows a
//! "resend from" across the restore.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use std::path::Path;
use std::time::Duration;

use crewline_core::features::sync_s2::protocol::{HoldKind, PushRequest};
use rusqlite::Connection;
use rusqlite::backup::Backup;
use serde_json::json;

fn copy_db(from: &Path, to: &Path) {
    let src = Connection::open(from).unwrap();
    let mut dst = Connection::open(to).unwrap();
    dst.busy_timeout(Duration::from_secs(15)).unwrap();
    Backup::new(&src, &mut dst).unwrap().run_to_completion(1000, Duration::ZERO, None).unwrap();
}

/// The host's backup, taken now.
fn backup(auth: &support::Auth, dir: &tempfile::TempDir) -> std::path::PathBuf {
    let file = dir.path().join("backup.db");
    copy_db(&auth.ws.path(), &file);
    file
}

/// The host restored from that backup, in place.
fn restore(auth: &support::Auth, file: &Path) {
    copy_db(file, &auth.ws.path());
}

#[test]
fn stale_resubmits_are_held() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Launch", json!({"planned_start": "2027-06-01", "planned_end": "2027-06-02"}));
    let saved = tempfile::tempdir().unwrap();
    let file = backup(&auth, &saved);
    // After the backup Asha moves it, and Ravi's copy sees that.
    auth.edit(&auth.owner, &t, json!({"planned_start": "2027-06-08", "planned_end": "2027-06-09"}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("move_task", json!({"id": t, "planned_start": "2027-06-10", "planned_end": "2027-06-11"}));
    let old_client = dev.copy.outbox.client_id().unwrap();
    // The host is restored: Asha's move is gone.
    restore(&auth, &file);
    assert_eq!(auth.row(&t)["planned_start"], "2027-06-01");
    // The reset: the export first, then a new client, the working copy gone.
    let export = dev.copy.reset().unwrap();
    assert_eq!(export.json["commands"].as_array().unwrap().len(), 1);
    assert_ne!(dev.copy.outbox.client_id().unwrap(), old_client);
    assert!(!dev.working_path().exists());
    // S1 builds the fresh copy; then the outbox is pushed.
    dev.pull.build().unwrap();
    dev.offline(false);
    let r = dev.sync();
    assert_eq!((r.applied, r.held), (0, 1));
    let hold = auth.authority.holds(&ravi, true).unwrap().remove(0);
    assert_eq!(hold.kind, HoldKind::Field);
    let start = hold.items.iter().find(|i| i.field == "planned_start").unwrap();
    assert_eq!(
        (start.base.clone(), start.mine.clone(), start.theirs.clone()),
        (json!("2027-06-08"), json!("2027-06-10"), json!("2027-06-01"))
    );
    assert_eq!(auth.row(&t)["planned_start"], "2027-06-01");
}

#[test]
fn never_follows_resend_from_across_epochs() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    let title = |s: &str| json!({"id": t, "patch": {"title": s}});
    // device_seq 1 before the backup, 2 and 3 after it, all applied online.
    dev.submit("update_task", title("one"));
    let old_client = dev.copy.outbox.client_id().unwrap();
    let saved = tempfile::tempdir().unwrap();
    let file = backup(&auth, &saved);
    dev.submit("update_task", title("two"));
    dev.submit("update_task", title("three"));
    let last = |c: &str| auth.count(&format!("SELECT last_device_seq FROM sync_client WHERE client_id = '{c}'"));
    assert_eq!(last(&old_client), 3);
    // Offline, a fourth: device_seq 4 under the old client.
    dev.offline(true);
    dev.submit("update_task", title("four"));
    assert_eq!(dev.copy.outbox.rows().unwrap()[0].device_seq, 4);
    restore(&auth, &file);
    assert_eq!((auth.row(&t)["title"].clone(), last(&old_client)), (json!("one"), 1));
    // Under the old lineage the restored host would say "resend from 2",
    // which only the lost commands could answer.
    let row = dev.copy.outbox.rows().unwrap().remove(0);
    let e = auth
        .authority
        .push(&dev.identity, &PushRequest { client_id: old_client.clone(), commands: vec![row.to_push()] })
        .unwrap_err();
    assert_eq!((e.code.as_str(), e.extra["last_device_seq"].clone()), ("out_of_order", json!(1)));
    // The reset starts a new client instead, numbered from 1.
    dev.copy.reset().unwrap();
    let rows = dev.copy.outbox.rows().unwrap();
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].client_id, old_client);
    assert_eq!(rows[0].device_seq, 1);
    dev.pull.build().unwrap();
    dev.offline(false);
    assert_eq!(dev.sync().applied, 1);
    assert_eq!(auth.row(&t)["title"], "four");
    // Nothing went under the old lineage, and nothing from before the
    // restore was pushed again.
    assert_eq!(last(&old_client), 1);
    assert_eq!(last(&rows[0].client_id), 1);
    assert_eq!(auth.count("SELECT count(*) FROM activity_event WHERE entity_type = 'task' AND action = 'updated'"), 2);
}
