//! In-app notifications (plan, section 8), made from the log so a write
//! from another process notifies the same way.

mod common;

use std::sync::Arc;

use crewline_core::Error;
use crewline_core::features::team::service::{board, comments, notify, people};
use crewline_core::features::team::{self, query};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Service, Via};
use serde_json::json;

fn kinds(svc: &Service, uid: &str) -> Vec<String> {
    notify::process(svc.store()).unwrap();
    let mut k: Vec<String> =
        svc.store().read(|c| query::notifications(c, uid, false, 100)).unwrap().into_iter().map(|n| n.kind).collect();
    k.sort();
    k
}

#[test]
fn assignment_mentions_comments_and_dates() {
    let ws = common::workspace();
    let (svc, owner) = (&ws.svc, &ws.owner);
    let me = owner.user_id.clone().unwrap();
    let mei = svc
        .command(owner, None, |w| {
            people::create(
                w,
                &people::NewPerson { name: "Mei".into(), email: None, colour: None, ..Default::default() },
            )
        })
        .unwrap();
    let as_mei = Actor { user_id: Some(mei.clone()), via: Via::Web, agent: None };
    let p = svc
        .command(owner, None, |w| {
            project::create(
                w,
                &NewProject { key: "WEB".into(), name: "Web".into(), colour: None, description: None, status: None },
            )
        })
        .unwrap();
    let t = svc
        .command(owner, None, |w| task::create(w, &p, &NewTask { title: "Copy".into(), rest: Default::default() }))
        .unwrap();
    // Mei leads the project, so she may give its tasks to other people.
    svc.command(owner, None, |w| crewline_core::features::team::service::lead::set_member(w, &p, &mei, Some("lead")))
        .unwrap();
    // Notifications start from now: nothing for setup's history.
    assert!(kinds(svc, &me).is_empty());

    // Mei assigns the task to me and moves its dates: two notifications.
    svc.command(&as_mei, None, |w| task::update(w, &t, json!({"assignee_id": me}).as_object().unwrap())).unwrap();
    svc.command(&as_mei, None, |w| task::update(w, &t, json!({"planned_end": "2027-01-04"}).as_object().unwrap()))
        .unwrap();
    assert_eq!(kinds(svc, &me), vec!["assigned", "dates_moved"]);
    // My own changes never notify me.
    svc.command(owner, None, |w| task::update(w, &t, json!({"planned_end": "2027-01-05"}).as_object().unwrap()))
        .unwrap();
    assert_eq!(kinds(svc, &me).len(), 2);
    // ...unless an AI made them in my name.
    let claude = Actor { user_id: Some(me.clone()), via: Via::Mcp, agent: Some("Claude on laptop".into()) };
    svc.command(&claude, None, |w| task::update(w, &t, json!({"planned_end": "2027-01-06"}).as_object().unwrap()))
        .unwrap();
    assert_eq!(kinds(svc, &me).len(), 3);

    // A mention notifies the person mentioned; watchers hear of comments.
    svc.command(owner, None, |w| board::set_watching(w, &t, &mei, true)).unwrap();
    svc.command(&as_mei, None, |w| board::set_watching(w, &t, &me, true)).unwrap();
    svc.command(&as_mei, None, |w| comments::add(w, &t, &format!("<@{me}> have a look"))).unwrap();
    let mine = kinds(svc, &me);
    assert!(mine.contains(&"mentioned".to_string()));
    assert!(!mine.contains(&"comment".to_string()), "mentioned, so not told twice");
    svc.command(owner, None, |w| comments::add(w, &t, "Looks good")).unwrap();
    assert_eq!(kinds(svc, &mei), vec!["comment"]);

    // Turned off, a kind stops arriving.
    notify::set_enabled(svc.store(), &mei, "comment", false).unwrap();
    svc.command(owner, None, |w| comments::add(w, &t, "One more")).unwrap();
    assert_eq!(kinds(svc, &mei).len(), 1);
    let s = svc.store().read(|c| query::settings(c, &mei)).unwrap();
    assert!(!s.iter().find(|x| x.kind == "comment").unwrap().enabled);

    // Mark read.
    assert!(svc.store().read(|c| query::unread_count(c, &me)).unwrap() >= 4);
    notify::mark_read(svc.store(), &me, None).unwrap();
    assert_eq!(svc.store().read(|c| query::unread_count(c, &me)).unwrap(), 0);
    // Processing again adds nothing new.
    assert_eq!(notify::process(svc.store()).unwrap(), 0);
}

