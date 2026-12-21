//! History's "Revert event N" (plan, section 5 and D22): new events, never
//! an edited log, with the later-change warning.

mod common;

use serde_json::{Map, json};
use teambrew_core::Error;
use teambrew_core::features::team::service::{board, comments, people};
use teambrew_core::features::team::{self, RevertOutcome};
use teambrew_core::service::label::{self, NewLabel};
use teambrew_core::service::project::{self, NewProject};
use teambrew_core::service::task::{self, NewTask};
use teambrew_core::service::{Actor, Service, Via, query};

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
            people::create(
                w,
                &people::NewPerson { name: "Mei Chen".into(), email: None, colour: None, ..Default::default() },
            )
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
    // Reverting the create deletes it, with its subtasks, as "Delete task"
    // does. The subtask came later, so it is named first.
    let out = revert(svc, a, &created, false, false);
    assert!(!out.reverted);
    assert_eq!(out.conflicts.len(), 1, "{:?}", out.conflicts);
    assert_eq!(out.conflicts[0]["field"], "subtask");
    assert_eq!(out.conflicts[0]["entity_id"], json!(sub));
    assert!(svc.store().read(|c| query::task(c, &sub)).unwrap().deleted_at.is_none());
    let out = revert(svc, a, &created, false, true);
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
        .command(a, None, |w| {
            people::create(
                w,
                &people::NewPerson { name: "Mei".into(), email: None, colour: None, ..Default::default() },
            )
        })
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
    let rows = svc.store().read(|c| teambrew_core::features::team::query::audit(c, &Default::default())).unwrap();
    let r = rows.iter().find(|r| r.event.batch_id == out.batch_id).unwrap();
    assert_eq!(r.reverts_event_id.as_deref(), Some(ev.as_str()));
    let orig = rows.iter().find(|r| r.event.id == ev).unwrap();
    assert_eq!(orig.reverted_by_batch, out.batch_id);
    // Export carries both formats.
    let all = svc.store().read(|c| teambrew_core::features::team::query::export_rows(c, &Default::default())).unwrap();
    let csv = teambrew_core::features::team::query::to_csv(&all);
    assert!(csv.starts_with("seq,event_id,at,project") && csv.contains("\"reverted\""));
    let jl = teambrew_core::features::team::query::to_json_lines(&all).unwrap();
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
    use teambrew_core::features::team::service::board;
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

fn person(svc: &Service, a: &Actor, name: &str, email: Option<&str>) -> String {
    svc.command(a, None, |w| {
        people::create(
            w,
            &people::NewPerson {
                name: name.into(),
                email: email.map(str::to_string),
                colour: None,
                ..Default::default()
            },
        )
    })
    .unwrap()
}

fn deleted(svc: &Service, t: &str) -> bool {
    svc.store().read(|c| query::task(c, t)).unwrap().deleted_at.is_some()
}

#[test]
fn a_batch_revert_never_restores_a_subtask_under_a_deleted_parent() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let p = proj(svc, a, "WEB");
    let top = new_task(svc, a, &p, "Launch", json!({}));
    let s1 = new_task(svc, a, &p, "Pages", json!({"parent_id": top}));
    let s1a = new_task(svc, a, &p, "Home page", json!({"parent_id": s1}));
    svc.command(a, None, |w| task::delete(w, &s1)).unwrap();
    let (_, s1_deleted) = last_event(svc);
    svc.command(a, None, |w| task::delete(w, &top)).unwrap();

    let before = count(svc);
    for batch in [false, true] {
        let e = svc.command(a, None, |w| team::revert(w, &s1_deleted, batch, true)).err().unwrap();
        assert!(matches!(&e, Error::Refused(m) if m.contains("parent")), "batch {batch}: {e:?}");
    }
    assert_eq!(count(svc), before, "a refused revert writes nothing");
    assert!(deleted(svc, &s1) && deleted(svc, &s1a));

    // With the parent back, the batch comes back whole.
    svc.command(a, None, |w| task::restore(w, &top)).unwrap();
    let out = revert(svc, a, &s1_deleted, true, true);
    assert!(out.reverted, "{out:?}");
    assert!(!deleted(svc, &s1) && !deleted(svc, &s1a));
}

