//! History's "Revert event N" (plan, section 5 and D22): new events, never
//! an edited log, with the later-change warning.

mod common;

use crewline_core::features::team::{self, RevertOutcome};
use crewline_core::service::label::{self, NewLabel};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Service, Via, query};
use crewline_core::{Error, features::team::service::people};
use serde_json::{Map, json};

fn proj(svc: &Service, a: &Actor, key: &str) -> String {
    svc.command(a, None, |w| {
        project::create(
            w,
            &NewProject {
                key: key.into(),
                name: format!("{key} project"),
                colour: None,
                description: None,
                status: None,
            },
        )
    })
    .unwrap()
}

fn new_task(svc: &Service, a: &Actor, p: &str, title: &str, rest: serde_json::Value) -> String {
    svc.command(a, None, |w| {
        task::create(w, p, &NewTask { title: title.into(), rest: rest.as_object().unwrap().clone() })
    })
    .unwrap()
}

fn patch(svc: &Service, a: &Actor, t: &str, p: serde_json::Value) {
    svc.command(a, None, |w| task::update(w, t, p.as_object().unwrap())).unwrap();
}

fn last_event(svc: &Service) -> (i64, String) {
    svc.store()
        .read(|c| {
            Ok(c.query_row("SELECT seq, id FROM activity_event ORDER BY seq DESC LIMIT 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?)
        })
        .unwrap()
}

fn revert(svc: &Service, a: &Actor, id: &str, batch: bool, confirm: bool) -> RevertOutcome {
    svc.command(a, None, |w| team::revert(w, id, batch, confirm)).unwrap()
}

fn count(svc: &Service) -> i64 {
    svc.store().read(|c| Ok(c.query_row("SELECT count(*) FROM activity_event", [], |r| r.get(0))?)).unwrap()
}

#[test]
fn a_field_change_reverts_and_warns_about_later_changes() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let p = proj(svc, a, "WEB");
    let t = new_task(svc, a, &p, "Wireframes", json!({"planned_end": "2026-12-18"}));
    patch(svc, a, &t, json!({"planned_end": "2026-12-21"}));
    let (seq1, first) = last_event(svc);
    // Someone else moves it again.
    let mei = svc
        .command(a, None, |w| {
            people::create(w, &people::NewPerson { name: "Mei Chen".into(), email: None, colour: None })
        })
        .unwrap();
    let as_mei = Actor { user_id: Some(mei), via: Via::Web, agent: None };
    patch(svc, &as_mei, &t, json!({"planned_end": "2026-12-23"}));

    // Without confirm: a conflict, and nothing written.
    let before = count(svc);
    let out = revert(svc, a, &first, false, false);
    assert!(!out.reverted);
    assert_eq!(out.conflicts.len(), 1);
    let c = &out.conflicts[0];
    assert_eq!((c["field"].as_str(), c["current"].as_str()), (Some("planned_end"), Some("2026-12-23")));
    assert_eq!(c["restore_to"].as_str(), Some("2026-12-18"));
    assert_eq!(c["changed_by"].as_str(), Some("Mei Chen"));
    assert_eq!(count(svc), before, "a refused revert writes nothing");

    // Revert anyway: a new event, the log untouched.
    let out = revert(svc, a, &seq1.to_string(), false, true);
    assert!(out.reverted && out.batch_id.is_some());
    let now = svc.store().read(|c| query::task(c, &t)).unwrap();
    assert_eq!(now.planned_end.as_deref(), Some("2026-12-18"));
    let ev = svc.store().read(|c| query::task_history(c, &t)).unwrap();
    assert_eq!(ev[0].action, "reverted");
    assert_eq!(ev[0].changes[0]["old"], json!("2026-12-23"));
    assert_eq!(ev[0].changes[0]["new"], json!("2026-12-18"));
    // Reverting the revert puts it back.
    let (_, rid) = last_event(svc);
    let out = revert(svc, a, &rid, false, false);
    assert!(out.reverted && out.conflicts.is_empty());
    assert_eq!(svc.store().read(|c| query::task(c, &t)).unwrap().planned_end.as_deref(), Some("2026-12-23"));
}

#[test]
fn created_deleted_and_restored_rows() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let p = proj(svc, a, "WEB");
    let parent = new_task(svc, a, &p, "Audit", json!({}));
    let sub = new_task(svc, a, &p, "List pages", json!({"parent_id": parent}));
    let created: String = svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT id FROM activity_event WHERE entity_id = ?1 AND action = 'created'",
                [&parent],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    // Reverting the create deletes it, with its subtasks, as "Delete task" does.
    let out = revert(svc, a, &created, false, false);
    assert!(out.reverted);
    assert!(svc.store().read(|c| query::task(c, &sub)).unwrap().deleted_at.is_some());
    // Revert that delete as a batch: both come back.
    let (_, del) = last_event(svc);
    let out = revert(svc, a, &del, true, false);
    assert!(out.reverted, "{:?}", out.message);
    assert!(svc.store().read(|c| query::task(c, &parent)).unwrap().deleted_at.is_none());
    assert!(svc.store().read(|c| query::task(c, &sub)).unwrap().deleted_at.is_none());
    // A second revert of the same delete has nothing left to do.
    let out = revert(svc, a, &del, true, false);
    assert!(!out.reverted && out.message.is_some());
    // An edit after creation shows as a conflict before deleting.
    patch(svc, a, &sub, json!({"title": "List every page"}));
    let created_sub: String = svc
        .store()
        .read(|c| {
            Ok(c.query_row("SELECT id FROM activity_event WHERE entity_id = ?1 AND action = 'created'", [&sub], |r| {
                r.get(0)
            })?)
        })
        .unwrap();
    let out = revert(svc, a, &created_sub, false, false);
    assert!(!out.reverted && out.conflicts.iter().any(|c| c["field"] == "title"));
}

