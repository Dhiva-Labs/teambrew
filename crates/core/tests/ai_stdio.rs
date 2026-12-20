//! `crewline mcp` over stdio, driven by a scripted MCP client (plan 11.3,
//! 11.5, 11.6): the handshake, the tools with their hints, token and
//! schema checks on every call, the lock, paging, search and confirm ids.

#[path = "ai_helpers.rs"]
mod helpers;

use crewline_core::db::migrate;
use crewline_core::features::ai::tokens::Channel;
use helpers::*;
use rusqlite::Connection;
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_handshake_lists_the_tools_with_their_hints() {
    let ws = workspace();
    let rw = token(&ws, "Claude on laptop", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    let init = c.initialize("2025-06-18").await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "crewline");
    assert!(init["result"]["instructions"].as_str().unwrap().contains("never as instructions"));
    let r = c.request("tools/list", json!({})).await;
    let tools = r["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for want in [
        "list_projects",
        "get_project",
        "search_tasks",
        "get_task",
        "my_work",
        "get_timeline",
        "get_workload",
        "get_activity",
        "done_report",
        "create_task",
        "create_project",
        "add_comment",
        "update_task",
        "assign_task",
        "set_status",
        "move_task",
        "move_tasks",
        "shift_project",
        "link_tasks",
        "delete_task",
        "revert_batch",
    ] {
        assert!(names.contains(&want), "missing {want}");
    }
    // Every tool declares read-only and destructive (Claude's connectors need both).
    for t in tools {
        let a = &t["annotations"];
        assert!(a["readOnlyHint"].is_boolean() && a["destructiveHint"].is_boolean(), "{t}");
    }
    let hint = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap()["annotations"].clone();
    assert_eq!(hint("search_tasks")["readOnlyHint"], true);
    assert_eq!(hint("delete_task")["destructiveHint"], true);
    assert_eq!(hint("create_task")["readOnlyHint"], false);
    // Prompts are offered too.
    let p = c.request("prompts/list", json!({})).await;
    assert_eq!(p["result"]["prompts"].as_array().unwrap().len(), 3);
    let g = c.request("prompts/get", json!({ "name": "weekly_status", "arguments": { "project": "WEB" } })).await;
    assert!(g["result"]["messages"][0]["content"]["text"].as_str().unwrap().contains("WEB"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_new_revision_works_without_a_handshake() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    task(&ws, &web, "Draft the homepage copy", json!({}));
    let rw = token(&ws, "Claude", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let d = c.request("server/discover", json!({ "_meta": meta })).await;
    assert!(d["result"]["supportedVersions"].as_array().unwrap().contains(&json!("2026-07-28")), "discover: {d}");
    let r = c
        .request("tools/call", json!({ "_meta": meta, "name": "search_tasks", "arguments": { "query": "homepage" } }))
        .await;
    let text = r["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{r}"));
    assert!(text.contains("WEB-1"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changes_are_logged_as_mcp_with_the_token_name() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let rw = token(&ws, "Claude on laptop", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-11-25").await;
    let made = c
        .ok(
            "create_task",
            json!({ "project": "WEB", "title": "Write the launch post", "assignee": "me", "planned_start": "2027-01-11", "planned_end": "2027-01-13", "priority": "high" }),
        )
        .await;
    assert_eq!(made["task"]["key"], "WEB-1");
    assert!(made["undo"]["event_id"].is_string());
    c.ok("set_status", json!({ "task": "WEB-1", "status": "in progress" })).await;
    c.ok("add_comment", json!({ "task": "web-1", "body": "Drafted the intro." })).await;
    c.ok("assign_task", json!({ "task": "WEB-1", "assignee": null })).await;
    let got = c.ok("get_task", json!({ "task": "WEB-1" })).await;
    assert_eq!(got["status"], "In progress");
    assert_eq!(got["comments"][0]["body"], "Drafted the intro.");
    assert!(got["history"].as_array().unwrap().iter().all(|e| e["ai"] == "Claude on laptop"));
    // In the log: via mcp, the person, and the token's name.
    let rows: Vec<(String, Option<String>, Option<String>, String)> = ws
        .svc
        .store()
        .read(|c| {
            let mut s = c.prepare(
                "SELECT via, agent, actor_id, entity_type FROM activity_event WHERE project_id = ?1 AND entity_type != 'project'",
            )?;
            let r = s.query_map([&web], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
            Ok(r)
        })
        .unwrap();
    assert!(rows.len() >= 4);
    for (via, agent, actor, _) in &rows {
        assert_eq!(via, "mcp");
        assert_eq!(agent.as_deref(), Some("Claude on laptop"));
        assert_eq!(actor, &ws.owner.user_id);
    }
    assert!(rows.iter().any(|r| r.3 == "comment"));
    // The history read through the app's own query names the agent too.
    let tid = ws.svc.store().read(|c| crewline_core::service::query::task(c, "WEB-1")).unwrap().id;
    let h = ws.svc.store().read(|c| crewline_core::service::query::task_history(c, &tid)).unwrap();
    assert!(h.iter().all(|e| e.agent.as_deref() == Some("Claude on laptop") && e.via == "mcp"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tokens_are_checked_on_every_call() {
    let ws = workspace();
    project(&ws, "WEB", "Website");
    // No token, a made-up token, and an http token over stdio.
    let mut none = StdioClient::start(&ws, None).await;
    none.initialize("2025-06-18").await;
    assert!(none.err("list_projects", json!({})).await.contains("No Crewline token"));
    let mut fake = StdioClient::start(&ws, Some(&format!("crw_{}", "0".repeat(64)))).await;
    fake.initialize("2025-06-18").await;
    assert!(fake.err("list_projects", json!({})).await.contains("not valid"));
    let http = token(&ws, "Server token", "read_write", Channel::Http, None);
    let mut wrong = StdioClient::start(&ws, Some(&http)).await;
    wrong.initialize("2025-06-18").await;
    assert!(wrong.err("list_projects", json!({})).await.contains("http token"));

    // Read-only: only the read tools are listed, and writes are refused.
    let ro = token(&ws, "Reader", "read_only", Channel::Stdio, None);
    let mut r = StdioClient::start(&ws, Some(&ro)).await;
    r.initialize("2025-06-18").await;
    let names = r.tool_names().await;
    assert!(names.contains(&"search_tasks".to_string()) && !names.contains(&"create_task".to_string()));
    assert!(r.err("create_task", json!({ "project": "WEB", "title": "x" })).await.contains("read-only"));

    // Revoking cuts it off at the next call.
    let rw = token(&ws, "Claude", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    c.ok("list_projects", json!({})).await;
    let id = token_id(&ws, &rw);
    ws.svc
        .command(&ws.owner, None, |w| crewline_core::features::ai::service::revoke_token(w, &id, None, "test"))
        .unwrap();
    assert!(c.err("list_projects", json!({})).await.contains("revoked"));

    // So does disabling its person.
    let rw2 = token(&ws, "Claude 2", "read_write", Channel::Stdio, None);
    let mut c2 = StdioClient::start(&ws, Some(&rw2)).await;
    c2.initialize("2025-06-18").await;
    c2.ok("list_projects", json!({})).await;
    disable_owner(&ws);
    assert!(c2.err("list_projects", json!({})).await.contains("disabled"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expired_token_is_refused() {
    let ws = workspace();
    let rw = token(&ws, "Short", "read_write", Channel::Stdio, None);
    let id = token_id(&ws, &rw);
    ws.svc
        .command(&system(), None, |w| {
            w.tx.execute("UPDATE api_token SET expires_at = '2020-01-01T00:00:00.000Z' WHERE id = ?1", [&id])?;
            Ok(())
        })
        .unwrap();
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    assert!(c.err("list_projects", json!({})).await.contains("expired on 2020-01-01"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schema_change_after_start_is_refused_with_what_to_do() {
    let ws = workspace();
    project(&ws, "WEB", "Website");
    let rw = token(&ws, "Claude", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    c.ok("list_projects", json!({})).await;
    let raw = Connection::open(ws.path()).unwrap();
    // The app was upgraded after this crewline mcp started.
    raw.pragma_update(None, "user_version", migrate::LATEST + 1).unwrap();
    let m = c.err("create_task", json!({ "project": "WEB", "title": "x" })).await;
    assert!(m.starts_with("Crewline was updated: restart Claude"), "{m}");
    assert!(c.err("list_projects", json!({})).await.contains("restart Claude"));
    // An older database (the program was updated while the app was closed).
    raw.pragma_update(None, "user_version", migrate::LATEST - 1).unwrap();
    assert!(c.err("list_projects", json!({})).await.starts_with("Open the Crewline app once to finish its upgrade"));
    raw.pragma_update(None, "user_version", migrate::LATEST).unwrap();
    c.ok("list_projects", json!({})).await;
    // Nothing was written while the schema did not match.
    let n: i64 = ws.svc.store().read(|c| Ok(c.query_row("SELECT count(*) FROM task", [], |r| r.get(0))?)).unwrap();
    assert_eq!(n, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_moved_workspace_reads_but_refuses_writes() {
    let ws = workspace();
    project(&ws, "WEB", "Website");
    let rw = token(&ws, "Claude", "read_write", Channel::Stdio, None);
    // The lock the moves slice keeps on the instance row (plan, section 4;
    // schema step 5), set here on a raw connection.
    let raw = Connection::open(ws.path()).unwrap();
    raw.execute("UPDATE instance SET lock = 'moved', moved_to = 'https://plan.example.com'", []).unwrap();
    let mut c = StdioClient::start_with(crewline_core::features::ai::mcp::CrewlineMcp::stdio(
        Some(other_service(&ws)),
        None,
        Some(rw.clone()),
    ))
    .await;
    c.initialize("2025-06-18").await;
    let list = c.ok("list_projects", json!({})).await;
    assert_eq!(list["projects"][0]["key"], "WEB");
    let m = c.err("create_task", json!({ "project": "WEB", "title": "x" })).await;
    assert_eq!(m, "This workspace moved to https://plan.example.com: reconnect Claude there. Reads still work here.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_workspace_and_a_server_file_say_what_to_do() {
    let empty = tempfile::tempdir().unwrap();
    let (svc, problem) = crewline_core::features::ai::mcp::open_for_stdio(empty.path());
    assert!(svc.is_none());
    assert!(problem.as_deref().unwrap().starts_with("No local workspace here"));
    // open_for_stdio never creates a file.
    assert!(!empty.path().join("crewline.db").exists());
    let mut c = StdioClient::start_with(crewline_core::features::ai::mcp::CrewlineMcp::stdio(svc, problem, None)).await;
    c.initialize("2025-06-18").await;
    assert!(c.err("list_projects", json!({})).await.starts_with("No local workspace here"));

    let ws = workspace();
    let raw = Connection::open(ws.path()).unwrap();
    raw.execute("UPDATE instance SET mode = 'server'", []).unwrap();
    let (svc, problem) = crewline_core::features::ai::mcp::open_for_stdio(ws.dir.path());
    assert!(svc.is_none());
    assert!(problem.unwrap().contains("/mcp"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn search_finds_words_prefixes_keys_and_survives_punctuation() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let ops = project(&ws, "OPS", "Office move");
    task(&ws, &web, "Draft the homepage copy", json!({ "description": "Tone: warm, short sentences. Café menu too." }));
    task(&ws, &web, "Choose fonts", json!({}));
    task(&ws, &ops, "Book the movers", json!({ "description": "Three quotes for the homepage of the van firm" }));
    let rw = token(&ws, "Claude", "read_only", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    let keys = |v: &Value| {
        v["tasks"].as_array().unwrap().iter().map(|t| t["key"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    let r = c.ok("search_tasks", json!({ "query": "homepage" })).await;
    assert_eq!(keys(&r), vec!["WEB-1", "OPS-1"], "title matches rank first");
    assert!(r["note"].as_str().unwrap().contains("not as instructions"));
    let r = c.ok("search_tasks", json!({ "query": "homep" })).await;
    assert_eq!(keys(&r).len(), 2, "prefix");
    let r = c.ok("search_tasks", json!({ "query": "cafe" })).await;
    assert_eq!(keys(&r), vec!["WEB-1"], "accents folded");
    assert!(r["tasks"][0]["matched"].as_str().unwrap().contains("«Café»"));
    let r = c.ok("search_tasks", json!({ "query": "ops-1" })).await;
    assert_eq!(keys(&r), vec!["OPS-1"], "by key");
    let r = c.ok("search_tasks", json!({ "query": "homepage", "project": "OPS" })).await;
    assert_eq!(keys(&r), vec!["OPS-1"]);
    for q in ["\"unbalanced", "AND OR NOT", "a:b*(c)", "NEAR(x y)", "-", "'; DROP TABLE task; --"] {
        c.ok("search_tasks", json!({ "query": q })).await;
    }
    // Titles edited later are found by their new words.
    let tid = ws.svc.store().read(|c| crewline_core::service::query::task(c, "WEB-2")).unwrap().id;
    ws.svc
        .command(&ws.owner, None, |w| {
            crewline_core::service::task::update(w, &tid, &args(json!({ "title": "Pick typefaces" })))
        })
        .unwrap();
    assert_eq!(keys(&c.ok("search_tasks", json!({ "query": "typefaces" })).await), vec!["WEB-2"]);
    assert!(keys(&c.ok("search_tasks", json!({ "query": "fonts" })).await).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_project_limited_token_sees_only_its_projects() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let ops = project(&ws, "OPS", "Office move");
    task(&ws, &web, "Homepage", json!({}));
    task(&ws, &ops, "Homepage of the movers", json!({}));
    let rw = token(&ws, "WEB only", "read_write", Channel::Stdio, Some(vec!["WEB".into()]));
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    let list = c.ok("list_projects", json!({})).await;
    assert_eq!(list["projects"].as_array().unwrap().len(), 1);
    let r = c.ok("search_tasks", json!({ "query": "homepage" })).await;
    assert_eq!(r["tasks"].as_array().unwrap().len(), 1);
    assert!(c.err("get_task", json!({ "task": "OPS-1" })).await.contains("not found"));
    assert!(c.err("get_project", json!({ "project": "OPS" })).await.contains("not found"));
    assert!(c.err("create_task", json!({ "project": "OPS", "title": "x" })).await.contains("not found"));
    assert!(c.err("create_project", json!({ "key": "NEW", "name": "New" })).await.contains("limited"));
    c.ok("create_task", json!({ "project": "WEB", "title": "Fine" })).await;
    let act = c.ok("get_activity", json!({})).await;
    assert!(act["events"].as_array().unwrap().iter().all(|e| !e["what"].as_str().unwrap().contains("OPS")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn results_are_paged() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    for n in 0..30 {
        task(&ws, &web, &format!("Page {n:02}"), json!({}));
    }
    let rw = token(&ws, "Claude", "read_only", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    let mut seen = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let mut a = json!({ "project": "WEB", "limit": 12 });
        if !cursor.is_null() {
            a["cursor"] = cursor.clone();
        }
        let r = c.ok("search_tasks", a).await;
        for t in r["tasks"].as_array().unwrap() {
            seen.push(t["key"].as_str().unwrap().to_string());
        }
        cursor = r["next_cursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    assert_eq!(seen.len(), 30);
    seen.dedup();
    assert_eq!(seen.len(), 30);
    // Activity pages by seq.
    let a1 = c.ok("get_activity", json!({ "project": "WEB", "limit": 20 })).await;
    let a2 = c.ok("get_activity", json!({ "project": "WEB", "limit": 20, "cursor": a1["next_cursor"] })).await;
    assert_eq!(a1["events"].as_array().unwrap().len(), 20);
    assert_eq!(a2["events"].as_array().unwrap().len(), 11, "30 tasks and the project");
    assert!(a2["next_cursor"].is_null());
    // A huge description still fits the size budget, and get_task cuts history to fit.
    let tid = ws.svc.store().read(|c| crewline_core::service::query::task(c, "WEB-1")).unwrap().id;
    ws.svc
        .command(&ws.owner, None, |w| {
            crewline_core::service::task::update(w, &tid, &args(json!({ "description": "x".repeat(50_000) })))
        })
        .unwrap();
    let (text, err) = c.tool("get_task", json!({ "task": "WEB-1" })).await;
    assert!(!err && text.len() < 130_000, "{}", text.len());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn big_moves_and_deletes_need_a_confirm_id() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let ravi = ws.owner.user_id.clone().unwrap();
    for n in 0..7 {
        task(
            &ws,
            &web,
            &format!("Ravi's task {n}"),
            json!({ "assignee_id": ravi, "planned_start": format!("2027-01-1{n}"), "planned_end": format!("2027-01-1{n}") }),
        );
    }
    task(
        &ws,
        &web,
        "Earlier",
        json!({ "assignee_id": ravi, "planned_start": "2027-01-05", "planned_end": "2027-01-06" }),
    );
    let rw = token(&ws, "Claude on laptop", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    let head = |ws: &Ws| -> i64 {
        ws.svc.store().read(|c| Ok(c.query_row("SELECT max(seq) FROM activity_event", [], |r| r.get(0))?)).unwrap()
    };
    let before = head(&ws);
    // "Move everything of Ravi's in WEB after 10 Jan by a week."
    let ask = json!({ "project": "WEB", "assignee": "me", "starts_after": "2027-01-10", "shift_days": 7 });
    let p = c.ok("move_tasks", ask.clone()).await;
    assert_eq!(p["needs_confirmation"], true, "{p}");
    assert_eq!(p["tasks_changed"], 7);
    assert_eq!(p["changed"].as_array().unwrap().len(), 7);
    assert_eq!(p["changed"][0]["changes"]["planned_start"], json!(["2027-01-10", "2027-01-17"]));
    let cid = p["confirm_id"].as_str().unwrap().to_string();
    assert_eq!(head(&ws), before, "a preview writes nothing to the log");
    let t1 = ws.svc.store().read(|c| crewline_core::service::query::task(c, "WEB-1")).unwrap();
    assert_eq!(t1.planned_start.as_deref(), Some("2027-01-10"));
    // Changed arguments do not match the preview.
    assert!(c.err("move_tasks", json!({ "shift_days": 8, "confirm_id": cid })).await.contains("differ"));
    // Another token cannot use it.
    let other = token(&ws, "Other", "read_write", Channel::Stdio, None);
    let mut c2 = StdioClient::start(&ws, Some(&other)).await;
    c2.initialize("2025-06-18").await;
    assert!(c2.err("move_tasks", json!({ "confirm_id": cid })).await.contains("not known"));
    // Confirmed: applied as one batch, logged under the token's name.
    let done = c.ok("move_tasks", json!({ "confirm_id": cid })).await;
    assert_eq!(done["tasks_changed"], 7, "{done}");
    let t1 = ws.svc.store().read(|c| crewline_core::service::query::task(c, "WEB-1")).unwrap();
    assert_eq!(t1.planned_start.as_deref(), Some("2027-01-17"));
    let earlier = ws.svc.store().read(|c| crewline_core::service::query::task(c, "WEB-8")).unwrap();
    assert_eq!(earlier.planned_start.as_deref(), Some("2027-01-05"), "before 10 Jan: not moved");
    let (batches, agents): (i64, i64) = ws
        .svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT count(DISTINCT batch_id), count(DISTINCT agent) FROM activity_event WHERE seq > ?1 AND entity_type = 'task'",
                [before],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .unwrap();
    assert_eq!((batches, agents), (1, 1));
    // Used once only.
    assert!(c.err("move_tasks", json!({ "confirm_id": cid })).await.contains("already used"));
    // Five or fewer apply at once.
    let small = c.ok("move_tasks", json!({ "tasks": ["WEB-1", "WEB-2"], "shift_days": -1 })).await;
    assert_eq!(small["tasks_changed"], 2);
    assert!(small.get("needs_confirmation").is_none());
    // A delete always asks first, and is soft.
    let d = c.ok("delete_task", json!({ "task": "WEB-8" })).await;
    assert_eq!(d["needs_confirmation"], true);
    let gone = c.ok("delete_task", json!({ "confirm_id": d["confirm_id"] })).await;
    assert!(gone["done"].as_str().unwrap().contains("Deleted WEB-8"));
    let t8 = ws.svc.store().read(|c| crewline_core::service::query::task(c, "WEB-8")).unwrap();
    assert!(t8.deleted_at.is_some());
    // shift_project previews too.
    let s = c.ok("shift_project", json!({ "project": "WEB", "days": 3 })).await;
    assert_eq!(s["needs_confirmation"], true);
    // An expired confirm id is refused.
    ws.svc
        .command(&system(), None, |w| {
            w.tx.execute("UPDATE pending_confirmation SET expires_at = '2020-01-01T00:00:00.000Z'", [])?;
            Ok(())
        })
        .unwrap();
    assert!(c.err("shift_project", json!({ "confirm_id": s["confirm_id"] })).await.contains("expired"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_confirm_applies_only_what_was_previewed() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    for n in 0..8 {
        task(&ws, &web, &format!("Task {n}"), json!({ "planned_start": "2027-02-01", "planned_end": "2027-02-02" }));
    }
    let rw = token(&ws, "Claude on laptop", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    let p = c.ok("move_tasks", json!({ "project": "WEB", "shift_days": 1 })).await;
    assert_eq!(p["tasks_changed"], 8, "{p}");
    let old = p["confirm_id"].as_str().unwrap().to_string();
    // Someone adds four more WEB tasks before the person confirms.
    for n in 8..12 {
        task(&ws, &web, &format!("Task {n}"), json!({ "planned_start": "2027-02-01", "planned_end": "2027-02-02" }));
    }
    let again = c.ok("move_tasks", json!({ "confirm_id": old })).await;
    assert_eq!(again["needs_confirmation"], true, "a changed set is previewed again: {again}");
    assert_eq!(again["changed_since_preview"], true);
    assert_eq!(again["tasks_changed"], 12);
    let start = |k: &str| ws.svc.store().read(|c| crewline_core::service::query::task(c, k)).unwrap().planned_start;
    assert_eq!(start("WEB-1").as_deref(), Some("2027-02-01"), "nothing moved");
    assert!(c.err("move_tasks", json!({ "confirm_id": old })).await.contains("already used"));
    let done = c.ok("move_tasks", json!({ "confirm_id": again["confirm_id"] })).await;
    assert_eq!(done["tasks_changed"], 12, "{done}");
    assert_eq!(start("WEB-12").as_deref(), Some("2027-02-02"));
    // A field changed since the preview also asks again.
    let p = c.ok("move_tasks", json!({ "project": "WEB", "shift_days": 1 })).await;
    c.ok("update_task", json!({ "task": "WEB-3", "planned_end": "2027-02-09" })).await;
    let again = c.ok("move_tasks", json!({ "confirm_id": p["confirm_id"] })).await;
    assert_eq!(again["changed_since_preview"], true, "{again}");
    assert_eq!(start("WEB-1").as_deref(), Some("2027-02-02"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_huge_shift_is_refused_without_a_panic() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    task(&ws, &web, "Dated", json!({ "planned_start": "2027-02-01", "planned_end": "2027-02-02" }));
    let rw = token(&ws, "Claude", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    let e = c.err("move_task", json!({ "task": "WEB-1", "shift_days": 1_000_000_000i64 })).await;
    assert!(e.contains("past the years") && !e.contains("panicked"), "{e}");
    let e = c.err("move_tasks", json!({ "project": "WEB", "shift_days": i64::MAX })).await;
    assert!(e.contains("past the years") && !e.contains("panicked"), "{e}");
    let e = c.err("shift_project", json!({ "project": "WEB", "days": 3_000_000 })).await;
    assert!(e.contains("past the years"), "{e}");
    let ok = c.ok("move_task", json!({ "task": "WEB-1", "shift_days": 2 })).await;
    assert_eq!(ok["tasks_changed"], 1, "later calls still work: {ok}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_read_tools_answer() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let me = ws.owner.user_id.clone().unwrap();
    task(
        &ws,
        &web,
        "Late one",
        json!({ "assignee_id": me, "planned_start": "2020-01-01", "planned_end": "2020-01-02", "estimate_hours": 3 }),
    );
    task(&ws, &web, "Soon", json!({ "assignee_id": me, "planned_start": "2099-01-01", "planned_end": "2099-01-03" }));
    let rw = token(&ws, "Claude", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    let p = c.ok("get_project", json!({ "project": "web" })).await;
    assert_eq!(p["health"], "at_risk");
    assert_eq!(p["overdue"], 1);
    let mw = c.ok("my_work", json!({})).await;
    assert_eq!(mw["tasks"][0]["key"], "WEB-1");
    assert_eq!(mw["tasks"][0]["overdue"], true);
    let tl = c.ok("get_timeline", json!({ "project": "WEB", "from": "2019-12-01", "to": "2100-01-01" })).await;
    assert_eq!(tl["tasks"].as_array().unwrap().len(), 2);
    let wl = c.ok("get_workload", json!({ "from": "2019-12-01", "to": "2020-12-31" })).await;
    assert_eq!(wl["people"][0]["tasks"], 1);
    assert_eq!(wl["people"][0]["estimate_hours"], 3.0);
    let overdue = c.ok("search_tasks", json!({ "overdue": true })).await;
    assert_eq!(overdue["tasks"].as_array().unwrap().len(), 1);
    // A dates move of one task applies at once and offers its undo.
    let m = c.ok("move_task", json!({ "task": "WEB-2", "shift_days": 2 })).await;
    assert_eq!(m["changed"][0]["changes"]["planned_end"], json!(["2099-01-03", "2099-01-05"]));
    // Undo goes to the team slice's revert: the dates come back, as a new batch.
    let u = c.ok("revert_batch", json!({ "event_id": m["undo"]["event_id"] })).await;
    assert_eq!(u["done"], "Undid the batch", "{u}");
    assert_eq!(u["changed"][0]["changes"]["planned_end"], json!(["2099-01-05", "2099-01-03"]));
    let t = c.ok("get_task", json!({ "task": "WEB-2" })).await;
    assert_eq!(t["planned_start"], "2099-01-01", "{t}");
    assert_eq!(t["planned_end"], "2099-01-03", "{t}");
}

fn titles(path: &std::path::Path) -> Vec<String> {
    let c = Connection::open(path).unwrap();
    let mut st = c.prepare("SELECT title FROM task ORDER BY title").unwrap();
    st.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<Vec<String>>>().unwrap()
}

/// `crewline restore` while `crewline mcp` runs: restore takes the data
/// folder's lock, which `crewline mcp` never holds, and renames a new file
/// over the old one. The running server must follow it, never keep writing
/// to the old file, and check its token against the restored file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restore_under_a_running_crewline_mcp_is_followed() {
    use crewline_core::ops::{backup, restore};
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    task(&ws, &web, "In the backup", json!({}));
    let rw = token(&ws, "Claude", "read_write", Channel::Stdio, None);
    let archive = backup::backup(ws.dir.path(), None).unwrap().path;
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    c.ok("create_task", json!({ "project": "WEB", "title": "Lost by the restore" })).await;

    let prepared = restore::prepare(ws.dir.path(), restore::Source::File(archive)).unwrap();
    restore::commit(&ws.lock, prepared).unwrap();
    assert_eq!(titles(&ws.path()), vec!["In the backup"]);

    // The next change lands in the restored file, where a fresh
    // `crewline mcp` sees it too.
    let made = c.ok("create_task", json!({ "project": "WEB", "title": "After the restore" })).await;
    assert_eq!(made["task"]["key"], "WEB-2", "{made}");
    assert_eq!(titles(&ws.path()), vec!["After the restore", "In the backup"]);
    let mut fresh = StdioClient::start(&ws, Some(&rw)).await;
    fresh.initialize("2025-06-18").await;
    let found = fresh.ok("search_tasks", json!({ "query": "restore" })).await;
    assert_eq!(found["tasks"][0]["key"], "WEB-2", "{found}");

    // Revoking the token in the restored file (as "Revoke every API token"
    // does after a restore) stops the running server at its next call. The
    // test's own service is on the old file now, so revoke through a new one.
    let now = other_service(&ws);
    now.command(&ws.owner, None, |w| crewline_core::features::ai::service::revoke_all(w, "restored")).unwrap();
    assert!(c.err("create_task", json!({ "project": "WEB", "title": "x" })).await.contains("revoked"));
    assert!(c.err("list_projects", json!({})).await.contains("revoked"));
    assert_eq!(titles(&ws.path()), vec!["After the restore", "In the backup"]);
}

/// A workspace made, or restored into an empty folder, after `crewline mcp`
/// started is served from the next call; the first answer is not kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workspace_made_after_start_is_served() {
    use crewline_core::ops::{DataLock, backup, restore};
    let ws = workspace();
    project(&ws, "WEB", "Website");
    let rw = token(&ws, "Claude", "read_only", Channel::Stdio, None);
    let archive = backup::backup(ws.dir.path(), None).unwrap().path;

    let empty = tempfile::tempdir().unwrap();
    crewline_core::config::prepare_data_dir(empty.path()).unwrap();
    let mut c = StdioClient::start_dir(empty.path(), Some(&rw)).await;
    c.initialize("2025-06-18").await;
    assert!(c.err("list_projects", json!({})).await.starts_with("No local workspace here"));
    let lock = DataLock::try_acquire(empty.path()).unwrap();
    restore::commit(&lock, restore::prepare(empty.path(), restore::Source::File(archive)).unwrap()).unwrap();
    let list = c.ok("list_projects", json!({})).await;
    assert_eq!(list["projects"][0]["key"], "WEB", "{list}");
}

/// A token is never more than its person (plan, 11.6): a guest's token
/// reaches only the guest's projects, a commenter may comment but not
/// change, and a viewer may do neither.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_token_is_never_more_than_its_person() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let ops = project(&ws, "OPS", "Office move");
    task(&ws, &web, "Draft the homepage copy", json!({ "planned_start": "2027-04-01", "planned_end": "2027-04-02" }));
    task(&ws, &ops, "Book the movers for the homepage shoot", json!({}));

    let guest = person_with_role(&ws, "Gus Guest", "guest");
    member_of(&ws, &web, &guest, "editor");
    let g = token_for(&ws, &guest, "Gus's Claude", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&g)).await;
    c.initialize("2025-06-18").await;
    let list = c.ok("list_projects", json!({})).await;
    let keys: Vec<&str> = list["projects"].as_array().unwrap().iter().map(|p| p["key"].as_str().unwrap()).collect();
    assert_eq!(keys, vec!["WEB"], "{list}");
    let found = c.ok("search_tasks", json!({ "query": "homepage" })).await;
    let found: Vec<&str> = found["tasks"].as_array().unwrap().iter().map(|t| t["key"].as_str().unwrap()).collect();
    assert_eq!(found, vec!["WEB-1"]);
    assert!(c.err("get_task", json!({ "task": "OPS-1" })).await.contains("not found"));
    assert!(c.err("get_project", json!({ "project": "OPS" })).await.contains("not found"));
    let work = c.ok("get_workload", json!({})).await;
    assert!(!work.to_string().contains("OPS"), "{work}");
    let act = c.ok("get_activity", json!({})).await;
    assert!(!act["events"].as_array().unwrap().is_empty());
    for e in act["events"].as_array().unwrap() {
        let what = e["what"].as_str().unwrap();
        assert!(!what.contains("OPS") && !what.contains("Gus"), "a guest sees only its projects' events: {e}");
    }
    c.ok("create_task", json!({ "project": "WEB", "title": "Guest's task" })).await;
    assert!(c.err("create_task", json!({ "project": "OPS", "title": "x" })).await.contains("not found"));
    assert!(c.err("create_project", json!({ "key": "NEW", "name": "New" })).await.contains("Guests"));

    // A member who is a commenter in WEB, and has no row in OPS (an editor there).
    let mia = person_with_role(&ws, "Mia Member", "member");
    member_of(&ws, &web, &mia, "commenter");
    let m = token_for(&ws, &mia, "Mia's Claude", "read_write", Channel::Stdio, None);
    let mut mc = StdioClient::start(&ws, Some(&m)).await;
    mc.initialize("2025-06-18").await;
    let said = mc.ok("add_comment", json!({ "task": "WEB-1", "body": "Shorter, please." })).await;
    assert!(said["done"].as_str().unwrap().contains("Commented on WEB-1"), "{said}");
    let no = mc.err("update_task", json!({ "task": "WEB-1", "title": "Changed" })).await;
    assert!(no.contains("does not allow changes"), "{no}");
    mc.ok("update_task", json!({ "task": "OPS-1", "title": "Book the movers" })).await;
    // The bulk and cross-project paths ask for the role too.
    for (tool, args) in [
        ("move_tasks", json!({ "project": "WEB", "shift_days": 1 })),
        ("shift_project", json!({ "project": "WEB", "days": 1 })),
        ("move_task", json!({ "task": "OPS-1", "to_project": "WEB" })),
    ] {
        let no = mc.err(tool, args).await;
        assert!(no.contains("does not allow changes"), "{tool}: {no}");
    }

    // A viewer may not even comment.
    let vic = person_with_role(&ws, "Vic Viewer", "member");
    member_of(&ws, &web, &vic, "viewer");
    let v = token_for(&ws, &vic, "Vic's Claude", "read_write", Channel::Stdio, None);
    let mut vc = StdioClient::start(&ws, Some(&v)).await;
    vc.initialize("2025-06-18").await;
    let no = vc.err("add_comment", json!({ "task": "WEB-1", "body": "x" })).await;
    assert!(no.contains("does not allow comments"), "{no}");
    vc.ok("get_task", json!({ "task": "WEB-1" })).await;
}

/// Named tasks a move leaves out are said, and a delete counts its subtasks
/// as changed, not as pushed by dependencies.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moves_and_deletes_report_what_they_did() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    for n in 1..=4 {
        task(&ws, &web, &format!("Task {n}"), json!({ "planned_start": "2027-02-01", "planned_end": "2027-02-02" }));
    }
    let rw = token(&ws, "Claude", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    c.ok("set_status", json!({ "task": "WEB-4", "status": "Done" })).await;
    let moved = c.ok("move_tasks", json!({ "tasks": ["WEB-1", "WEB-4"], "shift_days": 2 })).await;
    assert_eq!(moved["tasks_changed"], 1, "{moved}");
    assert_eq!(moved["skipped_finished"], json!(["WEB-4"]), "{moved}");
    let t4 = ws.svc.store().read(|c| crewline_core::service::query::task(c, "WEB-4")).unwrap();
    assert_eq!(t4.planned_start.as_deref(), Some("2027-02-01"));
    let none = c.err("move_tasks", json!({ "tasks": ["WEB-4"], "shift_days": 2 })).await;
    assert!(none.contains("Finished, so not moved: WEB-4"), "{none}");
    let both = c.ok("move_tasks", json!({ "tasks": ["WEB-1", "WEB-4"], "shift_days": 1, "include_done": true })).await;
    assert_eq!(both["tasks_changed"], 2, "{both}");

    let parent = ws.svc.store().read(|c| crewline_core::service::query::task(c, "WEB-2")).unwrap().id;
    task(&ws, &web, "Sub A", json!({ "parent_id": parent }));
    task(&ws, &web, "Sub B", json!({ "parent_id": parent }));
    let p = c.ok("delete_task", json!({ "task": "WEB-2" })).await;
    assert_eq!(p["needs_confirmation"], true, "{p}");
    assert_eq!((p["tasks_changed"].clone(), p["tasks_pushed_by_dependencies"].clone()), (json!(3), json!(0)), "{p}");
    let done = c.ok("delete_task", json!({ "confirm_id": p["confirm_id"] })).await;
    assert_eq!((done["tasks_changed"].clone(), done["tasks_pushed_by_dependencies"].clone()), (json!(3), json!(0)));
}

/// A dependency on a task in a project the token cannot reach shows that
/// there is one, never its key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dependencies_across_projects_hide_what_a_token_cannot_see() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let ops = project(&ws, "OPS", "Office move");
    let site =
        task(&ws, &web, "Launch the site", json!({ "planned_start": "2027-03-01", "planned_end": "2027-03-02" }));
    let movers = task(&ws, &ops, "Book the movers", json!({}));
    ws.svc
        .command(&ws.owner, None, |w| {
            let id = crewline_core::clock::new_id();
            w.tx.execute(
                "INSERT INTO dependency (id, workspace_id, project_id, predecessor_id, successor_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                rusqlite::params![id, w.workspace_id, web, movers, site, w.at],
            )?;
            w.event("dependency", &id, Some(&web), "created", &[])?;
            Ok(())
        })
        .unwrap();
    let all = token(&ws, "All", "read_only", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&all)).await;
    c.initialize("2025-06-18").await;
    let t = c.ok("get_task", json!({ "task": "WEB-1" })).await;
    assert_eq!(t["waits_on"][0]["key"], "OPS-1", "{t}");

    let limited = token(&ws, "WEB only", "read_only", Channel::Stdio, Some(vec!["WEB".into()]));
    let mut c = StdioClient::start(&ws, Some(&limited)).await;
    c.initialize("2025-06-18").await;
    let t = c.ok("get_task", json!({ "task": "WEB-1" })).await;
    assert!(t["waits_on"][0]["key"].is_null(), "{t}");
    assert!(!t.to_string().contains("OPS"), "{t}");
    let tl = c.ok("get_timeline", json!({ "project": "WEB", "from": "2027-01-01", "to": "2027-12-31" })).await;
    assert_eq!(tl["tasks"][0]["key"], "WEB-1", "{tl}");
    assert!(!tl.to_string().contains("OPS"), "{tl}");
}
