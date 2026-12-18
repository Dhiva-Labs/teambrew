//! The schedule slice's writes against the log rules (plan, section 5):
//! every command's events describe its change exactly, in one batch, and
//! M2's "Done looks like": dragging a predecessor two days later pushes its
//! three successors, and the log shows one batch.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use crewline_core::Error;
use crewline_core::features::schedule::{self, service};
use crewline_core::service::fields::{self, BOOKKEEPING, CONTENT_TABLES};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Service, W};
use rusqlite::Connection;
use serde_json::{Map, Value, json};

type Snapshot = BTreeMap<(String, String), Map<String, Value>>;

fn snapshot(c: &Connection) -> Snapshot {
    let tables: Vec<String> = c
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let not_content = crewline_core::features::not_content_tables();
    let mut out = Snapshot::new();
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

fn described(c: &Connection, seqs: &[i64]) -> Diff {
    let mut d = Diff::new();
    for seq in seqs {
        let (et, eid, changes): (String, String, String) = c
            .query_row("SELECT entity_type, entity_id, changes FROM activity_event WHERE seq = ?1", [seq], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        let table = if et == "user_access" { "user".to_string() } else { et };
        let changes: Vec<Value> = serde_json::from_str(&changes).unwrap();
        for ch in changes {
            d.insert((
                table.clone(),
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
    /// Runs one command, checks its events describe the change exactly and
    /// share one batch, and returns its value and events' seqs.
    fn run<T>(&mut self, name: &str, f: impl FnOnce(&mut W<'_>) -> crewline_core::Result<T>) -> (T, Vec<i64>)
    where
        T: serde::Serialize + serde::de::DeserializeOwned,
    {
        let before = snapshot(&self.conn);
        let out = self.svc.command_outcome(&self.actor, None, f).unwrap_or_else(|e| panic!("{name}: {e}"));
        let after = snapshot(&self.conn);
        let d = diff(&before, &after);
        if !d.is_empty() {
            assert!(!out.events.is_empty(), "{name}: a write produced no event");
        }
        assert_eq!(described(&self.conn, &out.events), d, "{name}: events do not describe the change exactly");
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
        (out.value, out.events)
    }
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn new_project(key: &str) -> NewProject {
    NewProject { key: key.into(), name: format!("Project {key}"), colour: None, description: None, status: None }
}

fn new_task(title: &str, start: &str, end: &str) -> NewTask {
    NewTask { title: title.into(), rest: obj(json!({"planned_start": start, "planned_end": end})) }
}

fn dates(conn: &Connection, id: &str) -> (Option<String>, Option<String>) {
    conn.query_row("SELECT planned_start, planned_end FROM task WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
}

#[test]
fn every_schedule_write_is_logged_and_described_exactly() {
    let ws = common::workspace();
    let conn = Connection::open(ws.path()).unwrap();
    let mut ck = Checker { svc: &ws.svc, actor: ws.owner.clone(), conn, commands: 0 };

    let (web, _) = ck.run("project", |w| project::create(w, &new_project("WEB")));
    let (ops, _) = ck.run("second project", |w| project::create(w, &new_project("OPS")));
    ck.run("auto-schedule on", |w| project::update(w, &web, &obj(json!({"auto_schedule": true}))));
    let (a, _) = ck.run("task a", |w| task::create(w, &web, &new_task("Content audit", "2026-12-07", "2026-12-09")));
    let (b, _) = ck.run("task b", |w| task::create(w, &web, &new_task("Wireframes", "2026-12-10", "2026-12-11")));
    let (c, _) = ck.run("task c", |w| task::create(w, &web, &new_task("Visual design", "2026-12-14", "2026-12-16")));
    let (x, _) =
        ck.run("task in OPS", |w| task::create(w, &ops, &new_task("Pack the studio", "2026-12-10", "2026-12-10")));

    let (ab, _) = ck.run("link a to b", |w| {
        service::add_dependency(
            w,
            &service::NewDependency { predecessor_id: a.clone(), successor_id: b.clone(), lag_days: None, kind: None },
        )
    });
    ck.run("link b to c with a lag", |w| {
        service::add_dependency(
            w,
            &service::NewDependency {
                predecessor_id: b.clone(),
                successor_id: c.clone(),
                lag_days: Some(json!(1)),
                kind: Some("fs".into()),
            },
        )
    });
    // A cross-project link: the event lands in the successor's project.
    ck.run("link a to the OPS task", |w| {
        service::add_dependency(
            w,
            &service::NewDependency { predecessor_id: a.clone(), successor_id: x.clone(), lag_days: None, kind: None },
        )
    });
    ck.run("lag on a to b", |w| service::update_dependency(w, &ab.id, &obj(json!({"lag_days": 2}))));
    ck.run("lag back", |w| service::update_dependency(w, &ab.id, &obj(json!({"lag_days": 0}))));
    ck.run("drag a", |w| {
        service::set_dates(w, &a, &obj(json!({"planned_start": "2026-12-08", "planned_end": "2026-12-10"})))
    });
    ck.run("stretch a", |w| service::set_dates(w, &a, &obj(json!({"planned_end": "2026-12-14"}))));
    ck.run("remove a to b", |w| service::remove_dependency(w, &ab.id));
    let (again, _) = ck.run("link a to b again", |w| {
        service::add_dependency(
            w,
            &service::NewDependency { predecessor_id: a.clone(), successor_id: b.clone(), lag_days: None, kind: None },
        )
    });
    assert_eq!(again.id, ab.id, "a removed link comes back as the same row");
    ck.run("shift preview applied", |w| {
        service::shift(w, &web, &service::ShiftInput { days: 2, ..Default::default() })
    });
    ck.run("shift earlier", |w| service::shift(w, &web, &service::ShiftInput { days: -1, ..Default::default() }));
    ck.run("auto-schedule off", |w| project::update(w, &web, &obj(json!({"auto_schedule": false}))));
    ck.run("drag a later, flag only", |w| {
        service::set_dates(w, &a, &obj(json!({"planned_start": "2026-12-21", "planned_end": "2026-12-23"})))
    });
    ck.run("push after a", |w| service::push_after(w, &a));
    ck.run("the contract's push_from", |w| schedule::push_from(w, &a));

    let (base, _) =
        ck.run("baseline", |w| service::take_baseline(w, &web, &service::NewBaseline { name: "Kickoff plan".into() }));
    ck.run("rename baseline", |w| service::rename_baseline(w, &base, "Kickoff plan, 7 Dec"));
    ck.run("delete baseline", |w| service::remove_baseline(w, &base));
    let (h, _) = ck.run("holiday", |w| {
        service::add_holiday(w, &service::NewHoliday { date: "2026-12-25".into(), name: "Christmas Day".into() })
    });
    ck.run("rename holiday", |w| service::update_holiday(w, &h, &obj(json!({"name": "Christmas"}))));
    ck.run("move holiday", |w| service::update_holiday(w, &h, &obj(json!({"date": "2026-12-28"}))));
    ck.run("remove holiday", |w| service::remove_holiday(w, &h));
    ck.run("six-day week", |w| service::set_working_days(w, &[1, 2, 3, 4, 5, 6]));
    ck.run("same week again", |w| service::set_working_days(w, &[6, 5, 4, 3, 2, 1]));
    assert!(ck.commands >= 30);

    // Dependency and baseline events carry a project; the OPS link is in OPS's feed.
    let n: i64 = ck
        .conn
        .query_row(
            "SELECT count(*) FROM activity_event WHERE entity_type = 'dependency' AND project_id = ?1",
            [&ops],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn dragging_a_predecessor_two_days_later_pushes_three_successors_in_one_batch() {
    let ws = common::workspace();
    let conn = Connection::open(ws.path()).unwrap();
    let mut ck = Checker { svc: &ws.svc, actor: ws.owner.clone(), conn, commands: 0 };
    let (web, _) = ck.run("project", |w| project::create(w, &new_project("WEB")));
    ck.run("auto-schedule on", |w| project::update(w, &web, &obj(json!({"auto_schedule": true}))));
    // Mon 7 to Wed 9 Dec, then three tasks after it, each starting the next working day.
    let (a, _) = ck.run("a", |w| task::create(w, &web, &new_task("Content audit", "2026-12-07", "2026-12-09")));
    let (b, _) = ck.run("b", |w| task::create(w, &web, &new_task("Sitemap", "2026-12-10", "2026-12-11")));
    let (c, _) = ck.run("c", |w| task::create(w, &web, &new_task("Wireframes", "2026-12-14", "2026-12-15")));
    let (d, _) = ck.run("d", |w| task::create(w, &web, &new_task("Copywriting", "2026-12-16", "2026-12-17")));
    for (p, s) in [(&a, &b), (&b, &c), (&c, &d)] {
        ck.run("link", |w| {
            service::add_dependency(
                w,
                &service::NewDependency {
                    predecessor_id: p.clone(),
                    successor_id: s.clone(),
                    lag_days: None,
                    kind: None,
                },
            )
        });
    }

    // The drag: two days later.
    let (out, events) = ck.run("drag a two days later", |w| {
        service::set_dates(w, &a, &obj(json!({"planned_start": "2026-12-09", "planned_end": "2026-12-11"})))
    });
    assert_eq!(out.moved.len(), 4);
    assert!(!out.moved[0].pushed);
    assert_eq!(out.moved.iter().filter(|m| m.pushed).count(), 3);
    assert_eq!(dates(&ck.conn, &b), (Some("2026-12-14".into()), Some("2026-12-15".into())));
    assert_eq!(dates(&ck.conn, &c), (Some("2026-12-16".into()), Some("2026-12-17".into())));
    assert_eq!(dates(&ck.conn, &d), (Some("2026-12-18".into()), Some("2026-12-21".into())));

    // The log shows one batch: four task events, one per task.
    assert_eq!(events.len(), 4);
    let batches: BTreeSet<String> = events
        .iter()
        .map(|s| ck.conn.query_row("SELECT batch_id FROM activity_event WHERE seq = ?1", [s], |r| r.get(0)).unwrap())
        .collect();
    assert_eq!(batches.len(), 1);
    let batch = batches.into_iter().next().unwrap();
    assert_eq!(out.batch.batch_id, batch);
    let ids: BTreeSet<String> = ck
        .conn
        .prepare(
            "SELECT entity_id FROM activity_event WHERE batch_id = ?1 AND entity_type = 'task' AND action = 'updated'",
        )
        .unwrap()
        .query_map([&batch], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(ids, [a.clone(), b, c, d].into_iter().collect());
    // The batch's first event is named for the one-step undo.
    let first: String =
        ck.conn.query_row("SELECT id FROM activity_event WHERE seq = ?1", [events[0]], |r| r.get(0)).unwrap();
    assert_eq!(out.batch.event_id.as_deref(), Some(first.as_str()));
    assert_eq!(out.batch.event_seq, Some(events[0]));
}

#[test]
fn a_shift_applies_exactly_its_preview_as_one_batch() {
    let ws = common::workspace();
    let conn = Connection::open(ws.path()).unwrap();
    let mut ck = Checker { svc: &ws.svc, actor: ws.owner.clone(), conn, commands: 0 };
    let (web, _) = ck.run("project", |w| project::create(w, &new_project("WEB")));
    let (app, _) = ck.run("other project", |w| project::create(w, &new_project("APP")));
    ck.run("auto on in APP", |w| project::update(w, &app, &obj(json!({"auto_schedule": true}))));
    let (a, _) = ck.run("a", |w| task::create(w, &web, &new_task("Audit", "2026-12-07", "2026-12-08")));
    let (b, _) = ck.run("b", |w| task::create(w, &web, &new_task("Build", "2026-12-21", "2026-12-22")));
    let (done, _) = ck.run("done", |w| task::create(w, &web, &new_task("Kickoff", "2026-12-01", "2026-12-01")));
    ck.run("finish it", |w| task::update(w, &done, &obj(json!({"status": "done", "completed_at": "2026-12-01"}))));
    let (x, _) = ck.run("APP task", |w| task::create(w, &app, &new_task("Store listing", "2026-12-09", "2026-12-09")));
    ck.run("link a to the APP task", |w| {
        service::add_dependency(
            w,
            &service::NewDependency { predecessor_id: a.clone(), successor_id: x.clone(), lag_days: None, kind: None },
        )
    });
    let mut input = service::ShiftInput { days: 3, ..Default::default() };
    let preview = ws.svc.store().read(|c| schedule::query::plan_shift(c, &web, &input)).unwrap();
    input.expect = Some(expected(&preview.moved));
    assert_eq!(preview.shifted, 2, "the finished task keeps its dates");
    assert_eq!(preview.pushed, 1, "the APP task is pushed: auto-schedule is on there");
    let (out, events) = ck.run("shift", |w| service::shift(w, &web, &input));
    let ids = |v: &[schedule::query::MoveView]| {
        v.iter().map(|m| (m.id.clone(), m.new_start.clone(), m.new_end.clone())).collect::<Vec<_>>()
    };
    assert_eq!(ids(&out.moved), ids(&preview.moved));
    assert_eq!(events.len(), 3);
    assert_eq!(dates(&ck.conn, &a), (Some("2026-12-10".into()), Some("2026-12-11".into())));
    assert_eq!(dates(&ck.conn, &b), (Some("2026-12-24".into()), Some("2026-12-25".into())));
    assert_eq!(dates(&ck.conn, &x), (Some("2026-12-14".into()), Some("2026-12-14".into())));
    assert_eq!(dates(&ck.conn, &done), (Some("2026-12-01".into()), Some("2026-12-01".into())));
    // A push into another project shows in both projects' Activity feeds, in the one batch.
    let feeds: BTreeSet<String> = ck
        .conn
        .prepare("SELECT DISTINCT project_id FROM activity_event WHERE batch_id = ?1")
        .unwrap()
        .query_map([&out.batch.batch_id], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(feeds, [web.clone(), app.clone()].into_iter().collect());

    // A filtered shift: only tasks from 20 Dec on.
    let only_late = service::ShiftInput { days: 1, from: Some("2026-12-20".into()), ..Default::default() };
    let (out, _) = ck.run("filtered shift", |w| service::shift(w, &web, &only_late));
    assert_eq!(out.moved.len(), 1);
    assert_eq!(out.moved[0].id, b);

    // A preview gone stale: a holiday lands on b's new start before Apply.
    let mut again = service::ShiftInput { days: 1, from: Some("2026-12-20".into()), ..Default::default() };
    let stale = ws.svc.store().read(|c| schedule::query::plan_shift(c, &web, &again)).unwrap();
    assert_eq!(stale.moved[0].new_start.as_deref(), Some("2026-12-28"));
    again.expect = Some(expected(&stale.moved));
    ck.run("holiday", |w| {
        service::add_holiday(w, &service::NewHoliday { date: "2026-12-28".into(), name: "Bank holiday".into() })
    });
    let b_before = dates(&ck.conn, &b);
    let seq_before: i64 = ck.conn.query_row("SELECT MAX(seq) FROM activity_event", [], |r| r.get(0)).unwrap();
    let refused = ws.svc.command(&ws.owner, None, |w| service::shift(w, &web, &again));
    assert!(matches!(refused, Err(Error::Conflict(m)) if m.contains("preview")), "a stale preview is refused");
    assert_eq!(dates(&ck.conn, &b), b_before, "nothing moved");
    let seq_after: i64 = ck.conn.query_row("SELECT MAX(seq) FROM activity_event", [], |r| r.get(0)).unwrap();
    assert_eq!(seq_after, seq_before, "nothing logged");
    // With the fresh preview it applies.
    let fresh = ws.svc.store().read(|c| schedule::query::plan_shift(c, &web, &again)).unwrap();
    again.expect = Some(expected(&fresh.moved));
    let (out, _) = ck.run("shift after a fresh preview", |w| service::shift(w, &web, &again));
    assert_eq!(out.moved[0].new_start.as_deref(), Some("2026-12-29"));
}

fn expected(moved: &[schedule::query::MoveView]) -> Vec<service::ExpectedMove> {
    moved
        .iter()
        .map(|m| service::ExpectedMove { id: m.id.clone(), new_start: m.new_start.clone(), new_end: m.new_end.clone() })
        .collect()
}

#[test]
fn a_trashed_project_is_never_pushed_or_listed() {
    let ws = common::workspace();
    let conn = Connection::open(ws.path()).unwrap();
    let mut ck = Checker { svc: &ws.svc, actor: ws.owner.clone(), conn, commands: 0 };
    let (aa, _) = ck.run("AA", |w| project::create(w, &new_project("AA")));
    let (bb, _) = ck.run("BB", |w| project::create(w, &new_project("BB")));
    ck.run("auto on in BB", |w| project::update(w, &bb, &obj(json!({"auto_schedule": true}))));
    let (a, _) = ck.run("a", |w| task::create(w, &aa, &new_task("Audit", "2027-01-04", "2027-01-08")));
    let (x, _) = ck.run("x", |w| task::create(w, &bb, &new_task("Launch", "2027-01-11", "2027-01-12")));
    ck.run("link", |w| {
        service::add_dependency(
            w,
            &service::NewDependency { predecessor_id: a.clone(), successor_id: x.clone(), lag_days: None, kind: None },
        )
    });
    assert_eq!(ws.svc.store().read(|c| schedule::query::timeline(c, &aa)).unwrap().dependencies.len(), 1);
    ck.run("trash BB", |w| project::set_deleted(w, &bb, true));
    let (out, events) = ck.run("a ends later", |w| {
        service::set_dates(w, &a, &obj(json!({"planned_start": "2027-01-04", "planned_end": "2027-01-13"})))
    });
    assert_eq!(out.moved.len(), 1, "only the dragged task moves");
    assert_eq!(events.len(), 1);
    assert_eq!(dates(&ck.conn, &x), (Some("2027-01-11".into()), Some("2027-01-12".into())));
    let in_bb: i64 = ck
        .conn
        .query_row(
            "SELECT COUNT(*) FROM activity_event WHERE batch_id = ?1 AND project_id = ?2",
            [&out.batch.batch_id, &bb],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(in_bb, 0, "nothing is logged in the trashed project");
    assert!(ws.svc.store().read(|c| schedule::query::timeline(c, &aa)).unwrap().dependencies.is_empty());
    assert!(ws.svc.store().read(|c| schedule::query::task_links(c, &a)).unwrap().successors.is_empty());
}
