//! S2 "Done looks like" 1 and 4 (docs/dev/SYNC.md, 13.2): two offline
//! reschedules of one task, and a cycle made by two offline edits.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use std::sync::atomic::Ordering;

use crewline_core::features::sync_s2::client::Submitted;
use crewline_core::features::sync_s2::client::review::changes_to_review;
use crewline_core::features::sync_s2::protocol::HoldKind;
use serde_json::json;

#[test]
fn two_reschedules_while_host_sleeps_one_applies_one_held() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let mia = auth.add_person("Mia");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Homepage copy", json!({"planned_start": "2027-01-05", "planned_end": "2027-01-08"}));
    let a = support::device(&auth, &ravi, "Ravi's ThinkPad");
    let b = support::device(&auth, &mia, "Mia's laptop");

    // The laptop host sleeps; both teammates reschedule WEB-1.
    auth.asleep.store(true, Ordering::SeqCst);
    let sa = a.submit("move_task", json!({"id": t, "planned_start": "2027-01-12", "planned_end": "2027-01-15"}));
    let sb = b.submit("move_task", json!({"id": t, "planned_start": "2027-01-19", "planned_end": "2027-01-22"}));
    assert!(matches!(sa, Submitted::Queued { .. }), "{sa:?}");
    assert!(matches!(sb, Submitted::Queued { .. }), "{sb:?}");
    // Each laptop shows its own change, pending.
    assert_eq!(a.task(&t)["planned_start"], "2027-01-12");
    assert_eq!(b.task(&t)["planned_start"], "2027-01-19");

    // The host wakes. Ravi's computer reaches it first.
    auth.asleep.store(false, Ordering::SeqCst);
    let ra = a.sync();
    assert_eq!((ra.applied, ra.held), (1, 0), "{ra:?}");
    let rb = b.sync();
    assert_eq!((rb.applied, rb.held), (0, 1), "{rb:?}");

    // One change applied; nothing of the other.
    let row = auth.row(&t);
    assert_eq!(row["planned_start"], "2027-01-12");
    assert_eq!(row["planned_end"], "2027-01-15");

    // The other is held for Mia, with both values and who changed it.
    let review = changes_to_review(&b.copy).unwrap();
    assert_eq!(review.needs_decision.len(), 1);
    let hold = &review.needs_decision[0];
    assert_eq!(hold.kind, HoldKind::Field);
    let item = hold.items.iter().find(|i| i.field == "planned_start").expect("planned_start item");
    assert_eq!(item.base, json!("2027-01-05"));
    assert_eq!(item.mine, json!("2027-01-19"));
    assert_eq!(item.theirs, json!("2027-01-12"));
    assert_eq!(item.by.as_ref().unwrap().name, "Ravi");
    assert_eq!(item.key.as_deref(), Some("WEB-1"));
    assert!(
        hold.reason.starts_with("While you were offline, Ravi moved WEB-1 to 12 Jan at ")
            && hold.reason.ends_with("You moved it to 19 Jan."),
        "{}",
        hold.reason
    );
    assert_eq!(hold.actions, vec!["apply_mine", "keep_theirs", "open_task"]);
    assert_eq!(review.badge, 1);
    // Mia's outbox drained and her working copy is gone: she sees the
    // authority's dates again until she decides.
    assert!(b.copy.outbox.is_empty().unwrap());
    assert!(!b.working_path().exists());
    assert_eq!(b.task(&t)["planned_start"], "2027-01-12");
    // Every event of Ravi's command says where and when it was made.
    let (dev, at): (Option<String>, Option<String>) = auth
        .svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT origin_device_id, client_at FROM activity_event WHERE entity_id = ?1 ORDER BY seq DESC LIMIT 1",
                [&t],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .unwrap();
    assert_eq!(dev.as_deref(), Some(a.identity.device_id.as_str()));
    assert!(at.is_some());

    // "Keep theirs" settles it, and nothing changes.
    let resolved = b
        .copy
        .resolve(
            &hold.id,
            &crewline_core::features::sync_s2::protocol::ResolveRequest {
                resolution: crewline_core::features::sync_s2::protocol::Resolution::KeepTheirs,
                confirm: None,
            },
        )
        .unwrap();
    assert_eq!(resolved.hold.resolution.as_deref(), Some("keep_theirs"));
    assert_eq!(changes_to_review(&b.copy).unwrap().badge, 0);
    assert_eq!(auth.row(&t)["planned_start"], "2027-01-12");
}

#[test]
fn cycle_from_two_offline_edits_is_rejected() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let mia = auth.add_person("Mia");
    let web = auth.project("WEB", false);
    let x = auth.task(&web, "Design", json!({}));
    let y = auth.task(&web, "Build", json!({}));
    let a = support::device(&auth, &ravi, "A");
    let b = support::device(&auth, &mia, "B");
    a.offline(true);
    b.offline(true);
    // Each is safe on its own copy.
    let l1 = crewline_core::clock::new_id();
    let l2 = crewline_core::clock::new_id();
    a.submit("add_dependency", json!({"id": l1, "predecessor_id": x, "successor_id": y, "lag_days": 0}));
    b.submit("add_dependency", json!({"id": l2, "predecessor_id": y, "successor_id": x, "lag_days": 0}));
    a.offline(false);
    b.offline(false);
    assert_eq!(a.sync().applied, 1);
    let rb = b.sync();
    assert_eq!((rb.applied, rb.held, rb.rejected), (0, 0, 1), "{rb:?}");

    // It lands in "Couldn't be applied", with the reason.
    let review = changes_to_review(&b.copy).unwrap();
    assert_eq!(review.couldnt_apply.len(), 1);
    assert!(review.couldnt_apply[0].reason.contains("loop"), "{}", review.couldnt_apply[0].reason);
    assert!(!review.couldnt_apply[0].given_up);
    assert_eq!(review.badge, 1);
    assert_eq!(auth.count("SELECT count(*) FROM dependency WHERE deleted_at IS NULL"), 1);
    // Never retried: the outbox is empty and the receipt says rejected.
    assert!(b.copy.outbox.is_empty().unwrap());
    assert_eq!(b.sync().sent, 0);
}
