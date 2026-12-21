//! S2 "Done looks like" 3 (docs/dev/SYNC.md, 12.7 rule 7 and 13.2): an
//! offline drag whose pushes changed on the server asks again.
//!
//! The pushes come from the schedule stand-in (`service::fallback`) on both
//! sides, as this branch has no schedule slice; the integration wave runs
//! the same test against `schedule::service`.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use serde_json::json;
use teambrew_core::clock;
use teambrew_core::features::sync_s2::client::CallError;
use teambrew_core::features::sync_s2::hooks::Hooks;
use teambrew_core::features::sync_s2::protocol::{HoldKind, Resolution, ResolveRequest};

fn link(auth: &support::Auth, pred: &str, succ: &str) {
    let (p, s) = (pred.to_string(), succ.to_string());
    let hooks = Hooks::default();
    auth.svc
        .command(&auth.ws.owner, None, move |w| hooks.schedule.add_dependency(w, &clock::new_id(), &p, &s, 0))
        .unwrap();
}

#[test]
fn offline_drag_with_changed_pushes_asks_again() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", true);
    let a = auth.task(&web, "Design", json!({"planned_start": "2027-01-04", "planned_end": "2027-01-08"}));
    let b = auth.task(&web, "Build", json!({"planned_start": "2027-01-11", "planned_end": "2027-01-12"}));
    link(&auth, &a, &b);
    let dev = support::device(&auth, &ravi, "Ravi's ThinkPad");
    dev.offline(true);

    // Offline, the drag moves Design and pushes Build: 2 tasks, an estimate.
    dev.submit("move_task", json!({"id": a, "planned_start": "2027-01-09", "planned_end": "2027-01-13"}));
    assert_eq!(dev.task(&b)["planned_start"], "2027-01-14");
    let row = dev.copy.outbox.rows().unwrap().pop().unwrap();
    assert_eq!(row.command.preview_count, Some(2));
    assert!(row.command.preview_hash.is_some());

    // Meanwhile five tasks were linked after Build on the server.
    let cs: Vec<String> = (1..=5)
        .map(|i| {
            let c = auth.task(
                &web,
                &format!("Test {i}"),
                json!({"planned_start": "2027-01-13", "planned_end": "2027-01-13"}),
            );
            link(&auth, &b, &c);
            c
        })
        .collect();

    dev.offline(false);
    let r = dev.sync();
    assert_eq!(r.held, 1, "{r:?}");
    // Nothing moved on the server.
    assert_eq!(auth.row(&a)["planned_start"], "2027-01-04");
    let hold = dev.copy.outbox.cached_holds().unwrap().pop().unwrap();
    assert_eq!(hold.kind, HoldKind::PushChanged);
    assert_eq!(hold.reason, "This now moves 7 tasks, not 2.");
    let preview = hold.preview.clone().unwrap();
    assert_eq!(preview.count, 7);

    // "Apply mine" asks again: it moves more than 5 tasks.
    let ask = dev.copy.resolve(&hold.id, &ResolveRequest { resolution: Resolution::ApplyMine, confirm: None });
    let Err(CallError::Sync(e)) = ask else { panic!("expected needs_confirmation, got {ask:?}") };
    assert_eq!((e.status, e.code.as_str()), (409, "needs_confirmation"));
    let hash = e.extra["preview_hash"].as_str().unwrap().to_string();
    assert_eq!(e.extra["preview"]["count"], 7);
    // A stale confirmation is not enough.
    let stale = dev.copy.resolve(
        &hold.id,
        &ResolveRequest { resolution: Resolution::ApplyMine, confirm: Some(row.command.preview_hash.clone().unwrap()) },
    );
    assert!(matches!(stale, Err(CallError::Sync(ref e)) if e.code == "needs_confirmation"));
    assert_eq!(auth.row(&a)["planned_start"], "2027-01-04");

    // With the confirmation it applies, pushes included, once.
    let done = dev
        .copy
        .resolve(&hold.id, &ResolveRequest { resolution: Resolution::ApplyMine, confirm: Some(hash.clone()) })
        .unwrap();
    assert_eq!(done.hold.resolution.as_deref(), Some("apply_mine"));
    assert_eq!(auth.row(&a)["planned_start"], "2027-01-09");
    assert_eq!(auth.row(&b)["planned_start"], "2027-01-14");
    for c in &cs {
        assert_eq!(auth.row(c)["planned_start"], "2027-01-16");
    }
    let events = done.events.len();
    assert_eq!(events, 7);
    // A double click applies once.
    let again =
        dev.copy.resolve(&hold.id, &ResolveRequest { resolution: Resolution::ApplyMine, confirm: Some(hash) }).unwrap();
    assert!(again.events.is_empty());
    assert_eq!(auth.count("SELECT count(*) FROM activity_event WHERE client_op_id LIKE 'hold-%-apply'"), 7);
}

#[test]
fn online_bulk_asks_the_authority_for_its_preview() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", true);
    let ids: Vec<String> = (0..3)
        .map(|i| auth.task(&web, &format!("T{i}"), json!({"planned_start": "2027-02-01", "planned_end": "2027-02-02"})))
        .collect();
    let dev = support::device(&auth, &ravi, "A");
    let s = dev.submit("move_tasks", json!({"ids": ids, "days": 2}));
    assert!(matches!(s, teambrew_core::features::sync_s2::client::Submitted::Applied { .. }), "{s:?}");
    for id in &ids {
        assert_eq!(auth.row(id)["planned_start"], "2027-02-03");
    }
    assert!(!dev.working_path().exists());
}