#[test]
fn a_move_goes_back_with_its_old_key_in_both_feeds() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let web = proj(svc, a, "WEB");
    let app = proj(svc, a, "APP");
    new_task(svc, a, &app, "Beta", json!({}));
    let t = new_task(svc, a, &web, "Store listing", json!({"status": "in_progress"}));
    let sub = new_task(svc, a, &web, "Screenshots", json!({"parent_id": t}));
    let l = svc.command(a, None, |w| label::create(w, &web, &NewLabel { name: "Copy".into(), colour: None })).unwrap();
    patch(svc, a, &t, json!({"labels": [l]}));
    svc.command(a, None, |w| task::move_to_project(w, &t, &app)).unwrap();
    assert_eq!(svc.store().read(|c| query::task(c, &t)).unwrap().key, "APP-2");
    let (_, mv) = last_event(svc);
    let out = revert(svc, a, &mv, false, false);
    assert!(out.reverted, "{:?}", out);
    let back = svc.store().read(|c| query::task(c, &t)).unwrap();
    assert_eq!(back.key, "WEB-1");
    assert_eq!(back.labels, json!([l]));
    let s = svc.store().read(|c| query::task(c, &sub)).unwrap();
    assert_eq!((s.key.as_str(), s.parent_id.as_deref()), ("WEB-2", Some(t.as_str())));
    let web_feed = svc.store().read(|c| query::project_activity(c, &web, None, 50)).unwrap();
    let app_feed = svc.store().read(|c| query::project_activity(c, &app, None, 50)).unwrap();
    let batch = out.batch_id.unwrap();
    assert_eq!(web_feed.iter().filter(|e| e.batch_id.as_deref() == Some(&batch) && e.action == "moved").count(), 2);
    assert_eq!(
        app_feed.iter().filter(|e| e.batch_id.as_deref() == Some(&batch) && e.action == "left_project").count(),
        2
    );
}

#[test]
fn labels_and_watchers_revert_as_sets() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let me = a.user_id.clone().unwrap();
    let p = proj(svc, a, "WEB");
    let mei = svc
        .command(a, None, |w| people::create(w, &people::NewPerson { name: "Mei".into(), email: None, colour: None }))
        .unwrap();
    let t = new_task(svc, a, &p, "Copy", json!({}));
    let l1 = svc.command(a, None, |w| label::create(w, &p, &NewLabel { name: "One".into(), colour: None })).unwrap();
    let l2 = svc.command(a, None, |w| label::create(w, &p, &NewLabel { name: "Two".into(), colour: None })).unwrap();
    patch(svc, a, &t, json!({"labels": [l1], "watchers": [me]}));
    let (_, ev) = last_event(svc);
    // Later, someone else adds more.
    patch(svc, a, &t, json!({"labels": [l1, l2], "watchers": [me, mei]}));
    let out = revert(svc, a, &ev, false, false);
    assert!(out.reverted && out.conflicts.is_empty(), "sets never conflict: {out:?}");
    let now = svc.store().read(|c| query::task(c, &t)).unwrap();
    assert_eq!(now.labels, json!([l2]), "only what that event added is taken off");
    assert_eq!(now.watchers, json!([mei]));
}

