//! Holds and their resolutions (docs/dev/SYNC.md, 6.13, 12.7 and 13.4):
//! atomic bulk holds, groups, deleted targets, and who may resolve.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request};
use serde_json::{Value, json};
use teambrew_core::api::{App, AppKind, Mode};
use teambrew_core::features::sync_s2::client::CallError;
use teambrew_core::features::sync_s2::client::review::changes_to_review;
use teambrew_core::features::sync_s2::error::SyncError;
use teambrew_core::features::sync_s2::hooks::{CallerAuth, DeviceIdentity};
use teambrew_core::features::sync_s2::protocol::{HoldKind, Resolution, ResolveRequest};
use teambrew_core::service::task;
use tower::ServiceExt;

fn dated(auth: &support::Auth, web: &str, n: usize) -> Vec<String> {
    (0..n)
        .map(|i| auth.task(web, &format!("T{i}"), json!({"planned_start": "2027-06-07", "planned_end": "2027-06-08"})))
        .collect()
}

#[test]
fn bulk_conflict_holds_the_whole_batch() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let ids = dated(&auth, &web, 3);
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("move_tasks", json!({"ids": ids, "days": 2}));
    // Meanwhile Asha moves the second one.
    auth.edit(&auth.owner, &ids[1], json!({"planned_start": "2027-06-14", "planned_end": "2027-06-15"}));
    dev.offline(false);
    assert_eq!(dev.sync().held, 1);
    // Nothing of the batch applied.
    assert_eq!(auth.row(&ids[0])["planned_start"], "2027-06-07");
    assert_eq!(auth.row(&ids[2])["planned_start"], "2027-06-07");
    let review = changes_to_review(&dev.copy).unwrap();
    let hold = &review.needs_decision[0];
    assert_eq!(hold.kind, HoldKind::Field);
    assert_eq!(hold.actions, vec!["apply_all", "apply_without_conflicts", "discard"]);
    // One item per conflicting field of the one conflicting task.
    assert!(hold.items.iter().all(|i| i.entity == format!("task:{}", ids[1])), "{:?}", hold.items);
    assert!(hold.reason.contains("1 of these tasks changed: WEB-2"), "{}", hold.reason);
    assert_eq!(hold.preview.as_ref().unwrap().count, 3);
    // "Apply mine" is not offered for a bulk hold.
    let wrong = dev.copy.resolve(&hold.id, &ResolveRequest { resolution: Resolution::ApplyMine, confirm: None });
    assert!(matches!(wrong, Err(CallError::Sync(ref e)) if e.code == "invalid"), "{wrong:?}");
}

#[test]
fn apply_without_conflicts_runs_the_rest() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let ids = dated(&auth, &web, 3);
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("move_tasks", json!({"ids": ids, "days": 2}));
    auth.edit(&auth.owner, &ids[1], json!({"planned_start": "2027-06-14", "planned_end": "2027-06-15"}));
    dev.offline(false);
    dev.sync();
    let hold = changes_to_review(&dev.copy).unwrap().needs_decision.remove(0);
    let out = dev
        .copy
        .resolve(&hold.id, &ResolveRequest { resolution: Resolution::ApplyWithoutConflicts, confirm: None })
        .unwrap();
    assert_eq!(out.hold.resolution.as_deref(), Some("apply_without_conflicts"));
    assert_eq!(auth.row(&ids[0])["planned_start"], "2027-06-09");
    assert_eq!(auth.row(&ids[1])["planned_start"], "2027-06-14");
    assert_eq!(auth.row(&ids[2])["planned_start"], "2027-06-09");
    assert_eq!(changes_to_review(&dev.copy).unwrap().badge, 0);
}

#[test]
fn later_command_on_held_field_joins_the_group() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = dated(&auth, &web, 1).remove(0);
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("move_task", json!({"id": t, "planned_start": "2027-06-10", "planned_end": "2027-06-11"}));
    dev.submit("move_task", json!({"id": t, "planned_start": "2027-06-12", "planned_end": "2027-06-13"}));
    auth.edit(&auth.owner, &t, json!({"planned_start": "2027-06-20", "planned_end": "2027-06-21"}));
    dev.offline(false);
    let r = dev.sync();
    assert_eq!(r.held, 2, "{r:?}");
    let all = auth.authority.holds(&ravi, true).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].group_id, all[1].group_id);
    let later = all.iter().find(|h| h.reason.starts_with("Held with your earlier change")).expect("joined hold");
    let start = later.items.iter().find(|i| i.field == "planned_start").unwrap();
    assert_eq!((start.base.clone(), start.mine.clone()), (json!("2027-06-10"), json!("2027-06-12")));
    // The panel shows the group once; resolving it settles both, in order.
    let review = changes_to_review(&dev.copy).unwrap();
    assert_eq!(review.needs_decision.len(), 1);
    dev.copy.resolve(&later.id, &ResolveRequest { resolution: Resolution::ApplyMine, confirm: None }).unwrap();
    assert_eq!(auth.row(&t)["planned_start"], "2027-06-12");
    assert!(auth.authority.holds(&ravi, true).unwrap().is_empty());
    assert_eq!(auth.authority.holds(&ravi, false).unwrap().len(), 2);
}

