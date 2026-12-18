//! The team server with every slice merged (plan, sections 8 to 11):
//! - setup Step 1's "Import a desktop workspace" runs the moves slice's
//!   import, the owner claims the imported workspace, and its events undo;
//! - a workspace `crewline import` staged while the server runs is taken in;
//! - API tokens reach /mcp and the REST routes through the server's guard,
//!   as their person and logged as theirs, and never sign-in or tokens;
//!   feeds answer only their own token;
//! - disabling a person ends their API tokens and calendar feeds at once.

mod common;
mod server_util;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use crewline_core::features::moves::{self, bundle, service as mv};
use crewline_core::service::{query, task};
use serde_json::{Value, json};
use server_util::*;

/// A desktop workspace with the sample and one rename, exported as the
/// desktop's "Move to a server" writes it.
fn exported_desktop() -> (common::Ws, bundle::ExportReport, String) {
    let ws = common::workspace();
    ws.svc
        .command(&ws.owner, None, |w| mv::sample::create(w, chrono::NaiveDate::from_ymd_opt(2026, 12, 18).unwrap()))
        .unwrap();
    let t = ws.svc.store().read(|c| query::task(c, "WEB-5")).unwrap();
    ws.svc
        .command(&ws.owner, None, |w| {
            task::update(w, &t.id, json!({"title": "Write the homepage copy, all pages"}).as_object().unwrap())
        })
        .unwrap();
    let r = bundle::export_bundle(&ws.svc, &ws.owner, ws.dir.path(), None, None).unwrap();
    (ws, r, t.title)
}

