//! Writes the database fixture of the current build into tests/fixtures/,
//! so later builds prove they upgrade it (plan, 9.5: "CI keeps a database
//! from every release and upgrades each one"). Run by hand when a build's
//! schema is final:
//!   cargo test -p teambrew-core --test fixtures -- --ignored

mod common;

use serde_json::{Map, json};
use teambrew_core::db::migrate;
use teambrew_core::service::project::{self, NewProject};
use teambrew_core::service::task::{self, NewTask};

fn obj(v: serde_json::Value) -> Map<String, serde_json::Value> {
    v.as_object().unwrap().clone()
}

#[test]
#[ignore]
fn write_fixture_for_this_build() {
    let ws = common::workspace();
    let s = &ws.svc;
    let o = &ws.owner;
    let web = s
        .command(o, None, |w| {
            project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website relaunch".into(),
                    colour: Some("#3A63C9".into()),
                    description: None,
                    status: None,
                },
            )
        })
        .unwrap();
    let ops = s
        .command(o, None, |w| {
            project::create(
                w,
                &NewProject {
                    key: "OPS".into(),
                    name: "Office move".into(),
                    colour: Some("#23756B".into()),
                    description: None,
                    status: None,
                },
            )
        })
        .unwrap();
    let audit = s
        .command(o, None, |w| {
            task::create(
                w,
                &web,
                &NewTask {
                    title: "Content audit".into(),
                    rest: obj(json!({"planned_start": "2026-12-07", "planned_end": "2026-12-11"})),
                },
            )
        })
        .unwrap();
    s.command(o, None, |w| {
        task::create(w, &web, &NewTask { title: "List every page".into(), rest: obj(json!({"parent_id": audit})) })
    })
    .unwrap();
    s.command(o, None, |w| task::update(w, &audit, &obj(json!({"status": "done", "completed_at": "2026-12-11"}))))
        .unwrap();
    let lbl = s
        .command(o, None, |w| {
            teambrew_core::service::label::create(
                w,
                &web,
                &teambrew_core::service::label::NewLabel { name: "Design".into(), colour: Some("#B07A2E".into()) },
            )
        })
        .unwrap();
    let wire = s
        .command(o, None, |w| task::create(w, &web, &NewTask { title: "Wireframes".into(), rest: obj(json!({"planned_start": "2026-12-14", "planned_end": "2026-12-23", "progress": 60, "status": "in_progress", "labels": [lbl]})) }))
        .unwrap();
    s.command(o, None, |w| task::update(w, &wire, &obj(json!({"planned_end": "2026-12-21"})))).unwrap();
    s.command(o, None, |w| task::create(w, &web, &NewTask { title: "Launch".into(), rest: obj(json!({"milestone": true, "planned_start": "2027-01-29", "planned_end": "2027-01-29", "deadline": "2027-01-29"})) })).unwrap();
    let lease = s
        .command(o, None, |w| {
            task::create(
                w,
                &web,
                &NewTask { title: "Sign the lease".into(), rest: obj(json!({"deadline": "2026-12-15"})) },
            )
        })
        .unwrap();
    s.command(o, None, |w| task::move_to_project(w, &lease, &ops)).unwrap();
    let dup = s
        .command(o, None, |w| task::create(w, &ops, &NewTask { title: "Duplicate entry".into(), rest: Map::new() }))
        .unwrap();
    s.command(o, None, |w| task::delete(w, &dup)).unwrap();
    // Schema 19: Mia leads WEB in Members (so WEB's named lead is her) and
    // has her own "What they can see".
    let mia = s
        .command(o, None, |w| {
            teambrew_core::features::team::service::people::create(
                w,
                &teambrew_core::features::team::service::people::NewPerson { name: "Mia".into(), ..Default::default() },
            )
        })
        .unwrap();
    s.command(o, None, |w| teambrew_core::features::team::service::lead::set_member(w, &web, &mia, Some("lead")))
        .unwrap();
    s.command(o, None, |w| {
        teambrew_core::features::team::service::people::update(
            w,
            &mia,
            &obj(json!({ "visibility": { "scope": "led", "reports": true, "workload": true, "audit": false, "exports": false } })),
        )
    })
    .unwrap();

    let out = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(format!("schema{}.db", migrate::LATEST));
    let _ = std::fs::remove_file(&out);
    let c = teambrew_core::db::connect(&ws.path()).unwrap();
    c.execute("VACUUM INTO ?1", [out.to_string_lossy()]).unwrap();
    println!("wrote {}", out.display());
}