#[test]
fn due_tomorrow_and_overdue_once_each() {
    let ws = common::workspace();
    let (svc, owner) = (&ws.svc, &ws.owner);
    let me = owner.user_id.clone().unwrap();
    let p = svc
        .command(owner, None, |w| {
            project::create(
                w,
                &NewProject { key: "OPS".into(), name: "Ops".into(), colour: None, description: None, status: None },
            )
        })
        .unwrap();
    let mk = |title: &str, rest: serde_json::Value| {
        svc.command(owner, None, |w| {
            task::create(w, &p, &NewTask { title: title.into(), rest: rest.as_object().unwrap().clone() })
        })
        .unwrap()
    };
    mk("Sign the lease", json!({"assignee_id": me, "deadline": "2026-12-15"}));
    mk("Book movers", json!({"assignee_id": me, "planned_end": "2026-12-19"}));
    mk("Done already", json!({"assignee_id": me, "deadline": "2026-12-10", "status": "done"}));
    mk("Nobody's", json!({"deadline": "2026-12-10"}));
    mk("Later", json!({"assignee_id": me, "deadline": "2027-02-01"}));
    let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
    assert_eq!(notify::reminders(svc.store(), today).unwrap(), 2);
    assert_eq!(notify::reminders(svc.store(), today).unwrap(), 0, "once per due date");
    assert_eq!(kinds(svc, &me), vec!["due_tomorrow", "overdue"]);
}

#[test]
fn writes_from_another_process_notify_too() {
    let ws = common::workspace();
    let (svc, owner) = (&ws.svc, &ws.owner);
    let me = owner.user_id.clone().unwrap();
    let p = svc
        .command(owner, None, |w| {
            project::create(
                w,
                &NewProject { key: "APP".into(), name: "App".into(), colour: None, description: None, status: None },
            )
        })
        .unwrap();
    // A second store on the same file stands in for `crewline mcp`.
    let other = Service::new(Arc::new(common::open_store(&ws.path())));
    let claude = Actor { user_id: Some(me.clone()), via: Via::Mcp, agent: Some("Claude".into()) };
    other
        .command(&claude, None, |w| {
            task::create(
                w,
                &p,
                &NewTask { title: "Beta".into(), rest: json!({"assignee_id": me}).as_object().unwrap().clone() },
            )
        })
        .unwrap();
    assert_eq!(kinds(svc, &me), vec!["assigned"]);
}

#[test]
fn a_kind_turned_off_adds_nothing_until_it_is_on_again() {
    let ws = common::workspace();
    let (svc, owner) = (&ws.svc, &ws.owner);
    let me = owner.user_id.clone().unwrap();
    let p = svc
        .command(owner, None, |w| {
            project::create(
                w,
                &NewProject { key: "OPS".into(), name: "Ops".into(), colour: None, description: None, status: None },
            )
        })
        .unwrap();
    svc.command(owner, None, |w| {
        task::create(
            w,
            &p,
            &NewTask {
                title: "Sign the lease".into(),
                rest: json!({"assignee_id": me, "deadline": "2026-12-15"}).as_object().unwrap().clone(),
            },
        )
    })
    .unwrap();
    let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 18).unwrap();
    notify::set_enabled(svc.store(), &me, "overdue", false).unwrap();
    assert_eq!(notify::reminders(svc.store(), today).unwrap(), 0);
    assert!(kinds(svc, &me).is_empty());
    notify::set_enabled(svc.store(), &me, "overdue", true).unwrap();
    assert_eq!(notify::reminders(svc.store(), today).unwrap(), 1);
    assert_eq!(kinds(svc, &me), vec!["overdue"]);
}

fn web(svc: &Service, owner: &Actor) -> String {
    svc.command(owner, None, |w| {
        project::create(
            w,
            &NewProject { key: "WEB".into(), name: "Web".into(), colour: None, description: None, status: None },
        )
    })
    .unwrap()
}