#[test]
fn a_revert_keeps_each_entitys_own_rules() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let me = a.user_id.clone().unwrap();
    let p = proj(svc, a, "WEB");

    // Label names stay unique in the project.
    let bug = svc.command(a, None, |w| label::create(w, &p, &NewLabel { name: "Bug".into(), colour: None })).unwrap();
    svc.command(a, None, |w| label::update(w, &bug, json!({"name": "Defect"}).as_object().unwrap())).unwrap();
    let (_, renamed) = last_event(svc);
    svc.command(a, None, |w| label::create(w, &p, &NewLabel { name: "Bug".into(), colour: None })).unwrap();
    let e = svc.command(a, None, |w| team::revert(w, &renamed, false, true)).err().unwrap();
    assert!(matches!(&e, Error::Conflict(m) if m.contains("label called Bug")), "{e:?}");

    // A removed person is not assigned again, nor put back as a watcher.
    let bea = person(svc, a, "Bea", None);
    let t = new_task(svc, a, &p, "Copy", json!({"assignee_id": bea, "watchers": [bea, me]}));
    patch(svc, a, &t, json!({"assignee_id": null, "watchers": [me]}));
    let (_, cleared) = last_event(svc);
    svc.command(a, None, |w| people::set_deleted(w, &bea, true)).unwrap();
    let e = svc.command(a, None, |w| team::revert(w, &cleared, false, true)).err().unwrap();
    assert!(matches!(&e, Error::Refused(m) if m.contains("not in this workspace")), "{e:?}");
    let now = svc.store().read(|c| query::task(c, &t)).unwrap();
    assert!(now.assignee_id.is_none());
    let t2 = new_task(svc, a, &p, "Images", json!({}));
    let cy = person(svc, a, "Cy", None);
    patch(svc, a, &t2, json!({"watchers": [cy, me]}));
    patch(svc, a, &t2, json!({"watchers": [me]}));
    let (_, unwatched) = last_event(svc);
    svc.command(a, None, |w| people::set_deleted(w, &cy, true)).unwrap();
    let out = revert(svc, a, &unwatched, false, true);
    assert!(!out.reverted, "{out:?}");
    assert_eq!(svc.store().read(|c| query::task(c, &t2)).unwrap().watchers, json!([me]));

    // Emails stay unique among people.
    let tom = person(svc, a, "Tom", Some("tom@example.com"));
    svc.command(a, None, |w| people::update(w, &tom, json!({"email": "tom@example.org"}).as_object().unwrap()))
        .unwrap();
    let (_, moved_email) = last_event(svc);
    person(svc, a, "Other Tom", Some("tom@example.com"));
    let e = svc.command(a, None, |w| team::revert(w, &moved_email, false, true)).err().unwrap();
    assert!(matches!(&e, Error::Conflict(m) if m.contains("tom@example.com")), "{e:?}");
}

#[test]
fn a_removed_person_never_blocks_watching_or_editing_a_comment() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let me = a.user_id.clone().unwrap();
    let p = proj(svc, a, "WEB");
    let cy = person(svc, a, "Cy", None);
    let zed = person(svc, a, "Zed", None);
    let dee = person(svc, a, "Dee", None);
    let t = new_task(svc, a, &p, "Copy", json!({"assignee_id": cy}));
    svc.command(a, None, |w| board::set_watching(w, &t, &cy, true)).unwrap();
    let c = svc.command(a, None, |w| comments::add(w, &t, &format!("hi <@{cy}>"))).unwrap();
    svc.command(a, None, |w| people::set_deleted(w, &cy, true)).unwrap();
    svc.command(a, None, |w| people::set_deleted(w, &zed, true)).unwrap();

    svc.command(a, None, |w| board::set_watching(w, &t, &me, true)).unwrap();
    svc.command(a, None, |w| board::set_watching(w, &t, &dee, true)).unwrap();
    svc.command(a, None, |w| board::set_watching(w, &t, &me, false)).unwrap();
    assert_eq!(svc.store().read(|c| query::task(c, &t)).unwrap().watchers, json!([cy, dee]));
    // Saving the task with its removed assignee unchanged is fine; assigning
    // a removed person is not.
    patch(svc, a, &t, json!({"assignee_id": cy, "title": "Copy, final"}));
    let e = svc.command(a, None, |w| task::update(w, &t, json!({"assignee_id": zed}).as_object().unwrap())).err();
    assert!(e.is_some());
    let e = svc.command(a, None, |w| board::set_watching(w, &t, &zed, true)).err();
    assert!(e.is_some(), "a removed person can't start watching");
    svc.command(a, None, |w| board::set_watching(w, &t, &cy, false)).unwrap();

    // The comment keeps its mention; a new one must be someone still here.
    svc.command(a, None, |w| comments::edit(w, &c, &format!("hi <@{cy}>, see above"))).unwrap();
    let e = svc.command(a, None, |w| comments::edit(w, &c, &format!("hi <@{cy}> <@{zed}>"))).err().unwrap();
    assert!(matches!(&e, Error::Invalid(m) if m.contains("mentioned")), "{e:?}");
}