#[test]
fn deleted_target_restore_and_apply() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("assign_task", json!({"id": t, "assignee_id": ravi}));
    let owner = auth.ws.owner.clone();
    let tid = t.clone();
    auth.svc.command(&owner, None, move |w| task::delete(w, &tid)).unwrap();
    dev.offline(false);
    assert_eq!(dev.sync().held, 1);
    let hold = changes_to_review(&dev.copy).unwrap().needs_decision.remove(0);
    assert_eq!(hold.kind, HoldKind::DeletedTarget);
    assert!(hold.reason.starts_with("WEB-1 was deleted by Asha Rao at "), "{}", hold.reason);
    assert_eq!(hold.actions, vec!["restore_and_apply", "discard"]);
    dev.copy.resolve(&hold.id, &ResolveRequest { resolution: Resolution::RestoreAndApply, confirm: None }).unwrap();
    let row = auth.row(&t);
    assert!(row["deleted_at"].is_null());
    assert_eq!(row["assignee_id"], json!(ravi));
}

/// Offline: assign WEB-1, then move it. Meanwhile Asha deletes WEB-1. The
/// move joins the assign's hold (rule 2) and takes its kind.
fn deleted_with_a_joined_move() -> (support::Auth, support::Dev, String, String) {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Draft", json!({"planned_start": "2027-06-07", "planned_end": "2027-06-08"}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("assign_task", json!({"id": t, "assignee_id": ravi}));
    dev.submit("move_task", json!({"id": t, "planned_start": "2027-06-14", "planned_end": "2027-06-15"}));
    let owner = auth.ws.owner.clone();
    let tid = t.clone();
    auth.svc.command(&owner, None, move |w| task::delete(w, &tid)).unwrap();
    dev.offline(false);
    assert_eq!(dev.sync().held, 2);
    (auth, dev, ravi, t)
}

#[test]
fn a_change_held_with_a_deleted_task_is_restored_with_it() {
    for through_joined in [false, true] {
        let (auth, dev, ravi, t) = deleted_with_a_joined_move();
        let all = auth.authority.holds(&ravi, true).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].group_id, all[1].group_id);
        // Both offer what the group offers.
        for h in &all {
            assert_eq!(h.kind, HoldKind::DeletedTarget, "{}", h.reason);
            assert_eq!(h.actions, vec!["restore_and_apply", "discard"]);
        }
        let joined = all.iter().find(|h| h.reason.starts_with("Held with your earlier change")).expect("joined");
        let first = all.iter().find(|h| h.id != joined.id).unwrap();
        assert_eq!(changes_to_review(&dev.copy).unwrap().needs_decision.len(), 1);
        let wrong = dev.copy.resolve(&joined.id, &ResolveRequest { resolution: Resolution::ApplyMine, confirm: None });
        assert!(matches!(wrong, Err(CallError::Sync(ref e)) if e.code == "invalid"), "{wrong:?}");
        let id = if through_joined { &joined.id } else { &first.id };
        let out = dev
            .copy
            .resolve(id, &ResolveRequest { resolution: Resolution::RestoreAndApply, confirm: None })
            .unwrap_or_else(|e| panic!("through the joined hold: {through_joined}: {e:?}"));
        assert_eq!(out.hold.resolution.as_deref(), Some("restore_and_apply"));
        let row = auth.row(&t);
        assert!(row["deleted_at"].is_null());
        assert_eq!(row["assignee_id"], json!(ravi));
        assert_eq!(row["planned_start"], "2027-06-14");
        assert!(auth.authority.holds(&ravi, true).unwrap().is_empty());
        assert_eq!(auth.count("SELECT count(*) FROM activity_event WHERE action = 'restored'"), 1);
    }
}

