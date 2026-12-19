//! The one-write-path rules (plan, section 5):
//! - every write produces an event
//! - each event's changes fully describe its field diff
//! - no task or user "updated" event names a credential or access field
//! - a cross-project move is two events, one in each project's feed
//! - a retried client_op_id is never applied twice

mod common;

use std::collections::{BTreeMap, BTreeSet};

use crewline_core::Error;
use crewline_core::service::fields::{self, BOOKKEEPING, CONTENT_TABLES};
use crewline_core::service::label::{self, NewLabel};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::workspace::{self, WorkspacePatch};
use crewline_core::service::{Actor, Service, Via, query};
use rusqlite::Connection;
use serde_json::{Map, Value, json};

type Snapshot = BTreeMap<(String, String), Map<String, Value>>;

/// Every row of every content table, logged columns only. Fails on a column
/// that is neither logged nor named bookkeeping, and on an unknown table.
fn snapshot(c: &Connection) -> Snapshot {
    let tables: Vec<String> = c
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut out = Snapshot::new();
    // Tables that are not content: written outside commands, or the log itself.
    let not_content = crewline_core::features::not_content_tables();
    for t in &tables {
        if not_content.contains(&t.as_str()) {
            continue;
        }
        assert!(CONTENT_TABLES.contains(&t.as_str()), "table {t} is not classified as content or not");
        let cols = fields::logged_columns(t);
        let mut stmt = c.prepare(&format!("SELECT * FROM {t}")).unwrap();
        let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
        for n in &names {
            assert!(
                BOOKKEEPING.contains(&n.as_str()) || cols.iter().any(|c| c.name == n),
                "{t}.{n} is neither logged nor bookkeeping"
            );
        }
        let mut rows = stmt.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            let id: String = r.get("id").unwrap();
            let mut m = Map::new();
            for col in &cols {
                let i = names.iter().position(|n| n == col.name).unwrap();
                m.insert(col.name.to_string(), fields::to_json(col.kind, r.get_ref(i).unwrap()));
            }
            out.insert((t.clone(), id), m);
        }
    }
    out
}

type Diff = BTreeSet<(String, String, String, String, String)>;

/// (table, id, field, old, new) for every changed or created field.
fn diff(before: &Snapshot, after: &Snapshot) -> Diff {
    let mut d = Diff::new();
    for (k, new) in after {
        let empty = Map::new();
        let old = before.get(k).unwrap_or(&empty);
        for (f, nv) in new {
            let ov = old.get(f).cloned().unwrap_or(Value::Null);
            if &ov != nv {
                d.insert((k.0.clone(), k.1.clone(), f.clone(), ov.to_string(), nv.to_string()));
            }
        }
    }
    for k in before.keys() {
        assert!(after.contains_key(k), "row {k:?} was hard-deleted");
    }
    d
}

fn table_of(entity_type: &str) -> &str {
    match entity_type {
        "user_access" => "user",
        t => t,
    }
}

/// The diff the events of one command describe.
fn described(c: &Connection, seqs: &[i64]) -> Diff {
    let mut d = Diff::new();
    for seq in seqs {
        let (et, eid, changes): (String, String, String) = c
            .query_row("SELECT entity_type, entity_id, changes FROM activity_event WHERE seq = ?1", [seq], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        let changes: Vec<Value> = serde_json::from_str(&changes).unwrap();
        for ch in changes {
            d.insert((
                table_of(&et).to_string(),
                eid.clone(),
                ch["field"].as_str().unwrap().to_string(),
                ch["old"].to_string(),
                ch["new"].to_string(),
            ));
        }
    }
    d
}

struct Checker<'a> {
    svc: &'a Service,
    actor: Actor,
    conn: Connection,
    commands: usize,
}

impl Checker<'_> {
    /// Runs one command and checks its events against the table diff.
    fn run<T>(
        &mut self,
        name: &str,
        f: impl FnOnce(&mut crewline_core::service::W<'_>) -> crewline_core::Result<T>,
    ) -> T
    where
        T: serde::Serialize + serde::de::DeserializeOwned,
    {
        let before = snapshot(&self.conn);
        let out = self.svc.command_outcome(&self.actor, None, f).unwrap_or_else(|e| panic!("{name}: {e}"));
        let after = snapshot(&self.conn);
        let d = diff(&before, &after);
        let described = described(&self.conn, &out.events);
        if !d.is_empty() {
            assert!(!out.events.is_empty(), "{name}: a write produced no event");
        }
        assert_eq!(described, d, "{name}: events do not describe the change exactly");
        // Every event of one command shares the batch and the time.
        let batches: BTreeSet<String> = out
            .events
            .iter()
            .map(|s| {
                self.conn
                    .query_row("SELECT batch_id || at FROM activity_event WHERE seq = ?1", [s], |r| r.get(0))
                    .unwrap()
            })
            .collect();
        assert!(batches.len() <= 1, "{name}: one command, one batch");
        self.commands += 1;
        out.value
    }
}