#[test]
fn comment_events_follow_their_task_and_only_the_author_reverts_them() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let aa = proj(svc, a, "AA");
    let bb = proj(svc, a, "BB");
    let t = new_task(svc, a, &aa, "Copy", json!({}));
    let c = svc.command(a, None, |w| comments::add(w, &t, "first")).unwrap();
    let (_, commented) = last_event(svc);
    svc.command(a, None, |w| task::move_to_project(w, &t, &bb)).unwrap();
    let last_project = || -> Option<String> {
        svc.store()
            .read(|c| {
                Ok(c.query_row("SELECT project_id FROM activity_event ORDER BY seq DESC LIMIT 1", [], |r| r.get(0))?)
            })
            .unwrap()
    };
    svc.command(a, None, |w| comments::edit(w, &c, "second")).unwrap();
    assert_eq!(last_project().as_deref(), Some(bb.as_str()));
    let (_, edited) = last_event(svc);

    // Someone else can't revert the author's comment or its edit.
    let mei = person(svc, a, "Mei", None);
    let as_mei = Actor { user_id: Some(mei), via: Via::Web, agent: None };
    for ev in [&commented, &edited] {
        let e = svc.command(&as_mei, None, |w| team::revert(w, ev, false, true)).err().unwrap();
        assert!(matches!(&e, Error::Refused(m) if m.contains("wrote")), "{e:?}");
    }
    let out = revert(svc, a, &edited, false, true);
    assert!(out.reverted);
    assert_eq!(last_project().as_deref(), Some(bb.as_str()));
    svc.command(a, None, |w| comments::delete(w, &c)).unwrap();
    assert_eq!(last_project().as_deref(), Some(bb.as_str()));
}

#[test]
fn people_routes_leave_sign_in_accounts_to_their_holders() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let owner = a.user_id.clone().unwrap();
    let mei = person(svc, a, "Mei", None);
    let as_mei = Actor { user_id: Some(mei.clone()), via: Via::Web, agent: None };
    let e = svc
        .command(&as_mei, None, |w| people::update(w, &owner, json!({"email": "x@y.z"}).as_object().unwrap()))
        .err()
        .unwrap();
    assert!(matches!(e, Error::Refused(_)), "{e:?}");
    // The owner edits their own row.
    svc.command(a, None, |w| people::update(w, &owner, json!({"email": "me@example.com"}).as_object().unwrap()))
        .unwrap();
    // A person who signs in is neither edited nor removed here by someone else.
    let sam = person(svc, a, "Sam", None);
    svc.store().write(|tx| Ok(tx.execute("UPDATE user SET can_sign_in = 1 WHERE id = ?1", [&sam])?)).unwrap();
    let e = svc.command(a, None, |w| people::update(w, &sam, json!({"name": "Samuel"}).as_object().unwrap())).err();
    assert!(matches!(e, Some(Error::Refused(_))), "{e:?}");
    let e = svc.command(a, None, |w| people::set_deleted(w, &sam, true)).err();
    assert!(matches!(e, Some(Error::Refused(_))), "{e:?}");
}

#[test]
fn a_revert_never_puts_a_task_under_a_deleted_parent() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let p = proj(svc, a, "WEB");
    let top = new_task(svc, a, &p, "Launch", json!({}));
    let sub = new_task(svc, a, &p, "Pages", json!({"parent_id": top}));
    patch(svc, a, &sub, json!({"parent_id": null}));
    let (_, unparented) = last_event(svc);
    svc.command(a, None, |w| task::delete(w, &top)).unwrap();
    let e = svc.command(a, None, |w| team::revert(w, &unparented, false, true)).err().unwrap();
    assert!(matches!(&e, Error::Refused(m) if m.contains("parent")), "{e:?}");
    assert!(svc.store().read(|c| query::task(c, &sub)).unwrap().parent_id.is_none());
}

