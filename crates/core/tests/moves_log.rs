//! The moves slice's commands on the one write path (plan, section 5):
//! first launch with the sample, the Move screen's emails, the lock and the
//! unlock each log events that describe their change exactly, and the lock
//! stops every other write, from this process or another.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use crewline_core::Error;
use crewline_core::features::moves::{self, service as mv};
use crewline_core::service::fields::{self, BOOKKEEPING, CONTENT_TABLES};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::setup::SetupResult;
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Service, Via, query};
use rusqlite::Connection;
use serde_json::{Map, Value, json};

type Snapshot = BTreeMap<(String, String), Map<String, Value>>;

/// Every content row's logged columns, plus the instance's lock fields.
fn snapshot(c: &Connection) -> Snapshot {
    let mut out = Snapshot::new();
    for t in CONTENT_TABLES {
        let cols = fields::logged_columns(t);
        let mut stmt = c.prepare(&format!("SELECT * FROM {t}")).unwrap();
        let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
        for n in &names {
            assert!(BOOKKEEPING.contains(&n.as_str()) || cols.iter().any(|c| c.name == n), "{t}.{n} unclassified");
        }
        let mut rows = stmt.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            let id: String = r.get("id").unwrap();
            let mut m = Map::new();
            for col in &cols {
                let i = names.iter().position(|n| n == col.name).unwrap();
                m.insert(col.name.to_string(), fields::to_json(col.kind, r.get_ref(i).unwrap()));
            }
            out.insert((t.to_string(), id), m);
        }
    }
    let (iid, lock, moved_to): (String, Option<String>, Option<String>) = c
        .query_row("SELECT instance_id, lock, moved_to FROM instance", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    let mut m = Map::new();
    m.insert("lock".into(), json!(lock));
    m.insert("moved_to".into(), json!(moved_to));
    out.insert(("instance".into(), iid), m);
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
        for ch in serde_json::from_str::<Vec<Value>>(&changes).unwrap() {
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

fn checked<T: serde::Serialize + serde::de::DeserializeOwned>(
    svc: &Service,
    actor: &Actor,
    conn: &Connection,
    name: &str,
    f: impl FnOnce(&mut crewline_core::service::W<'_>) -> crewline_core::Result<T>,
) -> T {
    let before = snapshot(conn);
    let out = svc.command_outcome(actor, None, f).unwrap_or_else(|e| panic!("{name}: {e}"));
    let after = snapshot(conn);
    let d = diff(&before, &after);
    assert!(d.is_empty() || !out.events.is_empty(), "{name}: a write produced no event");
    let said = described(conn, &out.events);
    let missing: Vec<_> = d.difference(&said).collect();
    let extra: Vec<_> = said.difference(&d).collect();
    assert!(missing.is_empty() && extra.is_empty(), "{name}: not logged {missing:?}; logged but not changed {extra:?}");
    out.value
}

/// A fresh desktop file with no workspace yet.
fn empty_desktop() -> (tempfile::TempDir, crewline_core::ops::DataLock, Service) {
    let dir = tempfile::tempdir().unwrap();
    crewline_core::config::prepare_data_dir(dir.path()).unwrap();
    let lock = crewline_core::ops::DataLock::try_acquire(dir.path()).unwrap();
    let store = match crewline_core::ops::upgrade::open_desktop(&lock).unwrap() {
        crewline_core::ops::upgrade::Opened::Ready { store, .. } => store,
        _ => panic!("new file should open"),
    };
    (dir, lock, Service::new(std::sync::Arc::new(store)))
}

#[test]
fn first_launch_with_the_sample_is_one_logged_batch() {
    let (dir, _lock, svc) = empty_desktop();
    let conn = Connection::open(dir.path().join("crewline.db")).unwrap();
    let system = Actor { user_id: None, via: Via::App, agent: None };
    let started: mv::Started = checked(&svc, &system, &conn, "start with sample", |w| {
        mv::start(
            w,
            &mv::StartInput {
                your_name: "Asha Rao".into(),
                workspace_name: "Northwind Studio".into(),
                timezone: Some("Europe/London".into()),
                sample: true,
                working_days: None,
            },
        )
    });
    let SetupResult { owner_id, .. } = started.setup;
    assert_eq!(started.sample_key.as_deref(), Some("WEB"));
    let (people, tasks, subtasks, done, batches): (i64, i64, i64, i64, i64) = conn
        .query_row(
            "SELECT (SELECT count(*) FROM user), (SELECT count(*) FROM task), (SELECT count(*) FROM task WHERE parent_id IS NOT NULL),
                    (SELECT count(*) FROM task WHERE completed_at IS NOT NULL), (SELECT count(DISTINCT batch_id) FROM activity_event)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap();
    assert_eq!((people, tasks, subtasks, done, batches), (4, 12, 2, 3, 1));
    // Every task in the sample has dates; none has a dependency.
    let undated: i64 =
        conn.query_row("SELECT count(*) FROM task WHERE planned_start IS NULL", [], |r| r.get(0)).unwrap();
    assert_eq!(undated, 0);
    let deps: i64 = conn.query_row("SELECT count(*) FROM dependency", [], |r| r.get(0)).unwrap();
    assert_eq!(deps, 0);
    // The sample's people have no sign-in, and the owner's own events name them.
    let owner = Actor { user_id: Some(owner_id), via: Via::App, agent: None };
    let needs = svc.store().read(mv::people_without_email).unwrap();
    assert_eq!(needs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Mei Chen", "Ravi Kumar", "Tomás Ortiz"]);

    // Starting again is refused: one workspace per computer.
    let again = svc.command(&system, None, |w| {
        mv::start(
            w,
            &mv::StartInput {
                your_name: "X".into(),
                workspace_name: "Y".into(),
                timezone: None,
                sample: false,
                working_days: None,
            },
        )
    });
    assert!(matches!(again, Err(Error::Conflict(_))));

    // The Move screen's emails: one user updated event each; blanks skipped.
    let list: Vec<mv::EmailFor> = vec![
        mv::EmailFor { id: needs[0].id.clone(), email: "mei@northwind.example".into() },
        mv::EmailFor { id: needs[1].id.clone(), email: "  ".into() },
    ];
    let n = checked(&svc, &owner, &conn, "set emails", |w| mv::set_emails(w, &list));
    assert_eq!(n, 1);
    assert_eq!(svc.store().read(mv::people_without_email).unwrap().len(), 2);
    let bad = svc.command(&owner, None, |w| {
        mv::set_emails(w, &[mv::EmailFor { id: needs[1].id.clone(), email: "not an email".into() }])
    });
    assert!(matches!(bad, Err(Error::Invalid(_))));
    let taken = svc.command(&owner, None, |w| {
        mv::set_emails(w, &[mv::EmailFor { id: needs[1].id.clone(), email: "MEI@northwind.example".into() }])
    });
    assert!(matches!(taken, Err(Error::Conflict(_))));
}

#[test]
fn the_lock_stops_every_write_and_is_logged() {
    let ws = common::workspace();
    let conn = Connection::open(ws.path()).unwrap();
    let svc = &ws.svc;
    let web = svc
        .command(&ws.owner, None, |w| {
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
    let t1 = svc
        .command(&ws.owner, None, |w| {
            task::create(w, &web, &NewTask { title: "Content audit".into(), rest: Map::new() })
        })
        .unwrap();

    let lock = checked(svc, &ws.owner, &conn, "lock", |w| mv::lock(w, Some("https://plan.example.com")));
    assert_eq!(lock.reason, "moved");
    let ev: (String, String, Option<String>) = conn
        .query_row("SELECT entity_type, action, project_id FROM activity_event ORDER BY seq DESC LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(ev, ("instance".into(), "updated".into(), None));
    assert_eq!(svc.store().read(moves::kept_on).unwrap(), "plan.example.com");

    let head_before = svc.store().read(query::head).unwrap();
    let expect = "This workspace moved to https://plan.example.com. It is read-only on this computer.";
    let writes: Vec<(&str, crewline_core::Result<()>)> = vec![
        (
            "edit task",
            svc.command(&ws.owner, None, |w| task::update(w, &t1, json!({"title": "x"}).as_object().unwrap())),
        ),
        (
            "new task",
            svc.command(&ws.owner, None, |w| {
                task::create(w, &web, &NewTask { title: "y".into(), rest: Map::new() }).map(|_| ())
            }),
        ),
        ("delete task", svc.command(&ws.owner, None, |w| task::delete(w, &t1))),
        (
            "edit project",
            svc.command(&ws.owner, None, |w| project::update(w, &web, json!({"name": "z"}).as_object().unwrap())),
        ),
        (
            "new project",
            svc.command(&ws.owner, None, |w| {
                project::create(
                    w,
                    &NewProject {
                        key: "OPS".into(),
                        name: "Ops".into(),
                        colour: None,
                        description: None,
                        status: None,
                    },
                )
                .map(|_| ())
            }),
        ),
        (
            "set email",
            svc.command(&ws.owner, None, |w| {
                mv::set_emails(
                    w,
                    &[mv::EmailFor { id: ws.owner.user_id.clone().unwrap(), email: "a@b.example".into() }],
                )
                .map(|_| ())
            }),
        ),
    ];
    for (name, r) in writes {
        match r {
            Err(Error::Refused(m)) => assert_eq!(m, expect, "{name}"),
            other => panic!("{name}: expected the moved refusal, got {other:?}"),
        }
    }
    // Claude, through `crewline mcp`, gets the reconnect wording.
    let claude = Actor { user_id: ws.owner.user_id.clone(), via: Via::Mcp, agent: Some("Claude".into()) };
    match svc.command(&claude, None, |w| task::update(w, &t1, json!({"title": "x"}).as_object().unwrap())) {
        Err(Error::Refused(m)) => {
            assert_eq!(m, "This workspace moved to https://plan.example.com: reconnect Claude there")
        }
        other => panic!("expected the Claude refusal, got {other:?}"),
    }
    // Another process with the same file is refused too, and reads still work.
    let other = Service::new(std::sync::Arc::new(common::open_store(&ws.path())));
    assert!(matches!(
        other.command(&ws.owner, None, |w| task::update(w, &t1, json!({"title": "x"}).as_object().unwrap())),
        Err(Error::Refused(_))
    ));
    assert_eq!(other.store().read(|c| query::task(c, &t1)).unwrap().title, "Content audit");
    assert_eq!(svc.store().read(query::head).unwrap(), head_before, "nothing was logged");
    // Locking twice is a conflict.
    assert!(matches!(svc.command(&ws.owner, None, |w| mv::lock(w, None)), Err(Error::Conflict(_))));

    // Unlock: logged, and edits work again, as a separate copy.
    checked(svc, &ws.owner, &conn, "unlock", mv::unlock);
    assert_eq!(svc.store().read(moves::kept_on).unwrap(), "This computer");
    svc.command(&ws.owner, None, |w| {
        task::update(w, &t1, json!({"title": "Edited after unlock"}).as_object().unwrap())
    })
    .unwrap();
    assert!(matches!(svc.command(&ws.owner, None, mv::unlock), Err(Error::Conflict(_))));

    // Without an address, messages say "your team server".
    checked(svc, &ws.owner, &conn, "lock without address", |w| mv::lock(w, None));
    match svc.command(&ws.owner, None, |w| task::delete(w, &t1)) {
        Err(Error::Refused(m)) => assert!(m.contains("your team server"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(svc.store().read(moves::kept_on).unwrap(), "your team server");
}

/// First launch takes the working week from this computer's region: a week
/// other than Monday to Friday is one `workspace updated` event in the same
/// batch; Monday to Friday adds nothing; a bad list writes nothing.
#[test]
fn first_launch_keeps_the_regions_working_week() {
    let start = |days: Option<&str>| mv::StartInput {
        your_name: "Layla Haddad".into(),
        workspace_name: "Dune Works".into(),
        timezone: Some("Asia/Riyadh".into()),
        sample: false,
        working_days: days.map(str::to_string),
    };
    let system = Actor { user_id: None, via: Via::App, agent: None };

    let (dir, _lock, svc) = empty_desktop();
    let bad = svc.command(&system, None, |w| mv::start(w, &start(Some("7,8"))));
    assert!(matches!(bad, Err(Error::Invalid(_))));
    assert!(svc.store().read(query::workspace).unwrap().is_none(), "a refused start writes nothing");

    let out = svc.command_outcome(&system, None, |w| mv::start(w, &start(Some("7, 1,2,3,4,4")))).unwrap();
    let ws = svc.store().read(query::workspace).unwrap().unwrap();
    assert_eq!(ws.working_days, "1,2,3,4,7");
    let conn = Connection::open(dir.path().join("crewline.db")).unwrap();
    let (n, batches, last): (i64, i64, String) = conn
        .query_row(
            "SELECT count(*), count(DISTINCT batch_id),
                    (SELECT changes FROM activity_event WHERE entity_type = 'workspace' ORDER BY seq DESC LIMIT 1)
               FROM activity_event WHERE entity_type = 'workspace'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((n, batches), (2, 1));
    let last: Vec<Value> = serde_json::from_str(&last).unwrap();
    assert_eq!(last, vec![json!({"field": "working_days", "old": "1,2,3,4,5", "new": "1,2,3,4,7"})]);
    assert_eq!(out.events.len(), 4, "workspace created, owner created and access, workspace updated");

    let (_d2, _l2, svc2) = empty_desktop();
    let out = svc2.command_outcome(&system, None, |w| mv::start(w, &start(Some("1,2,3,4,5")))).unwrap();
    assert_eq!(out.events.len(), 3, "Monday to Friday is the default: no extra event");
}