#[test]
fn every_write_is_logged_and_described_exactly() {
    let ws = common::workspace();
    let conn = Connection::open(ws.path()).unwrap();
    let mut ck = Checker { svc: &ws.svc, actor: ws.owner.clone(), conn, commands: 0 };

    let web = ck.run("create project", |w| {
        project::create(
            w,
            &NewProject {
                key: "WEB".into(),
                name: "Website relaunch".into(),
                colour: None,
                description: None,
                status: None,
            },
        )
    });
    let ops = ck.run("create second project", |w| {
        project::create(
            w,
            &NewProject {
                key: "OPS".into(),
                name: "Office move".into(),
                colour: Some("#23756B".into()),
                description: Some("Move by March".into()),
                status: Some("planned".into()),
            },
        )
    });
    ck.run("edit project", |w| {
        project::update(
            w,
            &web,
            json!({"name": "Website relaunch 2027", "colour": "#B3261E", "status": "on_hold"}).as_object().unwrap(),
        )
    });
    ck.run("rename project key", |w| project::update(w, &web, json!({"key": "WWW"}).as_object().unwrap()));
    let t1 = ck.run("create task", |w| {
        task::create(w, &web, &NewTask { title: "Content audit".into(), rest: json!({"planned_start": "2026-12-07", "planned_end": "2026-12-11", "deadline": "2026-12-15", "estimate_hours": 6.5, "priority": "high"}).as_object().unwrap().clone() })
    });
    let t2 = ck.run("create subtask", |w| {
        task::create(
            w,
            &web,
            &NewTask { title: "List every page".into(), rest: json!({"parent_id": t1}).as_object().unwrap().clone() },
        )
    });
    let t3 = ck.run("create milestone", |w| {
        task::create(
            w,
            &web,
            &NewTask {
                title: "Launch".into(),
                rest: json!({"milestone": true, "planned_start": "2027-01-29", "planned_end": "2027-01-29"})
                    .as_object()
                    .unwrap()
                    .clone(),
            },
        )
    });
    for (name, patch) in [
        ("title", json!({"title": "Content audit, all pages"})),
        ("description", json!({"description": "Every page, with owner and status."})),
        ("dates", json!({"planned_start": "2026-12-08", "planned_end": "2026-12-12", "deadline": null})),
        ("progress", json!({"progress": 60, "estimate_hours": null})),
        ("in progress", json!({"status": "in_progress", "actual_start": "2026-12-08"})),
        ("done sets the result date", json!({"status": "done"})),
        ("edit the result date", json!({"completed_at": "2026-12-11"})),
        ("reopen clears it", json!({"status": "in_progress"})),
        ("no-op", json!({"title": "Content audit, all pages"})),
    ] {
        ck.run(name, |w| task::update(w, &t1, patch.as_object().unwrap()));
    }
    let urgent = ck.run("create label", |w| label::create(w, &web, &NewLabel { name: "Urgent".into(), colour: None }));
    let copy = ck.run("create second label", |w| {
        label::create(w, &web, &NewLabel { name: "Copy".into(), colour: Some("#CBDDF0".into()) })
    });
    ck.run("label a task", |w| task::update(w, &t1, json!({"labels": [urgent, copy]}).as_object().unwrap()));
    ck.run("label a subtask", |w| task::update(w, &t2, json!({"labels": [copy]}).as_object().unwrap()));
    ck.run("rename label", |w| {
        label::update(w, &copy, json!({"name": "Copywriting", "colour": "#F1D4C2"}).as_object().unwrap())
    });
    ck.run("delete label takes it off tasks", |w| label::delete(w, &urgent));
    let me = ws.owner.user_id.clone().unwrap();
    ck.run("assign and watch", |w| {
        task::update(w, &t2, json!({"assignee_id": me, "watchers": [me, me]}).as_object().unwrap())
    });
    ck.run("unassign", |w| task::update(w, &t2, json!({"assignee_id": null, "watchers": []}).as_object().unwrap()));
    ck.run("auto-schedule on", |w| project::update(w, &web, json!({"auto_schedule": true}).as_object().unwrap()));
    ck.run("unparent", |w| task::update(w, &t2, json!({"parent_id": null}).as_object().unwrap()));
    ck.run("reparent", |w| task::update(w, &t2, json!({"parent_id": t1}).as_object().unwrap()));
    ck.run("delete with subtasks", |w| task::delete(w, &t1));
    ck.run("restore with subtasks", |w| task::restore(w, &t1));
    ck.run("move across projects", |w| task::move_to_project(w, &t1, &ops));
    ck.run("delete project", |w| project::set_deleted(w, &web, true));
    ck.run("restore project", |w| project::set_deleted(w, &web, false));
    ck.run("delete milestone", |w| task::delete(w, &t3));
    ck.run("rename workspace", |w| {
        workspace::update(w, &WorkspacePatch { name: Some("Northwind studio".into()), timezone: None })
    });
    ck.run("set workspace timezone", |w| {
        workspace::update(w, &WorkspacePatch { name: None, timezone: Some("America/New_York".into()) })
    });
    ck.run("workspace no-op", |w| workspace::update(w, &WorkspacePatch::default()));
    ck.run("set my timezone", |w| workspace::set_my_timezone(w, Some("Asia/Kolkata")));
    ck.run("clear my timezone", |w| workspace::set_my_timezone(w, None));
    assert!(ck.commands >= 20);

    // No task or user "updated" event names an access field.
    let mut s = ck
        .conn
        .prepare("SELECT changes FROM activity_event WHERE entity_type IN ('task', 'user') AND action = 'updated'")
        .unwrap();
    for changes in s.query_map([], |r| r.get::<_, String>(0)).unwrap() {
        let v: Vec<Value> = serde_json::from_str(&changes.unwrap()).unwrap();
        for ch in v {
            let f = ch["field"].as_str().unwrap();
            assert!(!fields::ACCESS_FIELDS.contains(&f), "an updated event names {f}");
        }
    }
    // The owner's role went in through a user_access event, not a user event.
    let n: i64 = ck
        .conn
        .query_row(
            "SELECT count(*) FROM activity_event WHERE entity_type = 'user_access' AND changes LIKE '%\"role\"%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
#[should_panic(expected = "access field")]
fn the_log_writer_rejects_access_fields_in_updates() {
    let ws = common::workspace();
    let owner = ws.owner.user_id.clone().unwrap();
    let _ = ws.svc.command(&ws.owner, None, |w| {
        w.event(
            "user",
            &owner,
            None,
            "updated",
            &[crewline_core::service::Change { field: "role".into(), old: json!("member"), new: json!("admin") }],
        )
    });
}

#[test]
fn a_cross_project_move_shows_in_both_feeds() {
    let ws = common::workspace();
    let (web, app) = ws
        .svc
        .command(&ws.owner, None, |w| {
            let a = project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )?;
            let b = project::create(
                w,
                &NewProject {
                    key: "APP".into(),
                    name: "Mobile app".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )?;
            Ok((a, b))
        })
        .unwrap();
    let (t, sub) = ws
        .svc
        .command(&ws.owner, None, |w| {
            let t = task::create(w, &web, &NewTask { title: "Store listing".into(), rest: Map::new() })?;
            let s = task::create(
                w,
                &web,
                &NewTask { title: "Screenshots".into(), rest: json!({"parent_id": t}).as_object().unwrap().clone() },
            )?;
            // APP already has a task, so the moved ones get new numbers.
            task::create(w, &app, &NewTask { title: "Beta build".into(), rest: Map::new() })?;
            Ok((t, s))
        })
        .unwrap();
    ws.svc.command(&ws.owner, None, |w| task::move_to_project(w, &t, &app)).unwrap();

    let store = ws.svc.store();
    let web_feed = store.read(|c| query::project_activity(c, &web, None, 50)).unwrap();
    let app_feed = store.read(|c| query::project_activity(c, &app, None, 50)).unwrap();
    let left: Vec<_> = web_feed.iter().filter(|e| e.action == "left_project").collect();
    let moved: Vec<_> = app_feed.iter().filter(|e| e.action == "moved").collect();
    assert_eq!(left.len(), 2, "task and subtask leave WEB");
    assert_eq!(moved.len(), 2, "task and subtask arrive in APP");
    assert!(left.iter().any(|e| e.entity_id == t) && left.iter().any(|e| e.entity_id == sub));
    // One batch for the whole move.
    let batches: BTreeSet<_> = left.iter().chain(moved.iter()).map(|e| e.batch_id.clone()).collect();
    assert_eq!(batches.len(), 1);
    // The task got a key in its new project, and the subtask came along.
    let moved_task = store.read(|c| query::task(c, &t)).unwrap();
    assert_eq!(moved_task.key, "APP-2");
    let moved_sub = store.read(|c| query::task(c, &sub)).unwrap();
    assert_eq!(moved_sub.project_key, "APP");
    assert_eq!(moved_sub.parent_id.as_deref(), Some(t.as_str()));
    // The old key no longer resolves to it.
    assert!(store.read(|c| query::task(c, "WEB-1")).is_err());
    // The change lists project and key number, old and new.
    let parent_left = left.iter().find(|e| e.entity_id == t).unwrap();
    let fields_named: Vec<String> =
        parent_left.changes.as_array().unwrap().iter().map(|c| c["field"].as_str().unwrap().to_string()).collect();
    assert!(fields_named.contains(&"project_id".to_string()) && fields_named.contains(&"number".to_string()));
}

#[test]
fn a_deleted_subtask_moves_with_its_parent_and_restores_there() {
    let ws = common::workspace();
    let (web, app) = ws
        .svc
        .command(&ws.owner, None, |w| {
            let a = project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )?;
            let b = project::create(
                w,
                &NewProject {
                    key: "APP".into(),
                    name: "Mobile app".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )?;
            Ok((a, b))
        })
        .unwrap();
    let (parent, sub) = ws
        .svc
        .command(&ws.owner, None, |w| {
            let p = task::create(w, &web, &NewTask { title: "Store listing".into(), rest: Map::new() })?;
            let s = task::create(
                w,
                &web,
                &NewTask { title: "Old draft".into(), rest: json!({"parent_id": p}).as_object().unwrap().clone() },
            )?;
            Ok((p, s))
        })
        .unwrap();
    ws.svc.command(&ws.owner, None, |w| task::delete(w, &sub)).unwrap();
    ws.svc.command(&ws.owner, None, |w| task::move_to_project(w, &parent, &app)).unwrap();
    let store = ws.svc.store();
    let moved_sub = store.read(|c| query::task(c, &sub)).unwrap();
    assert_eq!(moved_sub.project_id, app, "the deleted subtask moved with its parent");
    assert!(moved_sub.deleted_at.is_some(), "and is still deleted");
    ws.svc.command(&ws.owner, None, |w| task::restore(w, &sub)).unwrap();
    let restored = store.read(|c| query::task(c, &sub)).unwrap();
    assert_eq!((restored.project_id.as_str(), restored.parent_id.as_deref()), (app.as_str(), Some(parent.as_str())));
    assert!(restored.deleted_at.is_none());
}

#[test]
fn a_retried_request_is_applied_once() {
    let ws = common::workspace();
    let make = |w: &mut crewline_core::service::W<'_>| {
        project::create(
            w,
            &NewProject {
                key: "BRD".into(),
                name: "Brand refresh".into(),
                colour: None,
                description: None,
                status: None,
            },
        )
    };
    let a = ws.svc.command_outcome(&ws.owner, Some("op-1"), make).unwrap();
    let b = ws.svc.command_outcome(&ws.owner, Some("op-1"), make).unwrap();
    assert!(!a.replayed && b.replayed);
    assert_eq!(a.value, b.value);
    assert!(b.events.is_empty());
    let n: i64 = ws.svc.store().read(|c| Ok(c.query_row("SELECT count(*) FROM project", [], |r| r.get(0))?)).unwrap();
    assert_eq!(n, 1);
    // Someone else reusing the id is refused.
    let other = Actor { user_id: Some("someone-else".into()), via: Via::Api, agent: None };
    let e = ws.svc.command_outcome(&other, Some("op-1"), make).err().unwrap();
    assert!(matches!(e, Error::Conflict(_)), "{e:?}");
}

#[test]
fn a_failed_command_leaves_nothing() {
    let ws = common::workspace();
    let before: i64 =
        ws.svc.store().read(|c| Ok(c.query_row("SELECT count(*) FROM activity_event", [], |r| r.get(0))?)).unwrap();
    let r = ws.svc.command(&ws.owner, Some("op-x"), |w| {
        project::create(
            w,
            &NewProject { key: "WEB".into(), name: "Website".into(), colour: None, description: None, status: None },
        )?;
        project::create(
            w,
            &NewProject { key: "WEB".into(), name: "Duplicate".into(), colour: None, description: None, status: None },
        )
    });
    assert!(matches!(r, Err(Error::Conflict(_))));
    let (events, projects, receipts): (i64, i64, i64) = ws
        .svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT (SELECT count(*) FROM activity_event), (SELECT count(*) FROM project), (SELECT count(*) FROM op_receipt)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?)
        })
        .unwrap();
    assert_eq!((events, projects, receipts), (before, 0, 0));
}