#[test]
fn reverting_a_create_names_the_subtasks_it_would_delete() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let p = proj(svc, a, "WEB");
    let parent = new_task(svc, a, &p, "Parent3", json!({}));
    let (_, created) = last_event(svc);
    // Someone else adds a subtask later and works on it.
    let mei = person(svc, a, "Mei Chen", None);
    let as_mei = Actor { user_id: Some(mei), via: Via::Web, agent: None };
    let child = new_task(svc, &as_mei, &p, "Child3 with work", json!({"parent_id": parent}));
    patch(svc, &as_mei, &child, json!({"description": "Notes from the call"}));
    let (last_seq, _) = last_event(svc);
    // A deleted subtask stays deleted and needs no warning.
    let gone = new_task(svc, a, &p, "Dropped", json!({"parent_id": parent}));
    svc.command(a, None, |w| task::delete(w, &gone)).unwrap();

    let before = count(svc);
    let out = revert(svc, a, &created, false, false);
    assert!(!out.reverted && out.batch_id.is_none());
    assert_eq!(out.conflicts.len(), 1, "{:?}", out.conflicts);
    let c = &out.conflicts[0];
    assert_eq!((c["field"].as_str(), c["entity_key"].as_str()), (Some("subtask"), Some("WEB-2")));
    assert_eq!(c["current"], json!("Child3 with work"));
    assert_eq!(c["restore_to"], json!("deleted"));
    assert_eq!(c["changed_by"], json!("Mei Chen"));
    assert_eq!(c["changed_in"], json!(last_seq));
    assert_eq!(count(svc), before, "a warning writes nothing");
    assert!(!deleted(svc, &child));
    // Revert anyway: the subtask goes with it.
    assert!(revert(svc, a, &created, false, true).reverted);
    assert!(deleted(svc, &parent) && deleted(svc, &child));

    // Made in one batch with its subtask: undoing the batch warns of nothing.
    let (top, sub) = svc
        .command(a, None, |w| {
            let top = task::create(w, &p, &NewTask { title: "Launch".into(), rest: Map::new() })?;
            let rest = json!({"parent_id": top}).as_object().unwrap().clone();
            let sub = task::create(w, &p, &NewTask { title: "Pages".into(), rest })?;
            Ok((top, sub))
        })
        .unwrap();
    let top_created: String = svc
        .store()
        .read(|c| {
            Ok(c.query_row("SELECT id FROM activity_event WHERE entity_id = ?1 AND action = 'created'", [&top], |r| {
                r.get(0)
            })?)
        })
        .unwrap();
    let out = revert(svc, a, &top_created, true, false);
    assert!(out.reverted && out.conflicts.is_empty(), "{out:?}");
    assert!(deleted(svc, &top) && deleted(svc, &sub));
}

#[test]
fn reverting_a_move_never_puts_a_task_under_a_deleted_parent() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let web = proj(svc, a, "WEB");
    let ops = proj(svc, a, "OPS");
    let p2 = new_task(svc, a, &web, "P2", json!({}));
    let s2 = new_task(svc, a, &web, "S2", json!({"parent_id": p2}));
    svc.command(a, None, |w| task::move_to_project(w, &s2, &ops)).unwrap();
    let (_, moved) = last_event(svc);
    svc.command(a, None, |w| task::delete(w, &p2)).unwrap();

    let before = count(svc);
    for batch in [false, true] {
        let e = svc.command(a, None, |w| team::revert(w, &moved, batch, true)).err().unwrap();
        assert!(matches!(&e, Error::Refused(m) if m.contains("parent")), "batch {batch}: {e:?}");
    }
    assert_eq!(count(svc), before, "a refused revert writes nothing");
    let s = svc.store().read(|c| query::task(c, &s2)).unwrap();
    assert_eq!((s.key.as_str(), s.parent_id.as_deref(), s.deleted_at.is_none()), ("OPS-1", None, true));

    // With the parent back, the move reverts under it.
    svc.command(a, None, |w| task::restore(w, &p2)).unwrap();
    assert!(revert(svc, a, &moved, false, true).reverted);
    let s = svc.store().read(|c| query::task(c, &s2)).unwrap();
    assert_eq!((s.key.as_str(), s.parent_id.as_deref()), ("WEB-2", Some(p2.as_str())));
}

