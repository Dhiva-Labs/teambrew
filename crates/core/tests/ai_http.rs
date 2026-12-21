//! `/mcp` over Streamable HTTP on a team server, and the ai slice's REST
//! routes, driven over real TCP connections by a scripted client (plan,
//! 11.4 and section 10): both protocol revisions, Host and Origin checks,
//! tokens never in a URL, the per-token and failed-token limits and
//! `X-Accel-Buffering: no`. Ports 27201 to 27209.

#[path = "ai_helpers.rs"]
mod helpers;

use std::net::SocketAddr;
use std::sync::Arc;

use helpers::*;
use serde_json::{Value, json};
use teambrew_core::api::{self, App, AppKind, Mode};
use teambrew_core::config::Storage;
use teambrew_core::features::ai::tokens::Channel;
use teambrew_core::service::Service;

struct Server {
    addr: String,
    app: Arc<App>,
    svc: Arc<Service>,
    _dir: tempfile::TempDir,
}

/// Serves `ws` as a team server (or desktop) on the first free port from
/// 27201, with client addresses recorded.
async fn serve(ws: Ws, kind: AppKind, public: Option<&str>) -> Server {
    let Ws { dir, lock, svc: _, owner: _ } = ws;
    let svc =
        Arc::new(Service::new(Arc::new(teambrew_core::db::Store::open(&dir.path().join("crewline.db")).unwrap())));
    // The tests run side by side on nine ports, so wait for one to free up.
    let mut listener = None;
    for _ in 0..200 {
        for port in 27201..=47209u16 {
            if let Ok(l) = tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
                listener = Some(l);
                break;
            }
        }
        if listener.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let listener = listener.expect("a free port in 27201..27209");
    let port = listener.local_addr().unwrap().port();
    let app = Arc::new(
        App::new(Mode::Normal(svc.clone()), port, "0".repeat(64), Arc::new(lock), Storage::inspect(dir.path()))
            .with_kind(kind),
    );
    if let Some(p) = public {
        teambrew_core::features::ai::set_public_url(&app, p);
    }
    let router = api::routes().with_state(app.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()).await;
    });
    Server { addr: format!("127.0.0.1:{port}"), app, svc, _dir: dir }
}

const ACCEPT: (&str, &str) = ("Accept", "application/json, text/event-stream");
const JSON: (&str, &str) = ("Content-Type", "application/json");

fn bearer(t: &str) -> String {
    format!("Bearer {t}")
}

async fn post(s: &Server, headers: &[(&str, &str)], body: Value) -> HttpAnswer {
    let mut h = vec![ACCEPT, JSON];
    h.extend_from_slice(headers);
    http(&s.addr, "POST", "/mcp", &h, Some(&body.to_string())).await
}

fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_over_http_speaks_both_revisions_and_logs_as_ai() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    task(&ws, &web, "Draft the homepage copy", json!({}));
    let tok = token(&ws, "Claude Code on the studio PC", "read_write", Channel::Http, None);
    let s = serve(ws, AppKind::Server, None).await;
    let auth = bearer(&tok);

    // The older revision: initialize, then calls in its session.
    let init = post(
        &s,
        &[("Authorization", &auth)],
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } }),
    )
    .await;
    assert_eq!(init.status, 200, "{}", init.body);
    assert_eq!(init.header("x-accel-buffering"), Some("no"));
    assert_eq!(init.json()["result"]["protocolVersion"], "2025-06-18");
    let session = init.header("mcp-session-id").expect("a session for the older revision").to_string();
    let mut legacy = vec![("Authorization", auth.as_str()), ("MCP-Protocol-Version", "2025-06-18")];
    legacy.push(("Mcp-Session-Id", session.as_str()));
    let n = post(&s, &legacy, json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;
    assert_eq!(n.status, 202, "{}", n.body);
    let r = post(
        &s,
        &legacy,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "create_task", "arguments": { "project": "WEB", "title": "Over HTTP", "assignee": "me" } } }),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let text = r.json()["result"]["content"][0]["text"].as_str().unwrap().to_string();
    assert!(text.contains("WEB-2"), "{text}");

    // The new revision: no handshake and no session.
    let mut new = vec![("Authorization", auth.as_str()), ("MCP-Protocol-Version", "2026-07-28")];
    new.push(("Mcp-Method", "tools/call"));
    new.push(("Mcp-Name", "search_tasks"));
    let r = post(
        &s,
        &new,
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": { "_meta": meta(), "name": "search_tasks", "arguments": { "query": "homepage" } } }),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.header("mcp-session-id").is_none());
    assert_eq!(r.header("x-accel-buffering"), Some("no"));
    assert!(r.json()["result"]["content"][0]["text"].as_str().unwrap().contains("WEB-1"));

    // Logged as mcp, with the person and the token's name.
    let (via, agent): (String, String) = s
        .svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT via, agent FROM activity_event WHERE entity_type = 'task' ORDER BY seq DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .unwrap();
    assert_eq!((via.as_str(), agent.as_str()), ("mcp", "Claude Code on the studio PC"));

    // Revoked: the next call gets 401.
    let id: String = s.svc.store().read(|c| Ok(c.query_row("SELECT id FROM api_token", [], |r| r.get(0))?)).unwrap();
    s.svc
        .command(&system(), None, |w| teambrew_core::features::ai::service::revoke_token(w, &id, None, "test"))
        .unwrap();
    let r = post(&s, &legacy, json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" })).await;
    assert_eq!(r.status, 401);
    assert!(r.body.contains("revoked"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_refuses_bad_hosts_origins_urls_and_tokens() {
    let ws = workspace();
    let tok = token(&ws, "Claude", "read_only", Channel::Http, None);
    let stdio = token(&ws, "Desktop Claude", "read_write", Channel::Stdio, None);
    let s = serve(ws, AppKind::Server, Some("https://plan.example.com")).await;
    let auth = bearer(&tok);
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": meta() } });
    let v = |extra: &[(&'static str, &'static str)]| {
        let mut h: Vec<(&str, &str)> = vec![("MCP-Protocol-Version", "2026-07-28"), ("Mcp-Method", "tools/list")];
        h.extend_from_slice(extra);
        h
    };
    // No token, and a stdio token over HTTP: 401 with a challenge.
    let r = post(&s, &v(&[]), list.clone()).await;
    assert_eq!(r.status, 401);
    assert!(r.header("www-authenticate").unwrap().starts_with("Bearer"));
    assert_eq!(r.header("x-accel-buffering"), Some("no"));
    let sa = bearer(&stdio);
    let mut h = v(&[]);
    h.push(("Authorization", &sa));
    let r = post(&s, &h, list.clone()).await;
    assert_eq!(r.status, 401);
    assert!(r.body.contains("stdio token"), "{}", r.body);
    // Never in a URL.
    let r = http(&s.addr, "POST", &format!("/mcp?token={tok}"), &[ACCEPT, JSON], Some(&list.to_string())).await;
    assert_eq!(r.status, 400);
    // Host and Origin.
    let mut h = v(&[("Host", "evil.example.com")]);
    h.push(("Authorization", &auth));
    assert_eq!(post(&s, &h, list.clone()).await.status, 403);
    let mut h = v(&[("Origin", "https://evil.example.com")]);
    h.push(("Authorization", &auth));
    assert_eq!(post(&s, &h, list.clone()).await.status, 403);
    for (host, origin) in [
        ("plan.example.com", "https://plan.example.com"),
        ("127.0.0.1", "http://localhost:5173"),
        ("localhost:8080", "http://127.0.0.1:8080"),
    ] {
        let mut h = v(&[("Host", host), ("Origin", origin)]);
        h.push(("Authorization", &auth));
        let r = post(&s, &h, list.clone()).await;
        assert_eq!(r.status, 200, "{host} {origin}: {}", r.body);
        // A read-only token sees only the read tools.
        let names: Vec<String> = r.json()["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().into())
            .collect();
        assert!(names.contains(&"get_task".to_string()) && !names.contains(&"move_tasks".to_string()));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_bad_tokens_trip_the_failed_token_limit() {
    let ws = workspace();
    let tok = token(&ws, "Claude", "read_write", Channel::Http, None);
    let s = serve(ws, AppKind::Server, None).await;
    let bad = bearer(&format!("crw_{}", "1".repeat(64)));
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": meta() } });
    let h = |a: &str| -> Vec<(String, String)> {
        vec![
            ("Authorization".into(), a.to_string()),
            ("MCP-Protocol-Version".into(), "2026-07-28".into()),
            ("Mcp-Method".into(), "tools/list".into()),
        ]
    };
    let send = |a: String| {
        let addr = s.addr.clone();
        let b = body.clone();
        let hh = h(&a);
        async move {
            let refs: Vec<(&str, &str)> =
                hh.iter().map(|(k, v)| (k.as_str(), v.as_str())).chain([ACCEPT, JSON]).collect();
            http(&addr, "POST", "/mcp", &refs, Some(&b.to_string())).await
        }
    };
    for _ in 0..teambrew_core::features::ai::limits::FAIL_PER_ADDR {
        assert_eq!(send(bad.clone()).await.status, 401);
    }
    let r = send(bad.clone()).await;
    assert_eq!(r.status, 429);
    assert!(r.header("retry-after").is_some());
    // This address is now refused even with a good token, until the window ends.
    assert_eq!(send(bearer(&tok)).await.status, 429);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_token_has_a_rate_limit() {
    let ws = workspace();
    let tok = token(&ws, "Busy", "read_only", Channel::Http, None);
    let s = serve(ws, AppKind::Server, None).await;
    let auth = bearer(&tok);
    let h = [("Authorization", auth.as_str()), ("MCP-Protocol-Version", "2026-07-28"), ("Mcp-Method", "tools/list")];
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": meta() } });
    let mut limited = 0;
    for _ in 0..(teambrew_core::features::ai::limits::TOKEN_BURST as usize + 5) {
        let r = post(&s, &h, ping.clone()).await;
        if r.status == 429 {
            limited += 1;
        } else {
            assert_eq!(r.status, 200, "{}", r.body);
        }
    }
    assert!(limited >= 3, "{limited}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_desktop_listener_has_no_http_mcp() {
    let ws = workspace();
    let tok = token(&ws, "Claude", "read_write", Channel::Http, None);
    let s = serve(ws, AppKind::Desktop, None).await;
    let r = post(&s, &[("Authorization", &bearer(&tok))], json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).await;
    assert_eq!(r.status, 404);
    assert!(r.body.contains("teambrew mcp"));
    // The desktop listener itself still needs the launch secret (desktop guard).
    assert!(!teambrew_core::features::is_open(&axum::http::Method::POST, "/mcp"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rest_tokens_connect_and_search() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    task(&ws, &web, "Draft the homepage copy", json!({}));
    let s = serve(ws, AppKind::Desktop, None).await;
    let h = [JSON, ("X-Client-Op-Id", "op-make-token-1")];
    let made = http(
        &s.addr,
        "POST",
        "/api/ai/tokens",
        &h,
        Some(&json!({ "name": "Claude on laptop", "access": "read_write", "projects": ["WEB"] }).to_string()),
    )
    .await;
    assert_eq!(made.status, 200, "{}", made.body);
    let v = made.json();
    let secret = v["secret"].as_str().unwrap().to_string();
    assert!(secret.starts_with("crw_") && secret.len() == 68);
    assert_eq!(v["token"]["channel"], "stdio", "stdio by default in the desktop's own window");
    assert_eq!(v["token"]["projects"][0]["key"], "WEB");
    assert!(v["token"].get("token_hash").is_none());
    // The secret is nowhere in the database: not in a receipt, not in the log.
    let leaked: i64 = s
        .svc
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT (SELECT count(*) FROM op_receipt WHERE response LIKE ?1) + (SELECT count(*) FROM activity_event WHERE changes LIKE ?1)",
                [format!("%{}%", &secret[4..])],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(leaked, 0);
    let list = http(&s.addr, "GET", "/api/ai/tokens", &[], None).await.json();
    assert_eq!(list["tokens"].as_array().unwrap().len(), 1);
    assert_eq!(list["default_channel"], "stdio");
    let bad = http(&s.addr, "POST", "/api/ai/tokens", &[JSON], Some(r#"{"name":"  "}"#)).await;
    assert_eq!(bad.status, 400);
    let id = list["tokens"][0]["id"].as_str().unwrap();
    let r = http(&s.addr, "POST", &format!("/api/ai/tokens/{id}/revoke"), &[JSON], Some("{}")).await;
    assert_eq!(r.status, 200);
    let list = http(&s.addr, "GET", "/api/ai/tokens", &[], None).await.json();
    assert!(list["tokens"][0]["revoked_at"].is_string());

    let c = http(&s.addr, "GET", "/api/ai/connect", &[], None).await.json();
    assert_eq!(c["kind"], "desktop");
    assert!(c["program"].as_str().unwrap().starts_with('/'));
    assert!(c["data_dir"].as_str().unwrap().starts_with('/'));
    assert_eq!(c["workspace"], "Northwind Studio");

    let r = http(&s.addr, "GET", "/api/ai/search?q=homepage", &[], None).await.json();
    assert_eq!(r["tasks"][0]["key"], "WEB-1");
    let r = http(&s.addr, "GET", "/api/ai/search?q=%22%28%2A", &[], None).await;
    assert_eq!(r.status, 200, "punctuation is plain text: {}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rest_bearer_hook_maps_a_token_to_its_person() {
    let ws = workspace();
    let rw = token(&ws, "Script", "read_write", Channel::Http, None);
    let ro = token(&ws, "Reader", "read_only", Channel::Http, None);
    let limited = token(&ws, "WEB only", "read_write", Channel::Http, Some(vec![]));
    let owner = ws.owner.user_id.clone();
    let s = serve(ws, AppKind::Server, None).await;
    let parts = |method: &str, path: &str, t: Option<&str>| {
        let mut b = axum::http::Request::builder().method(method).uri(path);
        if let Some(t) = t {
            b = b.header("authorization", format!("Bearer {t}"));
        }
        b.body(()).unwrap().into_parts().0
    };
    use teambrew_core::features::ai::http::rest_actor;
    assert!(rest_actor(&s.app, &parts("GET", "/api/projects", None)).await.is_none());
    let a = rest_actor(&s.app, &parts("POST", "/api/projects", Some(&rw))).await.unwrap().unwrap();
    assert_eq!(a.user_id, owner);
    assert_eq!(a.via, teambrew_core::service::Via::Api);
    assert_eq!(a.agent.as_deref(), Some("Script"));
    assert!(rest_actor(&s.app, &parts("GET", "/api/projects", Some(&ro))).await.unwrap().is_ok());
    let r = rest_actor(&s.app, &parts("POST", "/api/projects", Some(&ro))).await.unwrap().unwrap_err();
    assert_eq!(r.status(), 403);
    // An empty project list means every project.
    assert!(rest_actor(&s.app, &parts("GET", "/api/projects", Some(&limited))).await.unwrap().is_ok());
    let r = rest_actor(&s.app, &parts("GET", "/api/ai/tokens", Some(&rw))).await.unwrap().unwrap_err();
    assert_eq!(r.status(), 403);
    // A token reaches planning content only, never account, admin, feed or
    // token routes, so it cannot work as a full account credential.
    for (m, path) in [
        ("POST", "/api/auth/password"),
        ("GET", "/api/auth/sessions"),
        ("POST", "/api/auth/two-factor"),
        ("POST", "/api/admin/users"),
        ("POST", "/api/server/settings"),
        ("GET", "/api/calendar/feeds"),
        ("POST", "/api/people/me/feed-token"),
        ("POST", "/api/team/me/sessions"),
        ("POST", "/api/moves/export"),
        ("POST", "/api/setup"),
        ("POST", "/api/recovery/restore"),
        ("POST", "/api/ai/tokens/x/revoke"),
        ("GET", "/api/ai/connect"),
        ("GET", "/api/projectsx"),
        ("GET", "/api/projects/../auth/sessions"),
        ("GET", "/api/projects/%2e%2e/auth"),
        // People are accounts: a person may change their own sign-in email,
        // so a token only reads them. Notification settings are the person's.
        ("PATCH", "/api/people/0190feed-2fa0-7abc-8def-000000000001"),
        ("POST", "/api/people"),
        ("DELETE", "/api/people/x"),
        ("POST", "/api/people/x/restore"),
        ("POST", "/api/notifications/settings"),
        // The log's revert can undo a change to a person; tokens undo
        // through revert_batch over /mcp, which keeps to projects.
        ("POST", "/api/events/x/revert"),
    ] {
        let r = rest_actor(&s.app, &parts(m, path, Some(&rw))).await.unwrap().unwrap_err();
        assert_eq!(r.status(), 403, "{m} {path}");
    }
    for (m, path) in [
        ("GET", "/api/projects/WEB/tasks"),
        ("PATCH", "/api/tasks/WEB-1"),
        ("GET", "/api/ai/search"),
        ("GET", "/api/state"),
        ("GET", "/api/events"),
        ("GET", "/api/people"),
        ("GET", "/api/notifications/settings"),
        ("POST", "/api/notifications/read"),
        // Ids and keys never trip the credential words.
        ("GET", "/api/tasks/0190feed-2fa0-7abc-8def-000000000001"),
        ("GET", "/api/projects/TOKEN/tasks"),
    ] {
        assert!(rest_actor(&s.app, &parts(m, path, Some(&rw))).await.unwrap().is_ok(), "{m} {path}");
    }
    let r = rest_actor(&s.app, &parts("GET", "/api/projects", Some("crw_nope"))).await.unwrap().unwrap_err();
    assert_eq!(r.status(), 401);
    // Behind a proxy the server slice supplies the caller's address. Anthropic's
    // connector addresses are never banned: past the failure cap their bad
    // tokens get 429, and a valid token still works.
    use teambrew_core::features::ai::http::ClientAddr;
    let from = |method: &str, t: &str, ip: &str| {
        let mut p = parts(method, "/api/projects", Some(t));
        p.extensions.insert(ClientAddr(ip.parse().unwrap()));
        p
    };
    let bad = format!("crw_{}", "2".repeat(64));
    let cap = teambrew_core::features::ai::limits::FAIL_PER_ADDR as usize;
    for _ in 0..cap + 5 {
        rest_actor(&s.app, &from("GET", &bad, "160.79.104.7")).await.unwrap().unwrap_err();
    }
    assert!(rest_actor(&s.app, &from("GET", &rw, "160.79.105.9")).await.unwrap().is_ok());
    for _ in 0..cap {
        rest_actor(&s.app, &from("GET", &bad, "198.51.100.4")).await.unwrap().unwrap_err();
    }
    let r = rest_actor(&s.app, &from("GET", &rw, "198.51.100.4")).await.unwrap().unwrap_err();
    assert_eq!(r.status(), 429, "another address is banned after its failures");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn any_authenticated_http_call_notes_last_used() {
    let ws = workspace();
    let rest = token(&ws, "Script", "read_only", Channel::Http, None);
    let over_mcp = token(&ws, "Claude", "read_only", Channel::Http, None);
    let (rest_id, mcp_id) = (token_id(&ws, &rest), token_id(&ws, &over_mcp));
    let s = serve(ws, AppKind::Server, None).await;
    let last = |id: &str| -> Option<String> {
        s.svc
            .store()
            .read(|c| Ok(c.query_row("SELECT last_used_at FROM api_token WHERE id = ?1", [id], |r| r.get(0))?))
            .unwrap()
    };
    assert!(last(&rest_id).is_none() && last(&mcp_id).is_none());
    // The REST hook.
    let p = axum::http::Request::builder()
        .method("GET")
        .uri("/api/projects")
        .header("authorization", format!("Bearer {rest}"))
        .body(())
        .unwrap()
        .into_parts()
        .0;
    teambrew_core::features::ai::http::rest_actor(&s.app, &p).await.unwrap().unwrap();
    assert!(last(&rest_id).is_some(), "a REST call counts as a use");
    // An /mcp request that is not a tool call.
    let auth = bearer(&over_mcp);
    let h = [("Authorization", auth.as_str()), ("MCP-Protocol-Version", "2026-07-28"), ("Mcp-Method", "tools/list")];
    let r =
        post(&s, &h, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": meta() } })).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(last(&mcp_id).is_some(), "tools/list over /mcp counts as a use");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabling_the_person_stops_the_next_http_call() {
    let ws = workspace();
    let tok = token(&ws, "Claude Code on the studio PC", "read_write", Channel::Http, None);
    let uid = ws.owner.user_id.clone().unwrap();
    let s = serve(ws, AppKind::Server, None).await;
    let auth = bearer(&tok);
    let h = [("Authorization", auth.as_str()), ("MCP-Protocol-Version", "2026-07-28"), ("Mcp-Method", "tools/list")];
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": meta() } });
    assert_eq!(post(&s, &h, list.clone()).await.status, 200);
    // Disabled the way the server slice does it: a user_access event. The
    // token row is untouched, and still the next call is refused.
    s.svc
        .command(&system(), None, |w| {
            w.tx.execute("UPDATE user SET disabled = 1 WHERE id = ?1", [&uid])?;
            w.event(
                "user_access",
                &uid,
                None,
                "updated",
                &[teambrew_core::service::Change { field: "disabled".into(), old: json!(false), new: json!(true) }],
            )?;
            Ok(())
        })
        .unwrap();
    let r = post(&s, &h, list.clone()).await;
    assert_eq!(r.status, 401);
    assert!(r.body.contains("disabled"), "{}", r.body);
    // And over the REST hook.
    let p = axum::http::Request::builder()
        .method("GET")
        .uri("/api/projects")
        .header("authorization", auth.as_str())
        .body(())
        .unwrap()
        .into_parts()
        .0;
    let refused = teambrew_core::features::ai::http::rest_actor(&s.app, &p).await.unwrap().unwrap_err();
    assert_eq!(refused.status(), 401);
}

/// A team server's Connect Claude facts never hold its own paths, and the
/// search behind `/api/ai/search` reaches only what the person may see. (A
/// server request is refused before either until the server slice builds
/// sign-in, so both are checked through the functions the routes call.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_keeps_its_paths_and_search_keeps_to_the_persons_projects() {
    use teambrew_core::features::ai::http::{SearchQuery, connect_facts, search_as};
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let ops = project(&ws, "OPS", "Office move");
    task(&ws, &web, "Draft the homepage copy", json!({}));
    task(&ws, &ops, "Homepage budget for the movers", json!({}));
    let guest = person_with_role(&ws, "Gus Guest", "guest");
    member_of(&ws, &web, &guest, "viewer");
    let owner = ws.owner.user_id.clone().unwrap();
    let s = serve(ws, AppKind::Server, Some("https://plan.example.com")).await;

    let c = connect_facts(&s.app, Some("Northwind Studio".into()));
    assert_eq!(c["kind"], "server");
    assert!(c["program"].is_null() && c["data_dir"].is_null() && c["package"].is_null(), "{c}");
    assert_eq!(c["mcp_url"], "https://plan.example.com/mcp");

    let keys = |v: &Value| -> Vec<String> {
        v["tasks"].as_array().unwrap().iter().map(|t| t["key"].as_str().unwrap().to_string()).collect()
    };
    let q = |text: &str, project: Option<&str>| SearchQuery {
        q: Some(text.into()),
        project: project.map(str::to_string),
        ..SearchQuery::default()
    };
    let all = s.svc.store().read(|c| search_as(c, &owner, &q("homepage", None))).unwrap();
    assert_eq!(keys(&all).len(), 2, "{all}");
    let mine = s.svc.store().read(|c| search_as(c, &guest, &q("homepage", None))).unwrap();
    assert_eq!(keys(&mine), vec!["WEB-1"], "{mine}");
    let other = s.svc.store().read(|c| search_as(c, &guest, &q("homepage", Some("OPS"))));
    assert!(matches!(other, Err(teambrew_core::Error::NotFound("project"))), "{other:?}");
}

/// One-click Claude writes files on the computer it runs on, so a team
/// server (and a desktop host's LAN listener, also a server app) never
/// lets a request reach it: no session, a token, or anything else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_team_server_never_sets_up_claude_on_its_own_computer() {
    let ws = workspace();
    let tok = token(&ws, "Claude", "read_write", Channel::Http, None);
    let s = serve(ws, AppKind::Server, Some("https://plan.example.test")).await;
    let auth = bearer(&tok);
    for path in ["/api/ai/claude/connect", "/api/ai/claude/disconnect"] {
        for headers in [
            vec![JSON, ("Host", "plan.example.test")],
            vec![JSON, ("Host", "plan.example.test"), ("Authorization", auth.as_str())],
        ] {
            let r = http(&s.addr, "POST", path, &headers, Some(r#"{"client":"claude-desktop"}"#)).await;
            assert!(matches!(r.status, 401 | 403 | 404), "{path}: {} {}", r.status, r.body);
            assert!(!r.body.contains("\"ok\""), "{}", r.body);
        }
    }
    let r = http(&s.addr, "GET", "/api/ai/claude/clients", &[("Host", "plan.example.test")], None).await;
    assert_ne!(r.status, 200, "{}", r.body);
}
