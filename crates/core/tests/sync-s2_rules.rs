//! Rule tests of docs/dev/SYNC.md, 13.4: set operations, undo (D22),
//! `include_pending`, resets and a narrowed policy.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use crewline_core::clock;
use crewline_core::features::sync_s2::client::Submitted;
use crewline_core::features::sync_s2::client::mcp;
use crewline_core::service::label::{self, NewLabel};
use serde_json::{Value, json};

#[test]
fn labels_and_watchers_merge_as_sets() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let mia = auth.add_person("Mia");
    let web = auth.project("WEB", false);
    let (p1, p2) = (web.clone(), web.clone());
    let l1 = auth
        .svc
        .command(&auth.ws.owner, None, move |w| {
            label::create(w, &p1, &NewLabel { name: "Design".into(), colour: None })
        })
        .unwrap();
    let l2 = auth
        .svc
        .command(&auth.ws.owner, None, move |w| label::create(w, &p2, &NewLabel { name: "Copy".into(), colour: None }))
        .unwrap();
    let t = auth.task(&web, "Landing page", json!({}));
    let a = support::device(&auth, &ravi, "A");
    let b = support::device(&auth, &mia, "B");
    a.offline(true);
    b.offline(true);
    a.submit("update_task", json!({"id": t, "patch": {}, "labels_add": [l1], "watchers_add": [ravi]}));
    b.submit("update_task", json!({"id": t, "patch": {}, "labels_add": [l2], "watchers_add": [mia]}));
    a.offline(false);
    b.offline(false);
    assert_eq!(a.sync().applied, 1);
    assert_eq!(b.sync().applied, 1);
    // Both people's additions survive.
    let row = auth.row(&t);
    assert_eq!(row["labels"], json!([l1, l2]));
    assert_eq!(row["watchers"], json!([ravi, mia]));
}

#[test]
fn set_op_with_no_change_writes_no_event() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Landing page", json!({"watchers": [ravi]}));
    let dev = support::device(&auth, &ravi, "A");
    let before = auth.count("SELECT count(*) FROM activity_event");
    let s = dev.submit("update_task", json!({"id": t, "patch": {}, "watchers_add": [ravi]}));
    let Submitted::Applied { events, .. } = s else { panic!("{s:?}") };
    assert!(events.is_empty());
    assert_eq!(auth.count("SELECT count(*) FROM activity_event"), before);
}

#[test]
fn ctrl_z_sends_inverse_with_my_values_as_base() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({"planned_start": "2027-07-05", "planned_end": "2027-07-06"}));
    let dev = support::device(&auth, &ravi, "A");
    dev.submit(
        "update_task",
        json!({"id": t, "patch": {"title": "Final", "planned_start": "2027-07-12", "planned_end": "2027-07-13"}}),
    );
    assert_eq!(auth.row(&t)["title"], "Final");
    let s = dev.copy.undo().unwrap();
    assert!(matches!(s, Submitted::Applied { .. }), "{s:?}");
    let row = auth.row(&t);
    assert_eq!((row["title"].clone(), row["planned_start"].clone()), (json!("Draft"), json!("2027-07-05")));
    // The undo went as one command, whose base was the values my batch set.
    let (cmd, at): (String, String) = auth
        .svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT response, client_op_id FROM op_receipt ORDER BY created_at DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .unwrap();
    assert!(cmd.contains("\"applied\""), "{cmd}");
    assert!(!at.is_empty());
    // Nothing left to undo: the undo itself is not on the stack.
    assert!(dev.copy.undo().is_err());
}

#[test]
fn undo_is_held_when_changed_since() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.submit("update_task", json!({"id": t, "patch": {"title": "Mine"}}));
    auth.edit(&auth.owner, &t, json!({"title": "Asha's"}));
    let s = dev.copy.undo().unwrap();
    let Submitted::Held { hold, .. } = s else { panic!("{s:?}") };
    assert_eq!(hold.reason, "Can't undo: Asha Rao changed WEB-1's title since.");
    assert_eq!(auth.row(&t)["title"], "Asha's");
}