#[test]
fn a_revert_never_edits_a_deleted_row() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let web = proj(svc, a, "WEB");
    let ops = proj(svc, a, "OPS");
    let t = new_task(svc, a, &web, "Wireframes", json!({}));
    patch(svc, a, &t, json!({"title": "Wireframes v2", "assignee_id": a.user_id}));
    let (_, renamed_task) = last_event(svc);
    svc.command(a, None, |w| task::delete(w, &t)).unwrap();
    svc.command(a, None, |w| project::update(w, &ops, json!({"name": "Operations"}).as_object().unwrap())).unwrap();
    let (_, renamed_project) = last_event(svc);
    svc.command(a, None, |w| project::set_deleted(w, &ops, true)).unwrap();
    let tom = person(svc, a, "Tom", None);
    svc.command(a, None, |w| people::update(w, &tom, json!({"name": "Thomas"}).as_object().unwrap())).unwrap();
    let (_, renamed_person) = last_event(svc);
    svc.command(a, None, |w| people::set_deleted(w, &tom, true)).unwrap();

    let before = count(svc);
    for (ev, says) in [
        (&renamed_task, "Restore WEB-1"),
        (&renamed_project, "Restore the project"),
        (&renamed_person, "Restore this person"),
    ] {
        for confirm in [false, true] {
            let e = svc.command(a, None, |w| team::revert(w, ev, false, confirm)).err().unwrap();
            assert!(matches!(&e, Error::Refused(m) if m.contains(says)), "{says}: {e:?}");
        }
    }
    assert_eq!(count(svc), before, "a refused revert writes nothing");
    assert_eq!(svc.store().read(|c| query::task(c, &t)).unwrap().title, "Wireframes v2");

    // A change made to a row that was already deleted (a label taken off a
    // deleted task) is undone on it, so the label comes back whole.
    let l = svc.command(a, None, |w| label::create(w, &web, &NewLabel { name: "Copy".into(), colour: None })).unwrap();
    let u = new_task(svc, a, &web, "Old copy", json!({"labels": [l]}));
    svc.command(a, None, |w| task::delete(w, &u)).unwrap();
    svc.command(a, None, |w| label::delete(w, &l)).unwrap();
    assert_eq!(svc.store().read(|c| query::task(c, &u)).unwrap().labels, json!([]));
    let (_, label_deleted) = last_event(svc);
    assert!(revert(svc, a, &label_deleted, true, false).reverted);
    let back = svc.store().read(|c| query::task(c, &u)).unwrap();
    assert_eq!((back.labels, back.deleted_at.is_some()), (json!([l]), true));
}

#[test]
fn reverting_a_restore_names_the_subtasks_added_since() {
    let ws = common::workspace();
    let (svc, a) = (&ws.svc, &ws.owner);
    let p = proj(svc, a, "WEB");
    let top = new_task(svc, a, &p, "Launch", json!({}));
    let old_sub = new_task(svc, a, &p, "Pages", json!({"parent_id": top}));
    svc.command(a, None, |w| task::delete(w, &top)).unwrap();
    svc.command(a, None, |w| task::restore(w, &top)).unwrap();
    let restored: String = svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT id FROM activity_event WHERE entity_id = ?1 AND action = 'restored'",
                [&top],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    // The batch that brought both back undoes without a warning...
    let out = revert(svc, a, &restored, true, false);
    assert!(out.reverted && out.conflicts.is_empty(), "{out:?}");
    assert!(deleted(svc, &top) && deleted(svc, &old_sub));
    svc.command(a, None, |w| task::restore(w, &top)).unwrap();
    let (_, again) = svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT seq, id FROM activity_event WHERE entity_id = ?1 AND action = 'restored' ORDER BY seq DESC LIMIT 1",
                [&top],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )?)
        })
        .unwrap();
    // ...but a subtask added after the restore is named first.
    let late = new_task(svc, a, &p, "Press kit", json!({"parent_id": top}));
    let out = revert(svc, a, &again, true, false);
    assert!(!out.reverted);
    assert_eq!(out.conflicts.len(), 1, "{:?}", out.conflicts);
    assert_eq!(
        (out.conflicts[0]["field"].as_str(), out.conflicts[0]["entity_id"].as_str()),
        (Some("subtask"), Some(late.as_str()))
    );
    assert!(!deleted(svc, &late));
    assert!(revert(svc, a, &again, true, true).reverted);
    assert!(deleted(svc, &top) && deleted(svc, &old_sub) && deleted(svc, &late));
}
