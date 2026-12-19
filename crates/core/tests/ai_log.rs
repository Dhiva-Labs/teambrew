//! The one-write-path rules (plan, section 5) for the ai slice's commands:
//! every change a tool makes is logged in one batch with via = mcp and the
//! token's name, and its events describe the table diff exactly. A preview
//! writes nothing. Token events never hold a secret or a hash.

#[path = "ai_helpers.rs"]
mod helpers;

use std::collections::{BTreeMap, BTreeSet};

use crewline_core::features::ai::tokens::{self, Channel};
use crewline_core::features::ai::tools::{self, Ctx};
use crewline_core::service::fields::{self, BOOKKEEPING, CONTENT_TABLES};
use crewline_core::service::label::{self, NewLabel};
use helpers::*;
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
            assert!(BOOKKEEPING.contains(&n.as_str()) || cols.iter().any(|c| c.name == n), "{t}.{n}");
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
/// What the events after a seq say: the diff, the batches, and (via, agent).
type Described = (Diff, BTreeSet<String>, BTreeSet<(String, Option<String>)>);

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

/// The events after `seq`: (described diff, batches, every via/agent pair).
fn events_after(c: &Connection, seq: i64) -> Described {
    let mut d = Diff::new();
    let mut batches = BTreeSet::new();
    let mut who = BTreeSet::new();
    let mut s = c
        .prepare("SELECT entity_type, entity_id, changes, batch_id, via, agent FROM activity_event WHERE seq > ?1")
        .unwrap();
    let rows = s
        .query_map([seq], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })
        .unwrap();
    for row in rows {
        let (et, eid, changes, batch, via, agent) = row.unwrap();
        batches.insert(batch);
        who.insert((via, agent));
        let changes: Vec<Value> = serde_json::from_str(&changes).unwrap();
        for ch in changes {
            d.insert((
                et.clone(),
                eid.clone(),
                ch["field"].as_str().unwrap().to_string(),
                ch["old"].to_string(),
                ch["new"].to_string(),
            ));
        }
    }
    (d, batches, who)
}

fn head(c: &Connection) -> i64 {
    c.query_row("SELECT coalesce(max(seq), 0) FROM activity_event", [], |r| r.get(0)).unwrap()
}

#[test]
fn every_tool_change_is_logged_and_described_exactly() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    project(&ws, "OPS", "Office move");
    ws.svc
        .command(&ws.owner, None, |w| label::create(w, &web, &NewLabel { name: "Copy".into(), colour: None }))
        .unwrap();
    for n in 0..7 {
        task(&ws, &web, &format!("Page {n}"), json!({ "planned_start": "2027-02-01", "planned_end": "2027-02-03" }));
    }
    let secret = token(&ws, "Claude on laptop", "read_write", Channel::Stdio, None);
    let hash = tokens::hash(&secret);
    let info = ws.svc.store().read(|c| Ok(tools::preflight(c, &hash, Channel::Stdio))).unwrap().unwrap();
    let ctx = Ctx {
        svc: &ws.svc,
        token: info,
        token_hash: hash,
        channel: Channel::Stdio,
        oauth: None,
        base_url: None,
        file: None,
    };
    let conn = Connection::open(ws.path()).unwrap();

    let run = |name: &str, a: Value, expect_change: bool| -> Value {
        let before = snapshot(&conn);
        let seq = head(&conn);
        let out = tools::call(&ctx, name, &args(a.clone()));
        assert!(!out.is_error, "{name} {a}: {}", out.text);
        let after = snapshot(&conn);
        let d = diff(&before, &after);
        let (described, batches, who) = events_after(&conn, seq);
        assert_eq!(described, d, "{name} {a}: events do not describe the change exactly");
        assert_eq!(!d.is_empty(), expect_change, "{name} {a}: change expected {expect_change}");
        assert!(batches.len() <= 1, "{name}: one call, one batch");
        for (via, agent) in who {
            assert_eq!(via, "mcp", "{name}");
            assert_eq!(agent.as_deref(), Some("Claude on laptop"), "{name}");
        }
        serde_json::from_str(&out.text).unwrap()
    };

    run(
        "create_task",
        json!({ "project": "WEB", "title": "Launch post", "description": "Draft", "assignee": "me", "labels": ["copy"],
                "planned_start": "2027-01-11", "planned_end": "2027-01-12", "deadline": "2027-01-20", "priority": "high",
                "estimate_hours": 4, "milestone": false, "status": "In progress" }),
        true,
    );
    run("create_task", json!({ "project": "WEB", "title": "Sub step", "parent": "WEB-8" }), true);
    let r = run(
        "create_project",
        json!({ "key": "BRD", "name": "Brand refresh", "description": "Logo and colours" }),
        true,
    );
    assert_eq!(r["done"], "Created project BRD");
    let r = run("add_comment", json!({ "task": "WEB-8", "body": "Looks good." }), true);
    assert_eq!(r["done"], "Commented on WEB-8");
    run(
        "update_task",
        json!({ "task": "WEB-8", "title": "Launch post v2", "labels": [], "progress": 40, "planned_end": "2027-01-14" }),
        true,
    );
    run("update_task", json!({ "task": "WEB-9", "parent": null }), true);
    run("assign_task", json!({ "task": "WEB-8", "assignee": null }), true);
    run("set_status", json!({ "task": "WEB-8", "status": "done" }), true);
    run("move_task", json!({ "task": "WEB-1", "shift_days": 3, "shift_deadline": true }), true);
    run("move_task", json!({ "task": "WEB-2", "planned_start": "2027-03-01", "planned_end": "2027-03-02" }), true);
    run("move_task", json!({ "task": "WEB-9", "to_project": "OPS" }), true);
    run("move_tasks", json!({ "tasks": ["WEB-3", "WEB-4"], "shift_days": -2 }), true);
    // More than 5: a preview writes nothing, the confirmation applies it.
    let p = run("move_tasks", json!({ "project": "WEB", "shift_days": 7 }), false);
    assert_eq!(p["needs_confirmation"], true);
    run("move_tasks", json!({ "confirm_id": p["confirm_id"] }), true);
    let p = run("shift_project", json!({ "project": "WEB", "days": -7 }), false);
    run("shift_project", json!({ "confirm_id": p["confirm_id"] }), true);
    let p = run("delete_task", json!({ "task": "WEB-5" }), false);
    run("delete_task", json!({ "confirm_id": p["confirm_id"] }), true);
    // A no-op change writes nothing, and says so.
    let r = run("assign_task", json!({ "task": "WEB-8", "assignee": null }), false);
    assert_eq!(r["done"], "Unassigned WEB-8 (nothing needed changing)");
}