#[test]
fn apply_without_conflicts_leaves_a_joined_change_as_theirs() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let ids = dated(&auth, &web, 3);
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("move_tasks", json!({"ids": ids, "days": 2}));
    dev.submit("move_task", json!({"id": ids[1], "planned_start": "2027-06-21", "planned_end": "2027-06-22"}));
    auth.edit(&auth.owner, &ids[1], json!({"planned_start": "2027-06-14", "planned_end": "2027-06-15"}));
    dev.offline(false);
    assert_eq!(dev.sync().held, 2);
    let all = auth.authority.holds(&ravi, true).unwrap();
    assert_eq!(all[0].group_id, all[1].group_id);
    let joined = all.iter().find(|h| h.reason.starts_with("Held with your earlier change")).expect("joined");
    assert_eq!(joined.actions, vec!["apply_all", "apply_without_conflicts", "discard"]);
    let out = dev
        .copy
        .resolve(&joined.id, &ResolveRequest { resolution: Resolution::ApplyWithoutConflicts, confirm: None })
        .unwrap();
    assert_eq!(out.hold.resolution.as_deref(), Some("apply_without_conflicts"));
    assert_eq!(auth.row(&ids[0])["planned_start"], "2027-06-09");
    assert_eq!(auth.row(&ids[1])["planned_start"], "2027-06-14");
    assert_eq!(auth.row(&ids[2])["planned_start"], "2027-06-09");
    assert!(auth.authority.holds(&ravi, true).unwrap().is_empty());
}

#[test]
fn a_resolution_shows_at_once_while_other_commands_are_pending() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let a = dated(&auth, &web, 1).remove(0);
    let b = auth.task(&web, "B", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("move_task", json!({"id": a, "planned_start": "2027-06-10", "planned_end": "2027-06-11"}));
    let rename = dev.submit("update_task", json!({"id": b, "patch": {"title": "B renamed"}}));
    auth.edit(&auth.owner, &a, json!({"planned_start": "2027-06-20", "planned_end": "2027-06-21"}));
    // The host keeps being busy for the rename, so the view stays on the
    // working copy.
    auth.busy.lock().unwrap().insert(rename.client_op_id().to_string());
    dev.offline(false);
    let r = dev.sync();
    assert_eq!((r.held, r.retry), (1, 1), "{r:?}");
    assert_eq!(dev.task(&a)["planned_start"], "2027-06-20");
    let hold = changes_to_review(&dev.copy).unwrap().needs_decision.remove(0);
    dev.copy.resolve(&hold.id, &ResolveRequest { resolution: Resolution::ApplyMine, confirm: None }).unwrap();
    assert_eq!(auth.row(&a)["planned_start"], "2027-06-10");
    assert_eq!(dev.task(&a)["planned_start"], "2027-06-10");
    assert_eq!(dev.task(&b)["title"], "B renamed");
    // S1's next step pulls nothing new; the view keeps it.
    assert_eq!(dev.sync().retry, 1);
    assert_eq!(dev.task(&a)["planned_start"], "2027-06-10");
}

#[test]
fn only_the_holds_person_resolves() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let mia = auth.add_person("Mia");
    let web = auth.project("WEB", false);
    let t = dated(&auth, &web, 1).remove(0);
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    dev.submit("move_task", json!({"id": t, "planned_start": "2027-06-10", "planned_end": "2027-06-11"}));
    auth.edit(&auth.owner, &t, json!({"planned_start": "2027-06-20", "planned_end": "2027-06-21"}));
    dev.offline(false);
    dev.sync();
    let hold = auth.authority.holds(&ravi, true).unwrap().remove(0);
    let e = auth
        .authority
        .resolve(&mia, &hold.id, &ResolveRequest { resolution: Resolution::ApplyMine, confirm: None })
        .unwrap_err();
    assert_eq!(e.code, "not_found");
    assert!(auth.authority.holds(&mia, true).unwrap().is_empty());
    assert_eq!(auth.authority.holds(&ravi, true).unwrap().len(), 1);
}

/// Stands in for S1's device check and the server's session lookup: the
/// test names the person in a header.
struct TestAuth(DeviceIdentity);

impl CallerAuth for TestAuth {
    fn device(&self, _app: &App, h: &HeaderMap) -> Result<DeviceIdentity, SyncError> {
        match h.get("authorization").and_then(|v| v.to_str().ok()) {
            Some("Bearer crwd_test") => Ok(self.0.clone()),
            _ => Err(SyncError::new(401, "unauthorized", "Sign in to this team again.")),
        }
    }
    fn person(&self, app: &App, h: &HeaderMap) -> Result<String, SyncError> {
        match h.get("x-test-session").and_then(|v| v.to_str().ok()) {
            Some(u) => Ok(u.to_string()),
            None => self.device(app, h).map(|d| d.user_id),
        }
    }
}

