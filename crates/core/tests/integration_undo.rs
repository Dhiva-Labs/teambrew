//! One-step undo across slices, after the merge: the team slice's revert
//! undoes what the schedule, moves and calendar slices write.
//! - a drag that pushes three successors comes back in one batch revert;
//! - one event an import brought in undoes like a native one;
//! - a CSV import's whole batch undoes.

mod common;

use std::collections::BTreeSet;

use rusqlite::Connection;
use serde_json::{Map, Value, json};
use teambrew_core::features::calendar::{export, service as cal};
use teambrew_core::features::moves::{self, bundle, service as mv};
use teambrew_core::features::schedule::service as sched;
use teambrew_core::features::team;
use teambrew_core::ops::DataLock;
use teambrew_core::service::project::{self, NewProject};
use teambrew_core::service::task::{self, NewTask};
use teambrew_core::service::{Actor, Service, Via, query};

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn dates(c: &Connection, id: &str) -> (Option<String>, Option<String>) {
    c.query_row("SELECT planned_start, planned_end FROM task WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
}

fn head(c: &Connection) -> i64 {
    c.query_row("SELECT coalesce(max(seq), 0) FROM activity_event", [], |r| r.get(0)).unwrap()
}

/// The batches of the events after `seq`.
fn batches_after(c: &Connection, seq: i64) -> BTreeSet<String> {
    c.prepare("SELECT batch_id FROM activity_event WHERE seq > ?1")
        .unwrap()
        .query_map([seq], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn a_drag_that_pushed_three_successors_comes_back_in_one_batch_revert() {
    let ws = common::workspace();
    let s = &ws.svc;
    let o = &ws.owner;
    let web = s
        .command(o, None, |w| {
            project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )
        })
        .unwrap();
    s.command(o, None, |w| project::update(w, &web, &obj(json!({"auto_schedule": true})))).unwrap();
    let mk = |title: &str, start: &str, end: &str| {
        s.command(o, None, |w| {
            task::create(
                w,
                &web,
                &NewTask { title: title.into(), rest: obj(json!({"planned_start": start, "planned_end": end})) },
            )
        })
        .unwrap()
    };
    let a = mk("Content audit", "2026-12-07", "2026-12-09");
    let b = mk("Sitemap", "2026-12-10", "2026-12-11");
    let c = mk("Wireframes", "2026-12-14", "2026-12-15");
    let d = mk("Copywriting", "2026-12-16", "2026-12-17");
    for (p, q) in [(&a, &b), (&b, &c), (&c, &d)] {
        s.command(o, None, |w| {
            sched::add_dependency(
                w,
                &sched::NewDependency {
                    predecessor_id: p.clone(),
                    successor_id: q.clone(),
                    lag_days: None,
                    kind: None,
                },
            )
        })
        .unwrap();
    }
    let conn = Connection::open(ws.path()).unwrap();
    let before: Vec<_> = [&a, &b, &c, &d].iter().map(|t| dates(&conn, t)).collect();

    // The drag: two days later, pushing the three after it.
    let out = s
        .command(o, None, |w| {
            sched::set_dates(w, &a, &obj(json!({"planned_start": "2026-12-09", "planned_end": "2026-12-11"})))
        })
        .unwrap();
    assert_eq!(out.moved.len(), 4);
    assert_eq!(out.moved.iter().filter(|m| m.pushed).count(), 3);
    assert_eq!(dates(&conn, &d), (Some("2026-12-18".into()), Some("2026-12-21".into())));

    // One undo: the batch revert the Undo button sends.
    let event_id = out.batch.event_id.clone().unwrap();
    let mark = head(&conn);
    let r = s.command(o, None, |w| team::revert(w, &event_id, true, false)).unwrap();
    assert!(r.reverted, "{r:?}");
    assert!(r.conflicts.is_empty(), "{:?}", r.conflicts);
    let after: Vec<_> = [&a, &b, &c, &d].iter().map(|t| dates(&conn, t)).collect();
    assert_eq!(after, before, "all four are back");
    // Written as new events, in one new batch, and named as the revert's.
    let new = batches_after(&conn, mark);
    assert_eq!(new.len(), 1, "{new:?}");
    assert_eq!(r.batch_id.as_ref(), new.iter().next());
    assert_ne!(Some(&out.batch.batch_id), new.iter().next());
    let n: i64 = conn
        .query_row("SELECT count(*) FROM activity_event WHERE seq > ?1 AND entity_type = 'task'", [mark], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 4, "one event per task put back");
    // The log is never edited: the drag's own events are all still there.
    let kept: i64 = conn
        .query_row("SELECT count(*) FROM activity_event WHERE batch_id = ?1", [&out.batch.batch_id], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 4);
}

#[test]
fn one_imported_event_undoes_like_a_native_one() {
    // A desktop workspace with the sample and one edit, moved to a server.
    let ws = common::workspace();
    ws.svc
        .command(&ws.owner, None, |w| mv::sample::create(w, chrono::NaiveDate::from_ymd_opt(2026, 12, 18).unwrap()))
        .unwrap();
    let t = ws.svc.store().read(|c| query::task(c, "WEB-5")).unwrap();
    let old_title = t.title.clone();
    ws.svc
        .command(&ws.owner, None, |w| {
            task::update(w, &t.id, json!({"title": "Write the homepage copy, all pages"}).as_object().unwrap())
        })
        .unwrap();
    let exported = bundle::export_bundle(&ws.svc, &ws.owner, ws.dir.path(), None, None).unwrap();

    let sd = tempfile::tempdir().unwrap();
    teambrew_core::config::prepare_data_dir(sd.path()).unwrap();
    let slock = DataLock::try_acquire(sd.path()).unwrap();
    let rep = moves::import_desktop(&slock, &exported.path).unwrap();
    assert!(rep.events > 0);
    let store = bundle::open_server_target(&slock).unwrap();
    let svc = Service::new(std::sync::Arc::new(store));
    let conn = Connection::open(sd.path().join("crewline.db")).unwrap();

    // The imported rename, found by its original id, carries the mark.
    let (eid, imported_at): (String, Option<String>) = conn
        .query_row(
            "SELECT id, imported_at FROM activity_event
              WHERE entity_type = 'task' AND entity_id = ?1 AND action = 'updated' ORDER BY seq DESC LIMIT 1",
            [&t.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(imported_at.is_some(), "the event came in with the import");
    let owner = svc.store().read(|c| Ok(query::owner(c)?.unwrap().id)).unwrap();
    let actor = Actor { user_id: Some(owner), via: Via::Web, agent: None };
    let mark = head(&conn);
    let r = svc.command(&actor, None, |w| team::revert(w, &eid, false, false)).unwrap();
    assert!(r.reverted, "{r:?}");
    let title: String = conn.query_row("SELECT title FROM task WHERE id = ?1", [&t.id], |r| r.get(0)).unwrap();
    assert_eq!(title, old_title);
    // The undo is a native event of the server, in one new batch.
    let (n, marked): (i64, i64) = conn
        .query_row("SELECT count(*), count(imported_at) FROM activity_event WHERE seq > ?1", [mark], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((n, marked), (1, 0));
    assert_eq!(batches_after(&conn, mark).len(), 1);
}

#[test]
fn a_csv_imports_whole_batch_undoes() {
    let ws = common::workspace();
    let s = &ws.svc;
    let o = &ws.owner;
    let ops = s
        .command(o, None, |w| {
            project::create(
                w,
                &NewProject {
                    key: "OPS".into(),
                    name: "Office move".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )
        })
        .unwrap();
    let csv = "Title,Planned start,Planned end,Labels\nSign the lease,2026-12-07,2026-12-08,Legal\nBook the movers,2026-12-09,2026-12-10,\nPack the kitchen,,,Packing\n";
    let parsed = export::parse_csv(csv).unwrap();
    let mapping = export::suggest_mapping(&parsed.headers);
    let res = s.command(o, None, |w| cal::import(w, &ops, &mapping, &parsed.rows)).unwrap();
    assert_eq!(res.created, 3, "{:?}", res.skipped);
    let conn = Connection::open(ws.path()).unwrap();
    let live = |c: &Connection| -> i64 {
        c.query_row("SELECT count(*) FROM task WHERE project_id = ?1 AND deleted_at IS NULL", [&ops], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(live(&conn), 3);

    // "Undo this import": the batch revert of its first event.
    let mark = head(&conn);
    let event_id = res.event_id.clone().unwrap();
    let r = s.command(o, None, |w| team::revert(w, &event_id, true, false)).unwrap();
    assert!(r.reverted, "{r:?}");
    assert_eq!(live(&conn), 0, "every imported task is deleted again");
    assert_eq!(batches_after(&conn, mark).len(), 1);
    // The labels the import made go too.
    let labels: i64 = conn
        .query_row("SELECT count(*) FROM label WHERE project_id = ?1 AND deleted_at IS NULL", [&ops], |r| r.get(0))
        .unwrap();
    assert_eq!(labels, 0);
    // And the undo can itself be undone, bringing them back.
    let again = r.batch_id.clone().unwrap();
    let first: String = conn
        .query_row("SELECT id FROM activity_event WHERE batch_id = ?1 ORDER BY seq LIMIT 1", [&again], |r| r.get(0))
        .unwrap();
    let r2 = s.command(o, None, |w| team::revert(w, &first, true, false)).unwrap();
    assert!(r2.reverted, "{r2:?}");
    assert_eq!(live(&conn), 3);
}