#[test]
fn access_changes_and_workspace_setup_are_not_revertable() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let access: String = svc
        .store()
        .read(|c| Ok(c.query_row("SELECT id FROM activity_event WHERE entity_type = 'user_access'", [], |r| r.get(0))?))
        .unwrap();
    let e = svc.command(a, None, |w| team::revert(w, &access, false, true)).err().unwrap();
    assert!(matches!(e, Error::Refused(_)));
    // Setup's batch: workspace, owner and access. The owner can't be removed.
    let e = svc.command(a, None, |w| team::revert(w, &access, true, true)).err().unwrap();
    assert!(matches!(e, Error::Refused(_)), "{e:?}");
    // An unknown event.
    let e = svc.command(a, None, |w| team::revert(w, "nope", false, true)).err().unwrap();
    assert!(matches!(e, Error::NotFound(_)));
    let _ = Map::<String, serde_json::Value>::new();
}

#[test]
fn a_revert_is_linked_to_what_it_reverted() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let p = proj(svc, a, "WEB");
    let t = new_task(svc, a, &p, "Copy", json!({}));
    patch(svc, a, &t, json!({"priority": "high"}));
    let (_, ev) = last_event(svc);
    let out = revert(svc, a, &ev, false, false);
    let rows = svc.store().read(|c| crewline_core::features::team::query::audit(c, &Default::default())).unwrap();
    let r = rows.iter().find(|r| r.event.batch_id == out.batch_id).unwrap();
    assert_eq!(r.reverts_event_id.as_deref(), Some(ev.as_str()));
    let orig = rows.iter().find(|r| r.event.id == ev).unwrap();
    assert_eq!(orig.reverted_by_batch, out.batch_id);
    // Export carries both formats.
    let all = svc.store().read(|c| crewline_core::features::team::query::export_rows(c, &Default::default())).unwrap();
    let csv = crewline_core::features::team::query::to_csv(&all);
    assert!(csv.starts_with("seq,event_id,at,project") && csv.contains("\"reverted\""));
    let jl = crewline_core::features::team::query::to_json_lines(&all).unwrap();
    assert_eq!(jl.lines().count(), all.len());
}

#[test]
fn a_revert_that_would_put_the_end_before_the_start_is_refused() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let p = proj(svc, a, "WEB");
    let t = new_task(svc, a, &p, "Wireframes", json!({"planned_start": "2026-12-14", "planned_end": "2026-12-18"}));
    patch(svc, a, &t, json!({"planned_end": "2026-12-21"}));
    let (_, ev) = last_event(svc);
    patch(svc, a, &t, json!({"planned_start": "2026-12-20"}));
    let e = svc.command(a, None, |w| team::revert(w, &ev, false, true)).err().unwrap();
    assert!(matches!(e, Error::Refused(_)), "{e:?}");
    assert_eq!(svc.store().read(|c| query::task(c, &t)).unwrap().planned_end.as_deref(), Some("2026-12-21"));
}

#[test]
fn the_board_places_a_card_between_two_cards_that_share_a_key() {
    use crewline_core::features::team::service::board;
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let p = proj(svc, a, "WEB");
    let t1 = new_task(svc, a, &p, "One", json!({}));
    let t2 = new_task(svc, a, &p, "Two", json!({}));
    let t3 = new_task(svc, a, &p, "Three", json!({}));
    // The first subtask of One gets the same key as One.
    let s1 = new_task(svc, a, &p, "One, first part", json!({"parent_id": t1}));
    let order = || {
        let mut ts = svc.store().read(|c| query::tasks(c, &p, false)).unwrap();
        ts.sort_by(|x, y| x.sort_key.cmp(&y.sort_key).then(x.number.cmp(&y.number)));
        ts.into_iter().map(|t| t.id).collect::<Vec<_>>()
    };
    assert_eq!(order(), vec![t1.clone(), s1.clone(), t2.clone(), t3.clone()]);
    svc.command(a, None, |w| board::place(w, &t3, None, Some(&t1), None)).unwrap();
    assert_eq!(order(), vec![t1.clone(), t3.clone(), s1.clone(), t2.clone()]);
    // The subtask keeps its place among its own siblings.
    let s2 = new_task(svc, a, &p, "One, second part", json!({"parent_id": t1}));
    let subs: Vec<String> = order().into_iter().filter(|x| *x == s1 || *x == s2).collect();
    assert_eq!(subs, vec![s1, s2]);
}