async fn call(router: &axum::Router, method: &str, path: &str, headers: &[(&str, &str)], body: Value) -> (u16, Value) {
    let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let res = router.clone().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = res.status().as_u16();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread")]
async fn resolve_from_a_browser_session() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = dated(&auth, &web, 1).remove(0);
    let identity = DeviceIdentity {
        device_id: "dev-1".into(),
        user_id: ravi.clone(),
        name: "Ravi's ThinkPad".into(),
        level: "read_edit".into(),
    };
    let lockdir = tempfile::tempdir().unwrap();
    let lock = Arc::new(teambrew_core::ops::DataLock::try_acquire(lockdir.path()).unwrap());
    let app = Arc::new(
        App::new(
            Mode::Normal(auth.svc.clone()),
            0,
            "s".into(),
            lock,
            teambrew_core::config::Storage::inspect(lockdir.path()),
        )
        .with_kind(AppKind::Server),
    );
    *app.slices.sync_s2.auth.write().unwrap() = Some(Arc::new(TestAuth(identity)));
    let router = teambrew_core::features::sync_s2::routes().with_state(app.clone());
    let dev_h = [("authorization", "Bearer crwd_test"), ("crewline-sync-protocol", "2")];

    // A push from the device, held because Asha moved the task meanwhile.
    auth.edit(&auth.owner, &t, json!({"planned_start": "2027-06-20", "planned_end": "2027-06-21"}));
    let push = json!({"client_id": "c-1", "commands": [{
        "device_seq": 1, "client_op_id": "op-1", "cmd": "move_task", "cmd_v": 1,
        "args": {"id": t, "planned_start": "2027-06-10", "planned_end": "2027-06-11"},
        "base": {format!("task:{t}"): {"planned_start": "2027-06-07", "planned_end": "2027-06-08", "deleted_at": null}},
        "seen_row_seq": {format!("task:{t}"): 1}, "client_at": "2026-12-18T09:14:03.511Z"}]});
    let (s, v) = call(&router, "POST", "/api/sync/v1/push", &dev_h, push.clone()).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["results"][0]["status"], "held");
    assert_eq!(v["last_device_seq"], 1);
    // The same push again is answered from its receipt.
    let (_, again) = call(&router, "POST", "/api/sync/v1/push", &dev_h, push).await;
    assert_eq!(again["results"][0]["replayed"], true);
    // A device on protocol 1 gets 426, and no token gets 401.
    let (s, v) = call(
        &router,
        "GET",
        "/api/sync/v1/holds",
        &[("authorization", "Bearer crwd_test"), ("crewline-sync-protocol", "1")],
        Value::Null,
    )
    .await;
    assert_eq!((s, v["code"].as_str()), (426, Some("update_needed")));
    let (s, _) = call(&router, "GET", "/api/sync/v1/holds", &[("crewline-sync-protocol", "2")], Value::Null).await;
    assert_eq!(s, 401);

    // Ravi settles it from a browser.
    let web_h = [("x-test-session", ravi.as_str()), ("crewline-sync-protocol", "2")];
    let (s, v) = call(&router, "GET", "/api/sync/v1/holds?state=open", &web_h, Value::Null).await;
    assert_eq!(s, 200);
    let id = v["holds"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(v["holds"][0]["device"]["name"], "Ravi's ThinkPad");
    let (s, v) =
        call(&router, "POST", &format!("/api/sync/v1/holds/{id}/resolve"), &web_h, json!({"resolution": "apply_mine"}))
            .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["hold"]["resolution"], "apply_mine");
    assert_eq!(auth.row(&t)["planned_start"], "2027-06-10");
    // A resolution the kind does not offer is invalid.
    let (s, v) =
        call(&router, "POST", &format!("/api/sync/v1/holds/{id}/resolve"), &web_h, json!({"resolution": "apply_all"}))
            .await;
    assert_eq!(
        (s, v["hold"]["resolution"].as_str()),
        (200, Some("apply_mine")),
        "already resolved answers its resolution"
    );
    // Not served by a desktop app.
    let lockdir2 = tempfile::tempdir().unwrap();
    let lock2 = Arc::new(teambrew_core::ops::DataLock::try_acquire(lockdir2.path()).unwrap());
    let desk = Arc::new(App::new(
        Mode::Normal(auth.svc.clone()),
        0,
        "s".into(),
        lock2,
        teambrew_core::config::Storage::inspect(lockdir2.path()),
    ));
    let r2 = teambrew_core::features::sync_s2::routes().with_state(desk);
    let (s, _) = call(&r2, "GET", "/api/sync/v1/holds", &dev_h, Value::Null).await;
    assert_eq!(s, 404);
}