#[test]
fn a_held_undo_leaves_the_batch_before_it_next() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let c = auth.task(&web, "C", json!({}));
    let a = auth.task(&web, "A", json!({}));
    let b = auth.task(&web, "B", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    for (id, title) in [(&c, "C mine"), (&a, "A mine"), (&b, "B mine")] {
        dev.submit("update_task", json!({"id": id, "patch": {"title": title}}));
    }
    auth.edit(&auth.owner, &b, json!({"title": "B Asha's"}));
    let s = dev.copy.undo().unwrap();
    assert!(matches!(s, Submitted::Held { .. }), "{s:?}");
    // The next Ctrl+Z undoes the batch before the held one, and only it.
    let s = dev.copy.undo().unwrap();
    assert!(matches!(s, Submitted::Applied { .. }), "{s:?}");
    assert_eq!(auth.row(&a)["title"], "A");
    assert_eq!(auth.row(&c)["title"], "C mine");
    assert_eq!(auth.row(&b)["title"], "B Asha's");
    let s = dev.copy.undo().unwrap();
    assert!(matches!(s, Submitted::Applied { .. }), "{s:?}");
    assert_eq!(auth.row(&c)["title"], "C");
    assert!(dev.copy.undo().is_err());
}

#[test]
fn undo_of_pending_batch_queues_after_it() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("update_task", json!({"id": t, "patch": {"title": "Offline title", "priority": "high"}}));
    let s = dev.copy.undo().unwrap();
    assert!(matches!(s, Submitted::Queued { .. }));
    assert_eq!(dev.task(&t)["title"], "Draft");
    assert_eq!(dev.copy.outbox.rows().unwrap().len(), 2);
    dev.offline(false);
    assert_eq!(dev.sync().applied, 2);
    let row = auth.row(&t);
    assert_eq!((row["title"].clone(), row["priority"].clone()), (json!("Draft"), json!("normal")));
}

#[test]
fn undo_leaves_comments_to_history() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.submit("add_comment", json!({"id": clock::new_id(), "task_id": t, "body": "Looks good"}));
    let e = dev.copy.undo().unwrap_err().to_string();
    assert!(e.contains("Comments can't be undone with Ctrl+Z"), "{e}");
}

#[test]
fn include_pending_marks_pending_and_nulls_keys() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let y = auth.task(&web, "Existing", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    let x = clock::new_id();
    dev.submit("create_task", json!({"id": x, "project_id": web, "title": "Made offline"}));
    dev.submit("update_task", json!({"id": y, "patch": {"title": "Edited offline"}}));

    let tx = mcp::get_task(&dev.copy, &x, true).unwrap();
    assert_eq!((tx["key"].clone(), tx["pending_sync"].clone()), (Value::Null, json!(true)));
    assert!(tx["provisional_key"].as_str().unwrap().starts_with("WEB-\u{2022}"));
    let ty = mcp::get_task(&dev.copy, &y, true).unwrap();
    assert_eq!(
        (ty["title"].clone(), ty["pending_sync"].clone(), ty["key"].clone()),
        (json!("Edited offline"), json!(true), json!("WEB-1"))
    );
    let all = mcp::project_tasks(&dev.copy, "WEB", true).unwrap();
    assert_eq!(all.as_array().unwrap().len(), 2);
}

#[test]
fn default_reads_are_committed_only() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let y = auth.task(&web, "Existing", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    let x = clock::new_id();
    dev.submit("create_task", json!({"id": x, "project_id": web, "title": "Made offline"}));
    dev.submit("update_task", json!({"id": y, "patch": {"title": "Edited offline"}}));
    let ty = mcp::get_task(&dev.copy, &y, false).unwrap();
    assert_eq!(ty["title"], "Existing");
    assert!(ty.get("pending_sync").is_none());
    assert!(mcp::get_task(&dev.copy, &x, false).is_err());
    assert_eq!(mcp::project_tasks(&dev.copy, "WEB", false).unwrap().as_array().unwrap().len(), 1);
}

