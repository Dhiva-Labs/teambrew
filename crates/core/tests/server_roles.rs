//! Roles are enforced by the API, not just the UI (plan, section 8; M1's
//! "A viewer is refused by the API"). The walk finds every write route
//! registered in the source (the core's and every slice's `.route(...)`)
//! and proves a viewer is refused each one, and that the owner is not, so
//! the test can't pass by refusing everything.

mod server_util;

use std::path::{Path, PathBuf};

use axum::http::{Method, StatusCode};
use crewline_core::features::server::roles;
use serde_json::{Value, json};
use server_util::*;

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Every (method, path) registered with `.route("path", <methods>)` in the
/// core's source, writes only.
fn write_routes() -> Vec<(Method, String)> {
    let mut files = Vec::new();
    rust_files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
    let mut out = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        let mut rest = text.as_str();
        while let Some(i) = rest.find(".route(") {
            rest = &rest[i + ".route(".len()..];
            let Some(q) = rest.trim_start().strip_prefix('"') else { continue };
            let Some(end) = q.find('"') else { continue };
            let path = q[..end].to_string();
            // The method router runs to the `.route(` call's closing paren.
            let mut depth = 1;
            let mut stop = 0;
            for (j, ch) in rest.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            stop = j;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let methods = &rest[..stop];
            for (name, m) in
                [("post", Method::POST), ("patch", Method::PATCH), ("put", Method::PUT), ("delete", Method::DELETE)]
            {
                let found = methods.match_indices(&format!("{name}(")).any(|(k, _)| {
                    k == 0 || !methods[..k].chars().last().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                });
                if found {
                    out.push((m, path.clone()));
                }
            }
        }
    }
    out.sort_by_key(|a| (a.1.clone(), a.0.to_string()));
    out.dedup();
    out
}

struct Ids {
    project: String,
    task: String,
    label: String,
    user: String,
}

/// Fills a route's parameters with real ids, by the segment before each.
fn fill(path: &str, ids: &Ids) -> String {
    let segs: Vec<&str> = path.split('/').collect();
    let mut out = Vec::new();
    for (i, s) in segs.iter().enumerate() {
        if s.starts_with('{') {
            let prev = if i > 0 { segs[i - 1] } else { "" };
            out.push(match (prev, *s) {
                ("projects", _) | (_, "{project_id}") => ids.project.clone(),
                ("tasks", _) => ids.task.clone(),
                ("labels", _) => ids.label.clone(),
                ("users", _) => ids.user.clone(),
                _ => "00000000-0000-7000-8000-000000000000".to_string(),
            });
        } else {
            out.push(s.to_string());
        }
    }
    out.join("/")
}

/// A server with an owner, a project with a task and a label, and the ids.
async fn world(s: &Srv) -> (String, Ids) {
    let owner = s.owner().await;
    let project = s.project(&owner, "WEB").await;
    let t = s.post(&format!("/api/projects/{project}/tasks"), Some(&owner), json!({ "title": "Wireframes" })).await;
    assert_eq!(t.status, StatusCode::OK, "{:?}", t.body);
    let l = s
        .post(
            &format!("/api/projects/{project}/labels"),
            Some(&owner),
            json!({ "name": "design", "colour": "#3A63C9" }),
        )
        .await;
    assert_eq!(l.status, StatusCode::OK, "{:?}", l.body);
    let me = s.me(&owner).await;
    let ids = Ids {
        project,
        task: t.body["id"].as_str().unwrap().into(),
        label: l.body["id"].as_str().unwrap().into(),
        user: me["user"]["id"].as_str().unwrap().into(),
    };
    (owner, ids)
}

/// A body for a write route: empty, but a move names its destination (a move
/// without one is refused for everyone).
fn body_for(m: &Method, path: &str, ids: &Ids) -> Option<Value> {
    if path.ends_with("/move") {
        return Some(json!({ "project_id": ids.project }));
    }
    (*m != Method::DELETE).then(|| json!({}))
}