#[test]
fn token_events_hold_no_secret_and_no_hash() {
    let ws = workspace();
    let secret = token(&ws, "Claude", "read_write", Channel::Stdio, None);
    let id = token_id(&ws, &secret);
    ws.svc
        .command(&ws.owner, None, |w| crewline_core::features::ai::service::revoke_token(w, &id, None, "test"))
        .unwrap();
    let hash = tokens::hash(&secret);
    let conn = Connection::open(ws.path()).unwrap();
    let rows: Vec<(String, String, Option<String>)> = conn
        .prepare("SELECT action, changes, project_id FROM activity_event WHERE entity_type = 'api_token' ORDER BY seq")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, "created");
    assert_eq!(rows[1].0, "updated");
    for (_, changes, project) in &rows {
        assert!(project.is_none(), "security events carry no project");
        assert!(!changes.contains(&secret) && !changes.contains(&hash) && !changes.contains("token_hash"));
    }
    assert!(rows[1].1.contains("revoked_at"));
    // The database holds the hash, never the token.
    let stored: String = conn.query_row("SELECT token_hash FROM api_token", [], |r| r.get(0)).unwrap();
    assert_eq!(stored, hash);
    let dump: i64 = conn
        .query_row(
            "SELECT count(*) FROM api_token WHERE name LIKE ?1 OR token_hash LIKE ?1 OR coalesce(projects, '') LIKE ?1",
            [format!("%{}%", &secret[4..20])],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(dump, 0);
}

#[test]
fn revoking_for_a_person_and_for_everyone() {
    let ws = workspace();
    let a = token(&ws, "A", "read_write", Channel::Stdio, None);
    token(&ws, "B", "read_only", Channel::Http, None);
    let uid = ws.owner.user_id.clone().unwrap();
    let n = ws
        .svc
        .command(&ws.owner, None, |w| crewline_core::features::ai::revoke_for_user(w, &uid, "person disabled"))
        .unwrap();
    assert_eq!(n, 2);
    let c = ws.svc.store().read(|c| tokens::check_secret(c, Some(&a), Channel::Stdio)).unwrap();
    assert_eq!(c.unwrap_err(), tokens::Refusal::Revoked);
    token(&ws, "C", "read_write", Channel::Stdio, None);
    let n = ws.svc.command(&ws.owner, None, |w| crewline_core::features::ai::revoke_all(w, "after a restore")).unwrap();
    assert_eq!(n, 1);
    let list = ws.svc.store().read(|c| tokens::list_for_user(c, &uid)).unwrap();
    assert!(list.iter().all(|t| t.revoked_at.is_some()));
    assert_eq!(list.iter().filter(|t| t.revoked_reason.as_deref() == Some("after a restore")).count(), 1);
}