#[test]
fn reset_keeps_outbox_and_resubmits_under_new_client() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("update_task", json!({"id": t, "patch": {"title": "One"}}));
    dev.submit("update_task", json!({"id": t, "patch": {"progress": 30}}));
    let old_client = dev.copy.outbox.client_id().unwrap();
    // The export comes first, with every pending command.
    let export = dev.copy.reset().unwrap();
    assert_eq!(export.json["commands"].as_array().unwrap().len(), 2);
    assert!(export.text.contains("Waiting to send (2)"));
    // The working copy went; the outbox stayed, renumbered from 1.
    assert!(!dev.working_path().exists());
    let rows = dev.copy.outbox.rows().unwrap();
    assert_eq!(rows.iter().map(|r| r.device_seq).collect::<Vec<_>>(), vec![1, 2]);
    assert!(rows.iter().all(|r| r.client_id != old_client));
    dev.offline(false);
    assert_eq!(dev.sync().applied, 2);
    let row = auth.row(&t);
    assert_eq!((row["title"].clone(), row["progress"].clone()), (json!("One"), json!(30)));
    let dir = tempfile::tempdir().unwrap();
    let (j, txt) = crewline_core::features::sync_s2::client::pending::write_export(dir.path(), &dev.copy).unwrap();
    assert!(j.exists() && txt.exists());
}

#[test]
fn narrowed_to_read_only_still_pushes_queued_and_blocks_new() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("update_task", json!({"id": t, "patch": {"title": "Queued while allowed"}}));
    // The admin narrows the policy; the device learns it.
    dev.copy.set_level("read_only");
    let e = dev
        .copy
        .submit(crewline_core::features::sync_s2::protocol::Command::new(
            "update_task",
            json!({"id": t, "patch": {"title": "New"}}),
        ))
        .unwrap_err();
    assert_eq!(e.to_string(), "Northwind's admin allows read-only copies");
    dev.offline(false);
    assert_eq!(dev.sync().applied, 1);
    assert_eq!(auth.row(&t)["title"], "Queued while allowed");
}

#[test]
fn a_locked_authority_answers_locked_and_keeps_the_outbox() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("update_task", json!({"id": t, "patch": {"title": "Queued"}}));
    // The team moved (moves' step 5 adds these columns; added here by hand).
    auth.svc
        .store()
        .write(|tx| {
            tx.execute_batch(
                "ALTER TABLE instance ADD COLUMN lock TEXT; ALTER TABLE instance ADD COLUMN moved_to TEXT;
                 UPDATE instance SET lock = 'moved', moved_to = 'https://team.example.com';",
            )?;
            Ok(())
        })
        .unwrap();
    dev.offline(false);
    let r = dev.sync();
    assert_eq!(r.applied, 0);
    assert!(r.locked.as_deref().unwrap().contains("moved to https://team.example.com"), "{r:?}");
    assert_eq!(dev.copy.outbox.rows().unwrap().len(), 1);
    assert_eq!(auth.row(&t)["title"], "Draft");
    // New edits stop on the device too.
    assert!(
        dev.copy
            .submit(crewline_core::features::sync_s2::protocol::Command::new(
                "update_task",
                json!({"id": t, "patch": {"title": "x"}})
            ))
            .is_err()
    );
    // The move is cancelled: the next push goes through, and edits work again.
    unlock(&auth);
    let r = dev.sync();
    assert_eq!((r.applied, r.locked.clone()), (1, None), "{r:?}");
    assert_eq!(auth.row(&t)["title"], "Queued");
    let s = dev.submit("update_task", json!({"id": t, "patch": {"title": "After the lock"}}));
    assert!(matches!(s, Submitted::Applied { .. }), "{s:?}");
}

fn lock_authority(auth: &support::Auth) {
    // Moves' step 5 adds these columns; added here by hand.
    auth.svc
        .store()
        .write(|tx| {
            tx.execute_batch(
                "ALTER TABLE instance ADD COLUMN lock TEXT; ALTER TABLE instance ADD COLUMN moved_to TEXT;
                 UPDATE instance SET lock = 'moving';",
            )?;
            Ok(())
        })
        .unwrap();
}

