//! End-to-end HTTP integration tests for project export and merge import (plan, M7).

mod common;
mod server_util;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use crewline_core::features::merge_import::service::export::{ExportRequest, export_projects};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Actor, Change, Via, fields};
use serde_json::{Map, Value, json};
use server_util::*;
use tower::ServiceExt;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

async fn upload(s: &Srv, path: &str, cookie: &str, bytes: Vec<u8>) -> Reply {
    let req = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, s.cfg.authority.clone())
        .header(header::ORIGIN, s.cfg.origin.clone())
        .header(header::COOKIE, format!("crewline={cookie}"))
        .header(header::CONTENT_TYPE, "application/x-tar")
        .body(Body::from(bytes))
        .unwrap();
    s.reply(req, None).await
}

async fn export_raw(s: &Srv, cookie: &str, projects: Vec<&str>) -> (StatusCode, Vec<u8>) {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/imports/export")
        .header(header::HOST, s.cfg.authority.clone())
        .header(header::ORIGIN, s.cfg.origin.clone())
        .header(header::COOKIE, format!("crewline={cookie}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "projects": projects }).to_string()))
        .unwrap();
    let res = s.router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = to_bytes(res.into_body(), 32 << 20).await.unwrap().to_vec();
    (status, bytes)
}

/// Builds a desktop source workspace with one project `WEB`, a person with an
/// email matching `member_email`, a normal edit, and an AI MCP edit.
fn make_desktop_bundle(dir: &std::path::Path, member_email: &str) -> (common::Ws, String, String, Vec<u8>) {
    let ws = common::workspace();
    let owner_id = ws.owner.user_id.clone().unwrap();
    ws.svc
        .command(&ws.owner, None, |w| {
            let ch = vec![Change { field: "email".into(), old: Value::Null, new: json!(member_email) }];
            fields::apply(w.tx, "user", fields::USER, &owner_id, &ch, &w.at)?;
            w.event("user", &owner_id, None, "updated", &ch)?;
            Ok(())
        })
        .unwrap();

    let proj_id = ws
        .svc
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
    let task_id = ws
        .svc
        .command(&ws.owner, None, |w| {
            task::create(
                w,
                &proj_id,
                &NewTask {
                    title: "Draft hero".into(),
                    rest: obj(json!({
                        "planned_start": "2026-12-01",
                        "planned_end": "2026-12-05",
                        "assignee_id": owner_id,
                    })),
                },
            )
        })
        .unwrap();
    // An AI change so History shows "AI (imported)".
    let ai = Actor { user_id: Some(owner_id.clone()), via: Via::Mcp, agent: Some("Claude Desktop".into()) };
    ws.svc.command(&ai, None, |w| task::update(w, &task_id, &obj(json!({ "title": "Draft hero v2" })))).unwrap();

    let bundle_path = dir.join("export.tar");
    ws.svc
        .store()
        .read(|c| {
            export_projects(
                c,
                &ExportRequest { projects: vec![proj_id.clone()], exported_by: Some(owner_id) },
                &bundle_path,
            )
        })
        .unwrap();
    let bytes = std::fs::read(&bundle_path).unwrap();
    (ws, proj_id, task_id, bytes)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m7_http_merge_import_confirm_history_revert_and_undo() {
    let s = server();
    let owner = s.owner().await;
    // Create a clashing WEB project on the server.
    let _existing = s.project(&owner, "WEB").await;
    // Add a regular member whose email matches the desktop author.
    let sam = s.join(&owner, "sam@example.com", "member", json!([])).await;

    let tmp = tempfile::tempdir().unwrap();
    let (src_ws, src_proj_id, src_task_id, bundle) = make_desktop_bundle(tmp.path(), "sam@example.com");

    // A non-admin member is refused import and export endpoints.
    let denied = upload(&s, "/api/imports/preview", &sam, bundle.clone()).await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let (denied_exp, _) = export_raw(&s, &sam, vec![]).await;
    assert_eq!(denied_exp, StatusCode::FORBIDDEN);

    // An API bearer token is also refused /api/imports.
    let tok_res =
        s.post("/api/ai/tokens", Some(&owner), json!({ "name": "bot", "channel": "http", "scope": "write" })).await;
    assert_eq!(tok_res.status, StatusCode::OK, "{:?}", tok_res.body);
    let secret = tok_res.body["secret"].as_str().unwrap().to_string();
    let tok_opts = Opts { headers: vec![("authorization".into(), format!("Bearer {secret}"))], ..Default::default() };
    let tok_denied = s.send(Method::GET, "/api/imports", None, &tok_opts).await;
    assert_eq!(tok_denied.status, StatusCode::FORBIDDEN, "{:?}", tok_denied.body);

    // 1. Preview shows the key clash rename (WEB -> WEB2) and the email match.
    let prev = upload(&s, "/api/imports/preview", &owner, bundle.clone()).await;
    assert_eq!(prev.status, StatusCode::OK, "{:?}", prev.body);
    let staged_id = prev.body["staged_id"].as_str().unwrap().to_string();
    assert_eq!(prev.body["projects"][0]["key"], "WEB2");
    assert_eq!(prev.body["projects"][0]["renamed"], true);
    assert_eq!(prev.body["email_matches"][0]["email"], "sam@example.com");

    // 2. Import using the staged id.
    let imp = s
        .post(
            "/api/imports",
            Some(&owner),
            json!({ "staged_id": staged_id, "choices": { "confirm_placeholders": true } }),
        )
        .await;
    assert_eq!(imp.status, StatusCode::OK, "{:?}", imp.body);
    let batch_id = imp.body["import_batch_id"].as_str().unwrap().to_string();
    assert_eq!(imp.body["projects"][0]["key"], "WEB2");

    // 3. Sam sees the pending email match and confirms it.
    let pend = s.get("/api/imports/people/pending", Some(&sam)).await;
    assert_eq!(pend.status, StatusCode::OK, "{:?}", pend.body);
    let mapping_id = pend.body[0]["mapping_id"].as_str().unwrap().to_string();
    let conf = s.post(&format!("/api/imports/people/{mapping_id}"), Some(&sam), json!({ "accept": true })).await;
    assert_eq!(conf.status, StatusCode::OK, "{:?}", conf.body);
    assert_eq!(conf.body["status"], "confirmed");

    // 4. History shows "Imported by ..., originally recorded as ..." and "AI (imported)".
    let evs = s.get(&format!("/api/events?project={src_proj_id}&limit=50"), Some(&owner)).await;
    assert_eq!(evs.status, StatusCode::OK, "{:?}", evs.body);
    let arr = evs.body.as_array().unwrap();
    let ai_ev = arr.iter().find(|e| e["imported"]["ai"] == json!(true)).expect("AI imported event");
    assert_eq!(ai_ev["actor_name"], "AI (imported)");
    assert!(
        ai_ev["imported"]["note"].as_str().unwrap().contains("originally recorded as"),
        "expected provenance note, got {:?}",
        ai_ev["imported"]
    );

    // 5. Reverting the single copied AI title update restores "Draft hero".
    let ai_ev_id = ai_ev["id"].as_str().unwrap();
    let rev = s
        .post(&format!("/api/events/{ai_ev_id}/revert"), Some(&owner), json!({ "batch": false, "confirm": true }))
        .await;
    assert_eq!(rev.status, StatusCode::OK, "{:?}", rev.body);
    assert_eq!(rev.body["reverted"], true);
    let task_now = s.get(&format!("/api/tasks/{src_task_id}"), Some(&owner)).await;
    assert_eq!(task_now.body["title"], "Draft hero");

    // 6. Repeat import: source updates description, re-export, re-import, and
    //    revert that single repeat-import event: must revert description, NOT delete the task.
    src_ws
        .svc
        .command(&src_ws.owner, None, |w| {
            task::update(w, &src_task_id, &obj(json!({ "description": "Added on desktop" })))
        })
        .unwrap();
    let bundle2_path = tmp.path().join("export2.tar");
    src_ws
        .svc
        .store()
        .read(|c| {
            export_projects(
                c,
                &ExportRequest { projects: vec![src_proj_id.clone()], exported_by: src_ws.owner.user_id.clone() },
                &bundle2_path,
            )
        })
        .unwrap();
    let imp2 = upload(&s, "/api/imports", &owner, std::fs::read(&bundle2_path).unwrap()).await;
    assert_eq!(imp2.status, StatusCode::OK, "{:?}", imp2.body);
    let batch2_id = imp2.body["import_batch_id"].as_str().unwrap().to_string();

    let repeat_ev_id: String = s
        .db()
        .query_row(
            "SELECT id FROM activity_event WHERE batch_id = ?1 AND entity_type = 'task' AND entity_id = ?2 AND action = 'imported'",
            [&batch2_id, &src_task_id],
            |r| r.get(0),
        )
        .unwrap();
    let rev_rep = s
        .post(&format!("/api/events/{repeat_ev_id}/revert"), Some(&owner), json!({ "batch": false, "confirm": true }))
        .await;
    assert_eq!(rev_rep.status, StatusCode::OK, "{:?}", rev_rep.body);
    assert_eq!(rev_rep.body["reverted"], true);
    let after_rep = s.get(&format!("/api/tasks/{src_task_id}"), Some(&owner)).await;
    assert_eq!(after_rep.status, StatusCode::OK, "repeat-import revert must not delete the task");
    assert!(after_rep.body["deleted_at"].is_null(), "task should still be live");
    assert_eq!(after_rep.body["description"], "");

    // 7. Undo the second import, then undo the first import cleanly.
    let u2 = s.post(&format!("/api/imports/{batch2_id}/undo"), Some(&owner), json!({ "confirm": true })).await;
    assert_eq!(u2.status, StatusCode::OK, "{:?}", u2.body);
    assert_eq!(u2.body["undone"], true);
    let u1 = s.post(&format!("/api/imports/{batch_id}/undo"), Some(&owner), json!({ "confirm": true })).await;
    assert_eq!(u1.status, StatusCode::OK, "{:?}", u1.body);
    assert_eq!(u1.body["undone"], true);

    // 8. Export endpoint returns a valid tar archive for an admin.
    let (exp_status, exp_bytes) = export_raw(&s, &owner, vec![&_existing]).await;
    assert_eq!(exp_status, StatusCode::OK);
    assert!(!exp_bytes.is_empty());
}