async fn upload(s: &Srv, token: &str, bytes: Vec<u8>) -> Reply {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/server/setup/import")
        .header(header::HOST, s.cfg.authority.clone())
        .header(header::ORIGIN, s.cfg.origin.clone())
        .header("x-setup-token", token)
        .header(header::CONTENT_LENGTH, bytes.len())
        .body(Body::from(bytes))
        .unwrap();
    s.reply(req, None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn setup_imports_a_desktop_workspace_and_its_owner_claims_it() {
    let (_desk, exported, old_title) = exported_desktop();
    let s = server();
    let token = s.setup_token();
    let bytes = std::fs::read(&exported.path).unwrap();
    let r = upload(&s, &token, bytes.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let report = &r.body["report"];
    assert!(report["events"].as_u64().unwrap() > 10, "{report}");
    let owner_id = report["owner_id"].as_str().unwrap().to_string();
    // Still waiting for its owner's email and password.
    assert_eq!(s.get("/api/server/status", None).await.body["setup"]["required"], json!(true));
    // A second import into the same server is refused.
    let again = upload(&s, &s.setup_token(), bytes.clone()).await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{:?}", again.body);

    let name = report["owner_name"].as_str().unwrap().to_string();
    let r = s
        .post(
            "/api/server/setup/owner",
            None,
            json!({ "token": s.setup_token(), "name": name, "email": "asha@example.com", "password": PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["user_id"], json!(owner_id), "the desktop's owner row became the server's owner");
    let owner = r.cookie().unwrap();
    let st = s.get("/api/server/setup", Some(&owner)).await;
    assert_eq!(st.body["setup"]["step"], json!(3), "an imported workspace skips Step 2: {:?}", st.body);
    // Step 1 is closed for good now.
    assert_eq!(upload(&s, &token, bytes).await.status, StatusCode::FORBIDDEN);

    // The workspace is here, with its history marked imported.
    let projects = s.get("/api/projects", Some(&owner)).await;
    assert!(projects.body.as_array().unwrap().iter().any(|p| p["key"] == "WEB"), "{:?}", projects.body);
    let log = s.get("/api/events?project=WEB&type=task&action=updated&limit=50", Some(&owner)).await;
    assert_eq!(log.status, StatusCode::OK, "{:?}", log.body);
    let rename = log
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["changes"].as_array().is_some_and(|c| c.iter().any(|x| x["field"] == "title")))
        .cloned()
        .expect("the rename came over");
    assert!(rename["imported_at"].is_string(), "{rename}");
    // Undoing one imported event works like a native one.
    let r = s
        .post(
            &format!("/api/events/{}/revert", rename["id"].as_str().unwrap()),
            Some(&owner),
            json!({ "batch": false, "confirm": true }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["reverted"], json!(true), "{:?}", r.body);
    let t = s.get("/api/tasks/WEB-5", Some(&owner)).await;
    assert_eq!(t.body["title"], json!(old_title));
    // Search finds the imported tasks (the index was filled on import).
    let found = s.get("/api/ai/search?q=homepage", Some(&owner)).await;
    assert_eq!(found.status, StatusCode::OK, "{:?}", found.body);
    assert!(found.body["tasks"].as_array().is_some_and(|t| !t.is_empty()), "{:?}", found.body);
    // Imported history notifies nobody: only what happens here does.
    let n = s.get("/api/notifications/count", Some(&owner)).await;
    assert_eq!(n.status, StatusCode::OK, "{:?}", n.body);
    let made: i64 = s.db().query_row("SELECT count(*) FROM notification", [], |r| r.get(0)).unwrap();
    assert_eq!(made, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn new_dates_on_the_task_page_push_its_successors_in_the_same_batch() {
    let s = server();
    let owner = s.owner().await;
    let web = s.project(&owner, "WEB").await;
    let r = s
        .call(Method::PATCH, &format!("/api/projects/{web}"), Some(&owner), Some(json!({ "auto_schedule": true })))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let mk =
        |title: &str, start: &str, end: &str| json!({ "title": title, "planned_start": start, "planned_end": end });
    let a = s.post(&format!("/api/projects/{web}/tasks"), Some(&owner), mk("Brief", "2026-12-07", "2026-12-08")).await;
    let b = s.post(&format!("/api/projects/{web}/tasks"), Some(&owner), mk("Review", "2026-12-09", "2026-12-09")).await;
    let (a, b) = (a.body["id"].as_str().unwrap().to_string(), b.body["id"].as_str().unwrap().to_string());
    let d = s.post("/api/schedule/dependencies", Some(&owner), json!({ "predecessor_id": a, "successor_id": b })).await;
    assert_eq!(d.status, StatusCode::OK, "{:?}", d.body);
    // The task page saves new dates with PATCH.
    let r = s
        .call(
            Method::PATCH,
            &format!("/api/tasks/{a}"),
            Some(&owner),
            Some(json!({ "planned_start": "2026-12-10", "planned_end": "2026-12-11" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let c = s.db();
    let (start, batch_b): (String, String) = c
        .query_row(
            "SELECT t.planned_start, (SELECT batch_id FROM activity_event WHERE entity_id = t.id ORDER BY seq DESC LIMIT 1)
               FROM task t WHERE t.id = ?1",
            [&b],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(start, "2026-12-14", "pushed to the next working day after the new end");
    let batch_a: String = c
        .query_row("SELECT batch_id FROM activity_event WHERE entity_id = ?1 ORDER BY seq DESC LIMIT 1", [&a], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(batch_a, batch_b, "one batch, one undo");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_workspace_staged_while_the_server_runs_is_imported_in_setup() {
    let (_desk, exported, _) = exported_desktop();
    let s = server();
    // `crewline import` with the server holding the folder stages the file.
    let staged = moves::stage_import(s.dir.path(), &exported.path).unwrap();
    assert!(staged.exists());
    // The setup page polls the status: the server takes the file in.
    let st = s.get("/api/server/status", None).await;
    assert_eq!(st.status, StatusCode::OK, "{:?}", st.body);
    assert!(!staged.exists(), "the staged file is used up");
    let (name, events): (String, i64) = s
        .db()
        .query_row(
            "SELECT (SELECT name FROM workspace), (SELECT count(*) FROM activity_event WHERE imported_at IS NOT NULL)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(events > 10, "{events}");
    assert!(!name.is_empty());
    assert_eq!(st.body["setup"]["required"], json!(true), "the owner still claims it");
}

fn bearer(t: &str) -> Opts {
    Opts { headers: vec![("authorization".into(), format!("Bearer {t}"))], ..Default::default() }
}

async fn http_token(s: &Srv, cookie: &str, name: &str) -> String {
    let r = s
        .post("/api/ai/tokens", Some(cookie), json!({ "name": name, "access": "read_write", "channel": "http" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    r.body["secret"].as_str().unwrap().to_string()
}

/// The JSON of an answer, or of the data line of a one-event SSE stream.
fn rpc(r: &Reply) -> Value {
    if !r.body.is_string() {
        return r.body.clone();
    }
    r.body
        .as_str()
        .unwrap()
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .find_map(|d| serde_json::from_str(d.trim()).ok())
        .unwrap_or(Value::Null)
}

async fn mcp_init(s: &Srv, o: &Opts) -> Reply {
    let mut o = o.clone();
    o.headers.push(("accept".into(), "application/json, text/event-stream".into()));
    s.send(
        Method::POST,
        "/mcp",
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                     "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } })),
        &o,
    )
    .await
}

async fn feed(s: &Srv, cookie: &str) -> String {
    let r = s.post("/api/calendar/feeds", Some(cookie), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    r.body["path"].as_str().unwrap().to_string()
}

async fn feed_text(s: &Srv, path: &str) -> (StatusCode, String) {
    let r = s.get(path, None).await;
    (r.status, r.body.as_str().unwrap_or_default().to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tokens_reach_mcp_and_the_api_as_their_person_and_feeds_answer_their_own_token() {
    let s = server();
    let owner = s.owner().await;
    let web = s.project(&owner, "WEB").await;
    let me = s.me(&owner).await["user"]["id"].as_str().unwrap().to_string();
    let t = s
        .post(
            &format!("/api/projects/{web}/tasks"),
            Some(&owner),
            json!({ "title": "Launch plan", "assignee_id": me, "planned_start": "2026-12-21", "planned_end": "2026-12-22" }),
        )
        .await;
    assert_eq!(t.status, StatusCode::OK, "{:?}", t.body);
    let tok = http_token(&s, &owner, "Claude Code").await;

    // /mcp takes the API token; a session alone is not enough there.
    let r = mcp_init(&s, &bearer(&tok)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(rpc(&r)["result"]["protocolVersion"], json!("2025-06-18"), "{:?}", r.body);
    let r = mcp_init(&s, &Opts { cookie: Some(owner.clone()), ..Default::default() }).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{:?}", r.body);
    let r = mcp_init(&s, &bearer("crw_0000000000000000000000000000000000000000000000000000000000000000")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // The REST API through the server's guard, as the token's person.
    let r = s.send(Method::GET, "/api/projects", None, &bearer(&tok)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body[0]["key"], json!("WEB"));
    let r = s.send(Method::PATCH, "/api/tasks/WEB-1", Some(json!({ "title": "Launch plan v2" })), &bearer(&tok)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let (via, agent, actor): (String, Option<String>, String) = s
        .db()
        .query_row("SELECT via, agent, actor_id FROM activity_event ORDER BY seq DESC LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!((via.as_str(), agent.as_deref(), actor.as_str()), ("api", Some("Claude Code"), me.as_str()));
    // Never sign-in, accounts or tokens.
    for (m, p) in [(Method::GET, "/api/auth/me"), (Method::GET, "/api/ai/tokens"), (Method::GET, "/api/admin/users")] {
        let r = s.send(m.clone(), p, None, &bearer(&tok)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p}: {:?}", r.body);
    }
    // A bad token on the API is refused, not taken for no one.
    let r = s.send(Method::GET, "/api/projects", None, &bearer("crw_nope")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // The person's feed, with no session at all; any other token gets an
    // empty calendar, never a challenge.
    let path = feed(&s, &owner).await;
    let (st, ics) = feed_text(&s, &path).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ics.contains("Launch plan v2"), "{ics}");
    let (st, ics) = feed_text(&s, "/feed/not-a-real-token-at-all.ics").await;
    assert_eq!(st, StatusCode::OK);
    assert!(!ics.contains("BEGIN:VEVENT"), "{ics}");
    // A feed is not an API route: the session cookie does not open it.
    let r = s.get("/feed/not-a-real-token-at-all.ics", Some(&owner)).await;
    assert!(!r.body.as_str().unwrap_or_default().contains("Launch plan"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disabling_a_person_ends_their_api_tokens_and_feeds() {
    let s = server();
    let owner = s.owner().await;
    let web = s.project(&owner, "WEB").await;
    let member = s.join(&owner, "mo@example.com", "member", json!([])).await;
    let mid = s.me(&member).await["user"]["id"].as_str().unwrap().to_string();
    let t = s
        .post(
            &format!("/api/projects/{web}/tasks"),
            Some(&owner),
            json!({ "title": "Mo's task", "assignee_id": mid, "planned_start": "2026-12-21", "planned_end": "2026-12-22" }),
        )
        .await;
    assert_eq!(t.status, StatusCode::OK, "{:?}", t.body);
    let tok = http_token(&s, &member, "Mo's Claude").await;
    let path = feed(&s, &member).await;
    assert_eq!(s.send(Method::GET, "/api/projects", None, &bearer(&tok)).await.status, StatusCode::OK);
    assert_eq!(mcp_init(&s, &bearer(&tok)).await.status, StatusCode::OK);
    assert!(feed_text(&s, &path).await.1.contains("Mo's task"));

    let r = s.post(&format!("/api/admin/users/{mid}/disable"), Some(&owner), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);

    assert_eq!(s.send(Method::GET, "/api/projects", None, &bearer(&tok)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(mcp_init(&s, &bearer(&tok)).await.status, StatusCode::UNAUTHORIZED);
    let (st, ics) = feed_text(&s, &path).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!ics.contains("Mo's task"), "{ics}");
    // Revoked for good, in the batch that disabled them; enabling them
    // again does not bring the token or the link back.
    let c = s.db();
    let batch: String = c
        .query_row(
            "SELECT batch_id FROM activity_event WHERE entity_type = 'user_access' AND entity_id = ?1 ORDER BY seq DESC LIMIT 1",
            [&mid],
            |r| r.get(0),
        )
        .unwrap();
    let kinds: Vec<String> = c
        .prepare("SELECT entity_type FROM activity_event WHERE batch_id = ?1 ORDER BY seq")
        .unwrap()
        .query_map([&batch], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(kinds.contains(&"api_token".to_string()), "{kinds:?}");
    assert!(kinds.iter().any(|k| k.contains("feed")), "{kinds:?}");
    let (tokens, feeds): (i64, i64) = c
        .query_row(
            "SELECT (SELECT count(*) FROM api_token WHERE user_id = ?1 AND revoked_at IS NULL),
                    (SELECT count(*) FROM feed_token WHERE user_id = ?1 AND revoked_at IS NULL)",
            [&mid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((tokens, feeds), (0, 0));
    let r = s.post(&format!("/api/admin/users/{mid}/enable"), Some(&owner), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(s.send(Method::GET, "/api/projects", None, &bearer(&tok)).await.status, StatusCode::UNAUTHORIZED);
    assert!(!feed_text(&s, &path).await.1.contains("Mo's task"));
    let _: Value = Value::Null;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revoke_every_api_token_and_calendar_link_after_a_restore() {
    let s = server();
    let owner = s.owner().await;
    s.project(&owner, "WEB").await;
    let member = s.join(&owner, "mo@example.com", "member", json!([])).await;
    let (t1, t2) = (http_token(&s, &owner, "Owner's Claude").await, http_token(&s, &member, "Mo's Claude").await);
    let (f1, f2) = (feed(&s, &owner).await, feed(&s, &member).await);
    // Members may not do it.
    let r = s.post("/api/admin/restore/revoke-tokens", Some(&member), json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    assert_eq!(s.send(Method::GET, "/api/projects", None, &bearer(&t2)).await.status, StatusCode::OK);

    let r = s.post("/api/admin/restore/revoke-tokens", Some(&owner), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!((r.body["tokens_revoked"].as_i64(), r.body["feeds_revoked"].as_i64()), (Some(2), Some(2)));
    for t in [&t1, &t2] {
        assert_eq!(s.send(Method::GET, "/api/projects", None, &bearer(t)).await.status, StatusCode::UNAUTHORIZED);
    }
    for f in [&f1, &f2] {
        let (st, ics) = feed_text(&s, f).await;
        assert_eq!(st, StatusCode::OK);
        assert!(!ics.contains("BEGIN:VEVENT"));
    }
    // One command: the revocations share a batch, logged as the admin.
    let c = s.db();
    let (batches, actors): (i64, i64) = c
        .query_row(
            "SELECT count(DISTINCT batch_id), count(DISTINCT actor_id) FROM activity_event
              WHERE entity_type IN ('api_token', 'feed_token') AND action IN ('revoked', 'deleted', 'updated')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((batches, actors), (1, 1));
}