fn unlock(auth: &support::Auth) {
    auth.svc.store().write(|tx| Ok(tx.execute("UPDATE instance SET lock = NULL, moved_to = NULL", [])?)).unwrap();
}

#[test]
fn an_online_edit_a_locked_authority_refuses_leaves_nothing_queued() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    let client = dev.copy.outbox.client_id().unwrap();
    lock_authority(&auth);
    let e = dev
        .copy
        .submit(crewline_core::features::sync_s2::protocol::Command::new(
            "update_task",
            json!({"id": t, "patch": {"title": "While moving"}}),
        ))
        .unwrap_err();
    assert_eq!(e.to_string(), "Northwind is read-only: This team is read-only now");
    // The form keeps what was typed; nothing waits to be sent.
    assert!(dev.copy.outbox.rows().unwrap().is_empty());
    assert!(!dev.working_path().exists());
    assert!(dev.copy.locked().is_some());
    // Still locked: an empty push asks, and keeps the lock.
    assert!(dev.sync().locked.is_some());
    assert_eq!(auth.count("SELECT count(*) FROM sync_client"), 0);
    // Lifted: the next sync learns it, with nothing to send.
    unlock(&auth);
    assert_eq!(dev.sync().locked, None);
    let s = dev.submit("update_task", json!({"id": t, "patch": {"title": "After the move"}}));
    assert!(matches!(s, Submitted::Applied { .. }), "{s:?}");
    assert_eq!(auth.row(&t)["title"], "After the move");
    // The refused edit gave its device_seq back: no gap, no new lineage.
    assert_eq!(dev.copy.outbox.client_id().unwrap(), client);
    assert_eq!(auth.count(&format!("SELECT last_device_seq FROM sync_client WHERE client_id = '{client}'")), 1);
    assert_eq!(auth.count("SELECT count(*) FROM sync_client"), 1);
}

#[test]
fn commands_from_an_older_build_are_rejected_and_the_queue_moves_on() {
    use crewline_core::features::sync_s2::client::outbox::NewRow;
    use crewline_core::features::sync_s2::protocol::Command;
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    // An outbox an older build left: a cmd_v this team no longer accepts,
    // a command it no longer knows, then a current one.
    let mut old = Command::new("update_task", json!({"id": t, "patch": {"title": "From an old build"}}));
    old.cmd_v = 0;
    let gone = Command::new("archive_everything", json!({"id": t}));
    let now = Command::new("update_task", json!({"id": t, "patch": {"progress": 40}}));
    for (cmd, summary) in [(&old, "Rename"), (&gone, "Archive"), (&now, "Progress")] {
        let op = clock::new_id();
        let row = NewRow { client_op_id: &op, command: cmd, batch_ref: &op, summary, state: "queued" };
        dev.copy.outbox.enqueue(&row).unwrap();
    }
    let r = dev.sync();
    assert_eq!((r.rejected, r.applied, r.retry), (2, 1, 0), "{r:?}");
    let failed = dev.copy.outbox.failed(false).unwrap();
    assert_eq!(failed.len(), 2);
    assert!(failed.iter().all(|f| f.reason.starts_with("This change was made by an older Crewline")), "{failed:?}");
    let row = auth.row(&t);
    assert_eq!((row["title"].clone(), row["progress"].clone()), (json!("Draft"), json!(40)));
}

#[test]
fn revoking_a_device_drops_its_receipts_and_keeps_its_clients() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.submit("update_task", json!({"id": t, "patch": {"title": "Online"}}));
    assert_eq!(auth.count("SELECT count(*) FROM op_receipt WHERE client_id IS NOT NULL"), 1);
    let device_id = dev.identity.device_id.clone();
    let n = auth
        .svc
        .store()
        .write(|tx| crewline_core::features::sync_s2::authority::on_device_revoked(tx, &device_id))
        .unwrap();
    assert_eq!(n, 1);
    assert_eq!(auth.count("SELECT count(*) FROM op_receipt"), 0);
    assert_eq!(auth.count("SELECT count(*) FROM sync_client"), 1);
}
