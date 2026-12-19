//! Exports and CSV import: tasks as CSV with filters, safe from spreadsheet
//! formulas; a CSV export read back in through import; the full JSON export
//! built from an allow-list, with no credential, token or link in it.

mod common;

use crewline_core::features::calendar::{export, service as cal, util};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use serde_json::{Value, json};

fn t(title: &str, rest: Value) -> NewTask {
    NewTask { title: title.into(), rest: rest.as_object().unwrap().clone() }
}

#[test]
fn tasks_csv_filters_and_round_trips_through_import() {
    let ws = common::workspace();
    let me = ws.owner.user_id.clone().unwrap();
    let (web, ops) = ws
        .svc
        .command(&ws.owner, None, |w| {
            let web = project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )?;
            let ops = project::create(
                w,
                &NewProject { key: "OPS".into(), name: "Office".into(), colour: None, description: None, status: None },
            )?;
            let l = crewline_core::service::label::create(
                w,
                &web,
                &crewline_core::service::label::NewLabel { name: "Copy".into(), colour: None },
            )?;
            task::create(
                w,
                &web,
                &t(
                    "Content audit",
                    json!({"planned_start": "2026-12-07", "planned_end": "2026-12-11", "deadline": "2026-12-15",
                           "assignee_id": me, "labels": [l], "estimate_hours": 6.5, "priority": "high",
                           "description": "Every page, \"quoted\", with commas"}),
                ),
            )?;
            let done = task::create(w, &web, &t("=HYPERLINK(\"http://x\")", json!({"planned_end": "2026-11-02"})))?;
            task::update(w, &done, json!({"status": "done"}).as_object().unwrap())?;
            task::create(w, &ops, &t("Pack boxes", json!({"planned_start": "2027-01-10"})))?;
            Ok((web, ops))
        })
        .unwrap();
    let csv = |f: export::TaskFilter| ws.svc.store().read(|c| export::tasks_csv(c, &f)).unwrap();
    let all = csv(export::TaskFilter::default());
    assert_eq!(all.lines().count(), 4, "{all}");
    assert!(all.starts_with("Key,Title,Project,Status,Priority,Assignee,Planned start,Planned end,Deadline"));
    assert!(all.contains("'=HYPERLINK"), "formulas are neutralised: {all}");
    assert!(all.contains("\"Every page, \"\"quoted\"\", with commas\""));
    let web_only = csv(export::TaskFilter { project: Some("WEB".into()), ..Default::default() });
    assert_eq!(web_only.lines().count(), 3);
    let open = csv(export::TaskFilter { status: Some("open".into()), ..Default::default() });
    assert_eq!(open.lines().count(), 3);
    let done = csv(export::TaskFilter { status: Some("done".into()), ..Default::default() });
    assert_eq!(done.lines().count(), 2);
    let mine = csv(export::TaskFilter { assignee: Some(me.clone()), ..Default::default() });
    assert_eq!(mine.lines().count(), 2);
    let nobody = csv(export::TaskFilter { assignee: Some("none".into()), ..Default::default() });
    assert_eq!(nobody.lines().count(), 3);
    let december = csv(export::TaskFilter {
        from: Some("2026-12-01".into()),
        to: Some("2026-12-31".into()),
        ..Default::default()
    });
    assert_eq!(december.lines().count(), 3, "the done task finished today: {december}");

    // Read the WEB export back into OPS.
    let parsed = export::parse_csv(&web_only).unwrap();
    let mapping = export::suggest_mapping(&parsed.headers);
    let fields: Vec<Option<&str>> = mapping.iter().map(|m| m.as_deref()).collect();
    assert_eq!(fields[0], None, "Key is not imported");
    assert_eq!(fields[1], Some("title"));
    assert_eq!(fields[3], Some("status"));
    assert_eq!(fields[5], Some("assignee"));
    assert_eq!(fields[10], Some("completed_at"));
    assert_eq!(fields[14], Some("labels"));
    let res = ws.svc.command(&ws.owner, None, |w| cal::import(w, &ops, &mapping, &parsed.rows)).unwrap();
    assert_eq!(res.created, 2, "{:?}", res.skipped);
    let tasks = ws.svc.store().read(|c| crewline_core::service::query::tasks(c, &ops, false)).unwrap();
    let audit = tasks.iter().find(|t| t.title == "Content audit").unwrap();
    assert_eq!(audit.planned_end.as_deref(), Some("2026-12-11"));
    assert_eq!(audit.deadline.as_deref(), Some("2026-12-15"));
    assert_eq!(audit.assignee_id.as_deref(), Some(me.as_str()));
    assert_eq!(audit.priority, "high");
    assert_eq!(audit.estimate_hours, Some(6.5));
    assert_eq!(audit.description, "Every page, \"quoted\", with commas");
    assert_eq!(audit.labels.as_array().unwrap().len(), 1, "the Copy label is made in OPS");
    let formula = tasks.iter().find(|t| t.title.contains("HYPERLINK")).unwrap();
    assert!(formula.title.starts_with('='), "the export's guard is taken off again: {}", formula.title);
    assert_eq!(formula.status, "done");
    let _ = web;
}