#[test]
fn the_walk_finds_the_write_routes() {
    let routes = write_routes();
    for want in [
        (Method::POST, "/api/projects"),
        (Method::PATCH, "/api/tasks/{id}"),
        (Method::DELETE, "/api/labels/{id}"),
        (Method::POST, "/api/tasks/{id}/move"),
        (Method::PUT, "/api/admin/users/{id}/projects/{project_id}"),
    ] {
        assert!(routes.iter().any(|(m, p)| *m == want.0 && p == want.1), "{want:?} not found in {routes:?}");
    }
    assert!(routes.len() >= 40, "only {} write routes found", routes.len());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_viewer_is_refused_every_write_route() {
    let s = server();
    let (owner, ids) = world(&s).await;
    // A guest whose only project role is viewer.
    let viewer =
        s.join(&owner, "val@example.com", "guest", json!([{ "project_id": ids.project, "role": "viewer" }])).await;
    let routes = write_routes();
    let mut checked = 0;
    for (m, p) in &routes {
        // A person's own account and inbox are theirs to change, and open
        // routes (another slice's signed hello, say) take no session at all.
        if roles::is_personal(p) || crewline_core::features::is_open(m, p) {
            continue;
        }
        let path = fill(p, &ids);
        let r = s.call(m.clone(), &path, Some(&viewer), body_for(m, p, &ids)).await;
        if p.starts_with("/api/") {
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p} -> {} {:?}", r.status, r.body);
        } else {
            // Routes outside /api (such as /mcp) take their own tokens, never
            // the session: refused either way.
            assert!(r.status.is_client_error(), "{m} {p} -> {} {:?}", r.status, r.body);
        }
        checked += 1;
    }
    assert!(checked >= 30, "{checked}");
    // The viewer still reads the project.
    assert_eq!(s.get(&format!("/api/projects/{}/tasks", ids.project), Some(&viewer)).await.status, StatusCode::OK);
    assert_eq!(s.get(&format!("/api/tasks/{}", ids.task), Some(&viewer)).await.status, StatusCode::OK);
    // Nothing changed.
    let title: String = s.db().query_row("SELECT title FROM task", [], |r| r.get(0)).unwrap();
    assert_eq!(title, "Wireframes");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_who_views_a_project_is_refused_its_writes() {
    let s = server();
    let (owner, ids) = world(&s).await;
    let viewer =
        s.join(&owner, "mo@example.com", "member", json!([{ "project_id": ids.project, "role": "viewer" }])).await;
    let mut checked = 0;
    for (m, p) in write_routes() {
        let scoped = ["/api/projects/{", "/api/tasks/{", "/api/labels/{"].iter().any(|x| p.starts_with(x));
        if !scoped {
            continue;
        }
        let r = s.call(m.clone(), &fill(&p, &ids), Some(&viewer), body_for(&m, &p, &ids)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p} -> {:?}", r.body);
        checked += 1;
    }
    assert!(checked >= 10, "{checked}");
    // As a member, they may start a project of their own (judgment: members
    // see every project in v1, and create them), and they lead it.
    let r = s.post("/api/projects", Some(&viewer), json!({ "name": "Ops", "key": "OPS" })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["lead_id"], s.me(&viewer).await["user"]["id"]);
    let r = s.call(Method::PATCH, "/api/projects/OPS", Some(&viewer), Some(json!({ "name": "Operations" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = s.call(Method::DELETE, "/api/projects/OPS", Some(&viewer), None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = s.post("/api/projects/OPS/restore", Some(&viewer), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // A role an admin sets wins over being named lead.
    let vid = s.me(&viewer).await["user"]["id"].as_str().unwrap().to_string();
    let r = s
        .call(
            Method::PUT,
            &format!("/api/admin/users/{vid}/projects/OPS"),
            Some(&owner),
            Some(json!({ "role": "viewer" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = s.call(Method::PATCH, "/api/projects/OPS", Some(&viewer), Some(json!({ "name": "Mine again" }))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_owner_is_not_refused_the_same_routes() {
    let s = server();
    let (_owner, ids) = world(&s).await;
    // Refused for everyone on a server, whatever the role.
    let never = ["/api/setup", "/api/recovery/restore", "/api/server/setup/owner", "/api/server/setup/import"];
    let target = Ids { user: "00000000-0000-7000-8000-00000000abcd".into(), ..ids };
    for (m, p) in write_routes() {
        // Routes outside /api and open routes take their own tokens.
        if never.contains(&p.as_str()) || !p.starts_with("/api/") || crewline_core::features::is_open(&m, &p) {
            continue;
        }
        // A fresh session each time: some routes sign out.
        let cookie = s.signin("asha@example.com", PASSWORD).await.cookie().unwrap();
        let r = s.call(m.clone(), &fill(&p, &target), Some(&cookie), body_for(&m, &p, &target)).await;
        assert_ne!(r.status, StatusCode::FORBIDDEN, "{m} {p} -> {:?}", r.body);
        assert_ne!(r.status, StatusCode::UNAUTHORIZED, "{m} {p}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn project_roles_decide_what_people_may_do() {
    let s = server();
    let (owner, ids) = world(&s).await;
    let other = s.project(&owner, "OPS").await;
    let editor =
        s.join(&owner, "ed@example.com", "member", json!([{ "project_id": ids.project, "role": "editor" }])).await;
    // Editors change tasks but not the project's settings (leads do).
    let r = s
        .call(
            Method::PATCH,
            &format!("/api/tasks/{}", ids.task),
            Some(&editor),
            Some(json!({ "title": "Wireframes v2" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = s
        .call(Method::PATCH, &format!("/api/projects/{}", ids.project), Some(&editor), Some(json!({ "name": "X" })))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // A member with no row in a project edits there (the default).
    let r = s.post(&format!("/api/projects/{other}/tasks"), Some(&editor), json!({ "title": "Runbook" })).await;
    assert_eq!(r.status, StatusCode::OK);
    // Moving a task needs editor on the destination too.
    let lead_set = s
        .call(
            Method::PUT,
            &format!("/api/admin/users/{}/projects/{other}", s.me(&editor).await["user"]["id"].as_str().unwrap()),
            Some(&owner),
            Some(json!({ "role": "viewer" })),
        )
        .await;
    assert_eq!(lead_set.status, StatusCode::OK, "{:?}", lead_set.body);
    let r = s.post(&format!("/api/tasks/{}/move", ids.task), Some(&editor), json!({ "project_id": other })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = s.post(&format!("/api/tasks/{}/move", ids.task), Some(&owner), json!({ "project_id": other })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guests_see_only_their_projects() {
    let s = server();
    let (owner, ids) = world(&s).await;
    let other = s.project(&owner, "OPS").await;
    let t = s.post(&format!("/api/projects/{other}/tasks"), Some(&owner), json!({ "title": "Secret plan" })).await;
    let secret_task = t.body["id"].as_str().unwrap().to_string();
    let guest = s
        .join(&owner, "client@example.com", "guest", json!([{ "project_id": ids.project, "role": "commenter" }]))
        .await;
    let list = s.get("/api/projects", Some(&guest)).await;
    let keys: Vec<&str> = list.body.as_array().unwrap().iter().map(|p| p["key"].as_str().unwrap()).collect();
    assert_eq!(keys, vec!["WEB"]);
    assert_eq!(s.get("/api/projects", Some(&owner)).await.body.as_array().unwrap().len(), 2);
    assert_eq!(s.get(&format!("/api/projects/{other}"), Some(&guest)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(s.get(&format!("/api/projects/{other}/tasks"), Some(&guest)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(s.get(&format!("/api/tasks/{secret_task}"), Some(&guest)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(s.get("/api/tasks/OPS-1", Some(&guest)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(s.get(&format!("/api/projects/{}/tasks", ids.project), Some(&guest)).await.status, StatusCode::OK);
    // A project or task the guest may not see answers exactly as one that
    // does not exist, so keys and task numbers can't be found by trying.
    let same = |a: &Reply, b: &Reply| a.status == b.status && a.body == b.body;
    let (hidden, missing) =
        (s.get("/api/projects/OPS", Some(&guest)).await, s.get("/api/projects/ZZZ", Some(&guest)).await);
    assert!(same(&hidden, &missing), "{:?} vs {:?}", hidden.body, missing.body);
    assert_eq!(hidden.error(), "That project was not found.");
    let (hidden, missing) =
        (s.get("/api/tasks/OPS-1", Some(&guest)).await, s.get("/api/tasks/OPS-99", Some(&guest)).await);
    assert!(same(&hidden, &missing), "{:?} vs {:?}", hidden.body, missing.body);
    assert_eq!(hidden.error(), "That task was not found.");
    let by_id = s.get(&format!("/api/tasks/{secret_task}/history"), Some(&guest)).await;
    assert!(same(&by_id, &missing), "{:?}", by_id.body);
    // Naming a guest as a project's lead shows them nothing more.
    let gid = s.me(&guest).await["user"]["id"].clone();
    let r =
        s.call(Method::PATCH, &format!("/api/projects/{other}"), Some(&owner), Some(json!({ "lead_id": gid }))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(s.get(&format!("/api/projects/{other}"), Some(&guest)).await.error(), "That project was not found.");
    // Guests never create projects.
    assert_eq!(
        s.post("/api/projects", Some(&guest), json!({ "name": "Mine", "key": "MINE" })).await.status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn other_slices_check_roles_from_an_actor() {
    use crewline_core::features::server::roles::{ProjectRole, WsRole, require_project_role, require_workspace_role};
    use crewline_core::service::{Actor, Via};
    let s = server();
    let (owner, ids) = world(&s).await;
    let viewer =
        s.join(&owner, "val@example.com", "guest", json!([{ "project_id": ids.project, "role": "viewer" }])).await;
    let vid = s.me(&viewer).await["user"]["id"].as_str().unwrap().to_string();
    let svc = s.app.service().unwrap();
    let as_ = |id: Option<&str>| Actor { user_id: id.map(str::to_string), via: Via::Web, agent: None };
    let (oid, pid) = (ids.user.clone(), ids.project.clone());
    svc.store()
        .read(move |c| {
            assert!(require_project_role(c, &as_(Some(&oid)), &pid, ProjectRole::Lead).is_ok());
            assert!(require_project_role(c, &as_(Some(&vid)), &pid, ProjectRole::Viewer).is_ok());
            assert!(require_project_role(c, &as_(Some(&vid)), &pid, ProjectRole::Commenter).is_err());
            assert!(require_workspace_role(c, &as_(Some(&vid)), WsRole::Member).is_err());
            assert!(require_project_role(c, &as_(None), &pid, ProjectRole::Viewer).is_err());
            Ok(())
        })
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_is_checked_against_its_destination_whatever_the_body() {
    let s = server();
    let (owner, ids) = world(&s).await;
    let other = s.project(&owner, "OPS").await;
    // An editor of WEB only, and a member who only views OPS.
    let guest =
        s.join(&owner, "gus@example.com", "guest", json!([{ "project_id": ids.project, "role": "editor" }])).await;
    let viewer = s.join(&owner, "vi@example.com", "member", json!([{ "project_id": other, "role": "viewer" }])).await;
    // Nesting the Value parser refuses, which the handler's struct skips.
    let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
    let nested: Value = serde_json::from_str(&format!(r#"{{"project_id":"OPS","x":{deep}}}"#)).unwrap_or(Value::Null);
    let raw = format!(r#"{{"project_id":"OPS","x":{deep}}}"#);
    let path = format!("/api/tasks/{}/move", ids.task);
    for who in [&guest, &viewer] {
        let r = s.post(&path, Some(who), json!({ "project_id": "OPS" })).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
        let r = s.send_raw(Method::POST, &path, &raw, Some(who)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
        // No destination, or one that isn't text: refused, not skipped.
        for body in [json!({}), json!({ "project_id": 7 }), json!([])] {
            let r = s.post(&path, Some(who), body.clone()).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{body} -> {:?}", r.body);
        }
    }
    assert!(nested.is_null(), "serde_json's Value parser now takes 200 levels; the test needs a deeper body");
    let key: String = s
        .db()
        .query_row("SELECT p.key FROM task t JOIN project p ON p.id = t.project_id WHERE t.id = ?1", [&ids.task], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(key, "WEB", "the task stays where it was");
    // The owner moves it with the same body.
    let r = s.send_raw(Method::POST, &path, &raw, Some(&owner)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
}
