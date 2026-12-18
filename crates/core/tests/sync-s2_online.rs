//! S2 "Done looks like" 9 (docs/dev/SYNC.md, 12.5 and 13.2): online edits
//! on a desktop set to "Read and edit" never create a working copy.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use crewline_core::clock;
use crewline_core::features::sync_s2::client::Submitted;
use serde_json::json;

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