#[test]
fn a_guest_is_mentioned_only_on_projects_they_belong_to() {
    let ws = common::workspace();
    let (svc, owner) = (&ws.svc, &ws.owner);
    let p = web(svc, owner);
    let t = svc
        .command(owner, None, |w| {
            task::create(w, &p, &NewTask { title: "Secret launch plan".into(), rest: Default::default() })
        })
        .unwrap();
    let g = svc
        .command(owner, None, |w| {
            people::create(
                w,
                &people::NewPerson { name: "Gus".into(), email: None, colour: None, ..Default::default() },
            )
        })
        .unwrap();
    svc.store().write(|tx| Ok(tx.execute("UPDATE user SET role = 'guest' WHERE id = ?1", [&g])?)).unwrap();
    assert!(kinds(svc, &g).is_empty());

    // Not a member: the mention is refused, as assigning them is.
    let body = format!("hey <@{g}> look");
    let e = svc.command(owner, None, |w| comments::add(w, &t, &body)).err().unwrap();
    assert!(matches!(&e, Error::Invalid(m) if m.contains("guest")), "{e:?}");
    let e = svc.command(owner, None, |w| task::update(w, &t, json!({"assignee_id": g}).as_object().unwrap())).err();
    assert!(e.is_some());
    assert!(kinds(svc, &g).is_empty());

    // A member: mentioned and told.
    let at = "2026-12-18T00:00:00.000Z";
    svc.store()
        .write(|tx| {
            Ok(tx.execute(
                "INSERT INTO membership (id, workspace_id, project_id, user_id, role, created_at, updated_at)
                 SELECT 'm1', workspace_id, id, ?2, 'viewer', ?3, ?3 FROM project WHERE id = ?1",
                [&p, &g, &at.to_string()],
            )?)
        })
        .unwrap();
    let c = svc.command(owner, None, |w| comments::add(w, &t, &body)).unwrap();
    assert_eq!(kinds(svc, &g), vec!["mentioned"]);

    // Taken off the project: the bell no longer names its tasks, and no
    // new notification about them is added, however the event was written.
    svc.command(owner, None, |w| comments::edit(w, &c, "never mind")).unwrap();
    svc.store().write(|tx| Ok(tx.execute("UPDATE membership SET deleted_at = ?1 WHERE id = 'm1'", [at])?)).unwrap();
    assert!(kinds(svc, &g).is_empty());
    assert_eq!(svc.store().read(|c| query::unread_count(c, &g)).unwrap(), 0);
    // Reverting the edit would mention them again: refused.
    let (_, edited) = last_event(svc);
    let e = svc.command(owner, None, |w| team::revert(w, &edited, false, true)).err().unwrap();
    assert!(matches!(&e, Error::Invalid(m) if m.contains("guest")), "{e:?}");
    // Watching or a mention written past the checks (an import, a bug) still
    // tells a guest nothing about a project they are not in.
    svc.store()
        .write(|tx| Ok(tx.execute("UPDATE task SET watchers = json_array(?1) WHERE id = ?2", [&g, &t])?))
        .unwrap();
    svc.command(owner, None, |w| comments::add(w, &t, "Shipping Friday")).unwrap();
    assert!(kinds(svc, &g).is_empty());
    let hidden: i64 = svc
        .store()
        .read(|c| Ok(c.query_row("SELECT count(*) FROM notification WHERE user_id = ?1", [&g], |r| r.get(0))?))
        .unwrap();
    assert_eq!(hidden, 1, "only the first mention, made while they were a member");
}

#[test]
fn one_pass_reads_the_whole_log_however_long() {
    let ws = common::workspace();
    let (svc, owner) = (&ws.svc, &ws.owner);
    let p = web(svc, owner);
    let mei = svc
        .command(owner, None, |w| {
            people::create(
                w,
                &people::NewPerson { name: "Mei".into(), email: None, colour: None, ..Default::default() },
            )
        })
        .unwrap();
    assert!(kinds(svc, &mei).is_empty());
    // A burst (a big import, an AI batch) longer than one page of the log...
    let first = svc
        .command(owner, None, |w| {
            let mut first = String::new();
            for i in 0..2100 {
                let id = task::create(w, &p, &NewTask { title: format!("Row {i}"), rest: Default::default() })?;
                if i == 0 {
                    first = id;
                }
            }
            Ok(first)
        })
        .unwrap();
    // ...then a mention: one pass reaches it.
    svc.command(owner, None, |w| comments::add(w, &first, &format!("<@{mei}> see this"))).unwrap();
    assert_eq!(notify::process(svc.store()).unwrap(), 1);
    let k: Vec<String> =
        svc.store().read(|c| query::notifications(c, &mei, false, 100)).unwrap().into_iter().map(|n| n.kind).collect();
    assert_eq!(k, vec!["mentioned"]);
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