#[test]
fn csv_files_are_read_with_their_own_separator() {
    let p = export::parse_csv("\u{feff}Name;Due date;Owner\nOne;2026-12-07;Asha\n\nTwo;7 Dec 2026;\n").unwrap();
    assert_eq!(p.headers, ["Name", "Due date", "Owner"]);
    assert_eq!(p.rows.len(), 2, "an empty line is skipped by the reader");
    let m = export::suggest_mapping(&p.headers);
    assert_eq!(m, [Some("title".into()), Some("deadline".into()), Some("assignee".into())]);
    assert!(export::parse_csv("").is_err());
    let tabs = export::parse_csv("Title\tStatus\nA\tDone\n").unwrap();
    assert_eq!(tabs.rows[0], ["A", "Done"]);
}

#[test]
fn the_json_export_holds_content_and_no_credentials() {
    let ws = common::workspace();
    let me = ws.owner.user_id.clone().unwrap();
    let web = ws
        .svc
        .command(&ws.owner, None, |w| {
            let web = project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )?;
            task::create(w, &web, &t("Content audit", json!({"planned_end": "2026-12-11"})))?;
            Ok(web)
        })
        .unwrap();
    let token = util::new_secret().unwrap();
    let hash = util::sha256_hex(&token);
    ws.svc.command(&ws.owner, None, |w| cal::feed_create(w, &me, Some(&web), &hash)).unwrap();
    ws.svc
        .command(&ws.owner, None, |w| {
            cal::link_save(
                w,
                &cal::LinkInput {
                    user_id: &me,
                    google_email: "asha@example.com",
                    google_hd: None,
                    selection: "mine",
                    projects: &[],
                    refresh_token_enc: "v1:SEALEDTOKEN",
                    purpose: "calendar",
                    scopes: "https://www.googleapis.com/auth/calendar.app.created",
                },
            )
        })
        .unwrap();
    let v = ws.svc.store().read(export::workspace_json).unwrap();
    let text = v.to_string();
    assert_eq!(v["format"], "crewline-workspace-export");
    assert_eq!(v["tables"]["task"][0]["title"], "Content audit");
    assert_eq!(v["tables"]["project"][0]["key"], "WEB");
    assert_eq!(v["tables"]["workspace"][0]["name"], "Northwind Studio");
    assert!(v["activity"].as_array().unwrap().iter().any(|e| e["entity_type"] == "task"));
    for secret in [token.as_str(), hash.as_str(), "SEALEDTOKEN", "asha@example.com", "feed_token", "google_link"] {
        assert!(!text.contains(secret), "the export holds {secret}");
    }
    for t in v["tables"].as_object().unwrap().keys() {
        assert!(crewline_core::service::fields::CONTENT_TABLES.contains(&t.as_str()), "{t}");
    }
}
