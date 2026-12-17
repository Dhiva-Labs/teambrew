//! The workspace audit page and log export (plan, section 5): filters by
//! person, project, type, how it came in, field, AI and dates; CSV and JSON
//! lines; and what a batch holds, for History's "Revert batch".

mod common;

use crewline_core::features::team::query::{self, AuditFilter};
use crewline_core::features::team::service::people;
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Via};
use serde_json::json;

fn filter(v: serde_json::Value) -> AuditFilter {
    serde_json::from_value(v).unwrap()
}

#[test]
fn filters_export_and_batches() {
    let ws = common::workspace();
    let me = ws.owner.clone();
    let claude = Actor { user_id: me.user_id.clone(), via: Via::Mcp, agent: Some("Claude on laptop".into()) };
    let mk = |a: &Actor, key: &str| {
        ws.svc
            .command(a, None, |w| {
                project::create(
                    w,
                    &NewProject { key: key.into(), name: key.into(), colour: None, description: None, status: None },
                )
            })
            .unwrap()
    };
    let web = mk(&me, "WEB");
    let ops = mk(&me, "OPS");
    let t = ws
        .svc
        .command(&me, None, |w| task::create(w, &web, &NewTask { title: "=SUM(A1)".into(), rest: Default::default() }))
        .unwrap();
    let sub = ws
        .svc
        .command(&me, None, |w| {
            task::create(
                w,
                &web,
                &NewTask { title: "Sub".into(), rest: json!({"parent_id": t}).as_object().unwrap().clone() },
            )
        })
        .unwrap();
    ws.svc.command(&claude, None, |w| task::update(w, &t, json!({"priority": "high"}).as_object().unwrap())).unwrap();
    ws.svc.command(&me, None, |w| task::move_to_project(w, &t, &ops)).unwrap();

    let audit = |f: serde_json::Value| ws.svc.store().read(|c| query::audit(c, &filter(f))).unwrap();

    // By project, by key or by id.
    let in_ops = audit(json!({"project": "OPS"}));
    assert!(in_ops.iter().all(|e| e.event.project_id.as_deref() == Some(ops.as_str())));
    assert_eq!(in_ops.len(), audit(json!({"project": ops})).len());
    // Made by AI: the MCP change only, with its agent.
    let ai = audit(json!({"ai": "1"}));
    assert_eq!(ai.len(), 1);
    assert_eq!(ai[0].event.agent.as_deref(), Some("Claude on laptop"));
    assert_eq!(audit(json!({"via": "mcp"})).len(), 1);
    // By field: the two creates and the priority change.
    let prio = audit(json!({"field": "priority"}));
    assert_eq!(prio.len(), 3, "{:?}", prio.iter().map(|e| &e.event.action).collect::<Vec<_>>());
    let moves = audit(json!({"field": "project_id", "type": "task"}));
    assert!(moves.iter().any(|e| e.event.action == "left_project"));
    assert!(moves.iter().any(|e| e.event.action == "moved"));
    // By person, and by dates (UTC days, inclusive).
    let mine = audit(json!({"person": me.user_id}));
    assert_eq!(mine.len(), audit(json!({})).len() - audit(json!({"person": "nobody"})).len());
    assert!(audit(json!({"person": "nobody"})).iter().all(|e| e.event.actor_id.is_none()));
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    assert_eq!(audit(json!({"from": today, "to": today})).len(), audit(json!({})).len());
    assert!(audit(json!({"to": "2000-01-01"})).is_empty());
    // Paging: before a seq.
    let all = audit(json!({}));
    let older = audit(json!({"before": all[0].event.seq, "limit": 2}));
    assert_eq!(older.len(), 2);
    assert!(older[0].event.seq < all[0].event.seq);

    // Export: every match, oldest first; CSV cells quoted and defused.
    let rows = ws.svc.store().read(|c| query::export_rows(c, &filter(json!({"type": "task"})))).unwrap();
    assert!(rows.windows(2).all(|w| w[0].event.seq < w[1].event.seq));
    let csv = query::to_csv(&rows);
    assert!(csv.starts_with("seq,event_id,at,"));
    // A person named like a formula: their cell is defused.
    ws.svc
        .command(&me, None, |w| {
            people::create(w, &people::NewPerson { name: "=2+2".into(), email: None, colour: None })
        })
        .unwrap();
    let people_csv =
        query::to_csv(&ws.svc.store().read(|c| query::export_rows(c, &filter(json!({"type": "user"})))).unwrap());
    assert!(people_csv.contains(",\"'=2+2\","), "a formula is never left live:\n{people_csv}");
    assert!(!people_csv.contains(",\"=") && !csv.contains(",\"="));
    let jl = query::to_json_lines(&rows).unwrap();
    assert_eq!(jl.lines().count(), rows.len());
    for l in jl.lines() {
        let v: serde_json::Value = serde_json::from_str(l).unwrap();
        assert!(v["seq"].is_i64() && v["changes"].is_array());
    }

    // What a batch holds: the move's four events (the task and its subtask,
    // each leaving WEB and arriving in OPS). Single-event batches are left out.
    let moved = audit(json!({"type": "task", "field": "project_id"}));
    let batch = moved[0].event.batch_id.clone().unwrap();
    let single = audit(json!({"ai": "1"}))[0].event.batch_id.clone().unwrap();
    let info = ws.svc.store().read(|c| query::batches(c, &[batch.clone(), single.clone()])).unwrap();
    assert!(!info.contains_key(&single));
    let b = &info[&batch];
    assert_eq!(b.total, 4);
    assert_eq!(b.events.len(), 4);
    assert!(b.events.iter().any(|e| e.event.entity_id == sub));
    assert!(b.events.windows(2).all(|w| w[0].event.seq < w[1].event.seq));
}
