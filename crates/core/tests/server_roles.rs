//! Roles are enforced by the API, not just the UI (plan, section 8; M1's
//! "A viewer is refused by the API"). The walk finds every write route
//! registered in the source (the core's and every slice's `.route(...)`)
//! and proves a viewer is refused each one, and that the owner is not, so
//! the test can't pass by refusing everything. A second walk takes every
//! read route and proves a guest reads nothing of a project they are not
//! in, where the owner reads it.

mod server_util;

use std::path::{Path, PathBuf};

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server_util::*;
use teambrew_core::features::server::roles;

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
    routes_with(&[("post", Method::POST), ("patch", Method::PATCH), ("put", Method::PUT), ("delete", Method::DELETE)])
}

/// Every GET route registered in the core's source.
fn read_routes() -> Vec<(Method, String)> {
    routes_with(&[("get", Method::GET)])
}

fn routes_with(kinds: &[(&str, Method)]) -> Vec<(Method, String)> {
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
            for (name, m) in kinds.iter().cloned() {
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
    /// A second task of the project, the predecessor of `task`.
    other_task: String,
    dependency: String,
    baseline: String,
    comment: String,
    /// An event of the project (the task's creation).
    event: String,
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
                ("tasks", _) | ("board", _) => ids.task.clone(),
                ("labels", _) => ids.label.clone(),
                ("users", _) => ids.user.clone(),
                ("dependencies", _) => ids.dependency.clone(),
                ("baselines", _) => ids.baseline.clone(),
                ("comments", _) => ids.comment.clone(),
                (_, "{event_id}") => ids.event.clone(),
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
    let task: String = t.body["id"].as_str().unwrap().into();
    let t2 = s
        .post(
            &format!("/api/projects/{project}/tasks"),
            Some(&owner),
            json!({ "title": "Sitemap", "planned_start": "2026-12-07", "planned_end": "2026-12-08" }),
        )
        .await;
    assert_eq!(t2.status, StatusCode::OK, "{:?}", t2.body);
    let other_task: String = t2.body["id"].as_str().unwrap().into();
    let d = s
        .post("/api/schedule/dependencies", Some(&owner), json!({ "predecessor_id": other_task, "successor_id": task }))
        .await;
    assert_eq!(d.status, StatusCode::OK, "{:?}", d.body);
    let b =
        s.post(&format!("/api/schedule/projects/{project}/baselines"), Some(&owner), json!({ "name": "Plan" })).await;
    assert_eq!(b.status, StatusCode::OK, "{:?}", b.body);
    let cm = s.post(&format!("/api/tasks/{task}/comments"), Some(&owner), json!({ "body": "First pass" })).await;
    assert_eq!(cm.status, StatusCode::OK, "{:?}", cm.body);
    let event: String = s
        .db()
        .query_row(
            "SELECT id FROM activity_event WHERE entity_type = 'task' AND entity_id = ?1 AND action = 'created'",
            [&task],
            |r| r.get(0),
        )
        .unwrap();
    let ids = Ids {
        project,
        label: l.body["id"].as_str().unwrap().into(),
        user: me["user"]["id"].as_str().unwrap().into(),
        dependency: d.body["id"].as_str().unwrap().into(),
        baseline: b.body["id"].as_str().unwrap().into(),
        comment: cm.body["id"].as_str().unwrap().into(),
        task,
        other_task,
        event,
    };
    (owner, ids)
}

/// A body for a write route: empty, but a move names its destination (a move
/// without one is refused for everyone).
fn body_for(m: &Method, path: &str, ids: &Ids) -> Option<Value> {
    if path.ends_with("/move") {
        return Some(json!({ "project_id": ids.project }));
    }
    // Writes whose project is in the body name the world's project, so the
    // handler's own role check runs.
    match path {
        "/api/schedule/dependencies" => {
            return Some(json!({ "predecessor_id": ids.task, "successor_id": ids.other_task }));
        }
        "/api/calendar/import" | "/api/calendar/import/preview" => {
            return Some(json!({ "project": ids.project, "csv": "Title\nImported\n" }));
        }
        "/api/ops/update-check" => {
            return Some(json!({ "enabled": false }));
        }
        "/api/ops/reminders" => {
            return Some(json!({ "overdue": true }));
        }
        _ => {}
    }
    (*m != Method::DELETE).then(|| json!({}))
}

/// Writes that act on one project, named in the path or (for the routes
/// `body_for` fills) in the body: a member who only views it is refused.
fn project_scoped(p: &str) -> bool {
    [
        "/api/projects/{",
        "/api/tasks/{",
        "/api/labels/{",
        "/api/schedule/projects/{",
        "/api/schedule/tasks/{",
        "/api/schedule/dependencies",
        "/api/schedule/baselines/{",
        "/api/team/board/{",
        "/api/team/comments/{",
        "/api/events/{",
        "/api/calendar/import",
        "/api/team/tasks/{",
        "/api/team/projects/{",
    ]
    .iter()
    .any(|x| p.starts_with(x))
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
        (Method::POST, "/api/ai/connections/{id}/disconnect"),
        (Method::POST, "/api/admin/connections/{id}/disconnect"),
        (Method::POST, "/oauth/consent"),
        (Method::POST, "/oauth/token"),
        (Method::POST, "/oauth/revoke"),
        (Method::POST, "/api/ops/update-check"),
        (Method::PUT, "/api/ops/update-check"),
        (Method::POST, "/api/ops/reminders"),
        (Method::PUT, "/api/ops/reminders"),
        (Method::POST, "/api/calendar/drive/connect"),
        (Method::POST, "/api/calendar/drive/save"),
        (Method::POST, "/api/calendar/drive/backup"),
        (Method::POST, "/api/calendar/drive/backup/now"),
        (Method::POST, "/api/calendar/drive/backups/restore"),
        (Method::POST, "/api/calendar/drive/backup-key"),
        (Method::PATCH, "/api/workspace"),
        (Method::PUT, "/api/me/timezone"),
        (Method::PUT, "/api/team/projects/{id}/members/{user_id}"),
        (Method::PATCH, "/api/team/permissions"),
        (Method::POST, "/api/team/requests"),
        (Method::POST, "/api/team/requests/{id}/decide"),
        (Method::POST, "/api/team/requests/{id}/withdraw"),
        (Method::POST, "/api/team/tasks/{id}/nudge"),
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
        // A person's own account and inbox are theirs to change, and open /
        // device-token routes take no browser session at all.
        if roles::is_personal(p)
            || teambrew_core::features::is_open(m, p)
            || teambrew_core::features::sync_s1::server_open(m, p)
        {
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
        if !project_scoped(&p) {
            continue;
        }
        let r = s.call(m.clone(), &fill(&p, &ids), Some(&viewer), body_for(&m, &p, &ids)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p} -> {:?}", r.body);
        checked += 1;
    }
    assert!(checked >= 25, "{checked}");
    // Nothing changed: no new task, link or comment.
    let c = s.db();
    let n: (i64, i64, i64) = c
        .query_row(
            "SELECT (SELECT count(*) FROM task), (SELECT count(*) FROM dependency), (SELECT count(*) FROM comment)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(n, (2, 1, 1));
    // As a member, they may start a project of their own (judgment: members
    // see every project in v1, and create them), and they lead it.
    let r = s.post("/api/projects", Some(&viewer), json!({ "name": "Ops", "key": "OPS" })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["lead_id"], s.me(&viewer).await["user"]["id"]);
    let r = s.call(Method::PATCH, "/api/projects/OPS", Some(&viewer), Some(json!({ "name": "Operations" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // Deleting a project is the owners' and admins' by default, even for
    // its lead, until the workspace gives it to leads too.
    let r = s.call(Method::DELETE, "/api/projects/OPS", Some(&viewer), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    assert_eq!(r.body["error"], "Only owners and admins can delete a project.");
    let r = s
        .call(
            Method::PATCH,
            "/api/team/permissions",
            Some(&viewer),
            Some(json!({ "delete_project": ["lead", "admin"] })),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = s
        .call(
            Method::PATCH,
            "/api/team/permissions",
            Some(&owner),
            Some(json!({ "delete_project": ["lead", "admin"] })),
        )
        .await;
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
    let never = [
        "/api/setup",
        "/api/recovery/restore",
        "/api/server/setup/owner",
        "/api/server/setup/import",
        "/api/server/setup/check-key",
    ];
    let target = Ids { user: "00000000-0000-7000-8000-00000000abcd".into(), ..ids };
    for (m, p) in write_routes() {
        // Routes outside /api and open / device-token routes take their own tokens.
        if never.contains(&p.as_str())
            || !p.starts_with("/api/")
            || teambrew_core::features::is_open(&m, &p)
            || teambrew_core::features::sync_s1::server_open(&m, &p)
        {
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
    use teambrew_core::features::server::roles::{ProjectRole, WsRole, require_project_role, require_workspace_role};
    use teambrew_core::service::{Actor, Via};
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

/// Extra query strings for read routes that need them, so the walk reads
/// real answers rather than "missing parameter".
fn queries(path: &str, hidden_key: &str) -> Vec<String> {
    let range = "from=2026-11-01&to=2027-02-28";
    match path {
        "/api/schedule/calendar" => vec![format!("?{range}"), format!("?{range}&project={hidden_key}")],
        "/api/events" | "/api/events/export" => {
            vec![String::new(), format!("?project={hidden_key}"), "?format=jsonl".into(), "?ai=1".into()]
        }
        "/api/ai/search" => vec!["?q=ZQXMARK".into(), format!("?q=launch&project={hidden_key}")],
        "/api/calendar/report" | "/api/calendar/report.csv" => vec![format!("?{range}"), String::new()],
        "/api/calendar/export.ics" | "/api/calendar/export/tasks.csv" => {
            vec![String::new(), format!("?project={hidden_key}")]
        }
        "/api/schedule/workload" => vec!["?from=2026-12-01&weeks=8".into()],
        "/api/team/calendar" => vec![format!("?{range}"), format!("?{range}&filter=all")],
        "/api/team/follow-ups" => vec![String::new(), "?days=60".into()],
        _ => vec![String::new()],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guest_reads_nothing_of_a_project_they_are_not_in() {
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::{Request, header};
    use futures_util::StreamExt;
    use tower::ServiceExt;

    let s = server();
    let (owner, ids) = world(&s).await;
    let me = ids.user.clone();
    // A project the guest is not in, everything in it named with the mark.
    const MARK: &str = "ZQX";
    let hidden = s.project(&owner, "ZQX").await;
    let r = s
        .call(Method::PATCH, &format!("/api/projects/{hidden}"), Some(&owner), Some(json!({ "name": "ZQXMARK plans" })))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let mk = |title: &str, start: &str| json!({ "title": title, "assignee_id": me, "planned_start": start, "planned_end": start, "deadline": "2027-01-29" });
    let ht = s.post(&format!("/api/projects/{hidden}/tasks"), Some(&owner), mk("ZQXMARK launch", "2026-12-21")).await;
    let hidden_task = ht.body["id"].as_str().unwrap().to_string();
    let hp = s.post(&format!("/api/projects/{hidden}/tasks"), Some(&owner), mk("ZQXMARK prep", "2026-12-14")).await;
    let hidden_prep = hp.body["id"].as_str().unwrap().to_string();
    // Linked across projects: WEB's task waits for a hidden one.
    let d = s
        .post(
            "/api/schedule/dependencies",
            Some(&owner),
            json!({ "predecessor_id": hidden_prep, "successor_id": ids.task }),
        )
        .await;
    assert_eq!(d.status, StatusCode::OK, "{:?}", d.body);
    let hd = s
        .post(
            "/api/schedule/dependencies",
            Some(&owner),
            json!({ "predecessor_id": hidden_prep, "successor_id": hidden_task }),
        )
        .await;
    let hl = s
        .post(
            &format!("/api/projects/{hidden}/labels"),
            Some(&owner),
            json!({ "name": "ZQXMARK-label", "colour": "#3A63C9" }),
        )
        .await;
    let hb = s
        .post(&format!("/api/schedule/projects/{hidden}/baselines"), Some(&owner), json!({ "name": "ZQXMARK base" }))
        .await;
    let hc =
        s.post(&format!("/api/tasks/{hidden_task}/comments"), Some(&owner), json!({ "body": "ZQXMARK note" })).await;
    for r in [&hd, &hl, &hb, &hc] {
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    }
    let hidden_event: String = s
        .db()
        .query_row("SELECT id FROM activity_event WHERE entity_id = ?1 AND action = 'created'", [&hidden_task], |r| {
            r.get(0)
        })
        .unwrap();
    let hidden_ids = Ids {
        project: hidden.clone(),
        task: hidden_task.clone(),
        label: hl.body["id"].as_str().unwrap().into(),
        user: ids.user.clone(),
        other_task: hidden_prep.clone(),
        dependency: hd.body["id"].as_str().unwrap().into(),
        baseline: hb.body["id"].as_str().unwrap().into(),
        comment: hc.body["id"].as_str().unwrap().into(),
        event: hidden_event,
    };
    let guest =
        s.join(&owner, "client@example.com", "guest", json!([{ "project_id": ids.project, "role": "viewer" }])).await;

    let text = |r: &Reply| match &r.body {
        Value::String(t) => t.clone(),
        v => v.to_string(),
    };
    let mut walked = 0;
    let mut owner_saw = 0;
    for (m, p) in read_routes() {
        // The stream never ends (checked below); feeds and /mcp take their
        // own tokens.
        if p == "/api/events/live" || !p.starts_with("/api/") {
            continue;
        }
        for set in [&ids, &hidden_ids] {
            for q in queries(&p, "ZQX") {
                let path = format!("{}{q}", fill(&p, set));
                let g = s.call(m.clone(), &path, Some(&guest), None).await;
                assert!(!text(&g).contains(MARK), "a guest read {path} -> {} {}", g.status, text(&g));
                walked += 1;
                if text(&s.call(m.clone(), &path, Some(&owner), None).await).contains(MARK) {
                    owner_saw += 1;
                }
            }
        }
    }
    assert!(walked >= 80, "{walked}");
    assert!(owner_saw >= 15, "the walk reads real answers: the owner saw the mark on {owner_saw}");
    // The guest still reads their own project, links and all.
    let tl = s.get(&format!("/api/schedule/projects/{}/timeline", ids.project), Some(&guest)).await;
    assert_eq!(tl.status, StatusCode::OK, "{:?}", tl.body);
    assert_eq!(tl.body["dependencies"].as_array().unwrap().len(), 1, "only the link inside WEB: {:?}", tl.body);
    let otl = s.get(&format!("/api/schedule/projects/{}/timeline", ids.project), Some(&owner)).await;
    assert_eq!(otl.body["dependencies"].as_array().unwrap().len(), 2);

    // The live stream: a change in the hidden project never reaches the
    // guest's window; one in their project does.
    let mut req = Request::builder()
        .method(Method::GET)
        .uri("/api/events/live")
        .header(header::HOST, s.cfg.authority.clone())
        .header(header::COOKIE, format!("teambrew={guest}"))
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(ConnectInfo("127.0.0.1:50001".parse::<std::net::SocketAddr>().unwrap()));
    let res = s.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mut body = res.into_body().into_data_stream();
    let first = tokio::time::timeout(std::time::Duration::from_secs(5), body.next()).await.unwrap().unwrap().unwrap();
    assert!(String::from_utf8_lossy(&first).contains("hello"));
    let r = s
        .call(Method::PATCH, &format!("/api/tasks/{hidden_task}"), Some(&owner), Some(json!({ "title": "ZQXMARK v2" })))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = s
        .call(
            Method::PATCH,
            &format!("/api/tasks/{}", ids.task),
            Some(&owner),
            Some(json!({ "title": "Wireframes v2" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let mut got = String::new();
    let end = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !got.contains(&ids.task) {
        match tokio::time::timeout_at(end, body.next()).await {
            Ok(Some(Ok(b))) => got.push_str(&String::from_utf8_lossy(&b)),
            _ => break,
        }
    }
    assert!(got.contains(&ids.task), "the guest's project's change arrives: {got}");
    assert!(!got.contains(&hidden_task) && !got.contains(&hidden), "nothing of the hidden project: {got}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_revert_is_checked_against_every_project_it_touches() {
    let s = server();
    let (owner, ids) = world(&s).await;
    let ops = s.project(&owner, "OPS").await;
    // Editor in WEB (a member's default), only a viewer in OPS.
    let member = s.join(&owner, "mo@example.com", "member", json!([{ "project_id": ops, "role": "viewer" }])).await;
    // The owner moves WEB's task, with its comment, into OPS.
    let r = s.post(&format!("/api/tasks/{}/move", ids.task), Some(&owner), json!({ "project_id": ops })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let (event, filed_under): (String, String) = s
        .db()
        .query_row(
            "SELECT id, project_id FROM activity_event WHERE entity_type = 'task' AND entity_id = ?1 AND project_id = ?2
              ORDER BY seq DESC LIMIT 1",
            [&ids.task, &ids.project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(filed_under, ids.project, "the move left an event in WEB's feed");
    // Reverting the event in WEB's feed would move the task out of OPS,
    // where the member only views: refused, alone or with its batch.
    for batch in [false, true] {
        let r = s
            .post(&format!("/api/events/{event}/revert"), Some(&member), json!({ "batch": batch, "confirm": true }))
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "batch {batch}: {:?}", r.body);
    }
    let at: String = s.db().query_row("SELECT project_id FROM task WHERE id = ?1", [&ids.task], |r| r.get(0)).unwrap();
    assert_eq!(at, ops, "the task stays in OPS");
    // The comment went with its task: its project is OPS's now.
    let r = s
        .call(
            Method::PATCH,
            &format!("/api/team/comments/{}", ids.comment),
            Some(&member),
            Some(json!({ "body": "x" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    // The owner may.
    let r =
        s.post(&format!("/api/events/{event}/revert"), Some(&owner), json!({ "batch": false, "confirm": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["reverted"], json!(true), "{:?}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_guest_editors_drag_names_nothing_of_projects_they_cannot_see() {
    let s = server();
    let (owner, ids) = world(&s).await;
    let hidden = s.project(&owner, "ZQX").await;
    for p in [&ids.project, &hidden] {
        let r = s
            .call(Method::PATCH, &format!("/api/projects/{p}"), Some(&owner), Some(json!({ "auto_schedule": true })))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    }
    // WEB's Sitemap (7-8 Dec) has a task in the hidden project waiting for it.
    let h = s
        .post(
            &format!("/api/projects/{hidden}/tasks"),
            Some(&owner),
            json!({ "title": "ZQXMARK follow-up", "planned_start": "2026-12-09", "planned_end": "2026-12-09" }),
        )
        .await;
    let hidden_task = h.body["id"].as_str().unwrap().to_string();
    let d = s
        .post(
            "/api/schedule/dependencies",
            Some(&owner),
            json!({ "predecessor_id": ids.other_task, "successor_id": hidden_task }),
        )
        .await;
    assert_eq!(d.status, StatusCode::OK, "{:?}", d.body);
    let guest =
        s.join(&owner, "client@example.com", "guest", json!([{ "project_id": ids.project, "role": "editor" }])).await;
    let later = json!({ "planned_start": "2026-12-14", "planned_end": "2026-12-15" });
    let preview = format!("/api/schedule/tasks/{}/dates/preview", ids.other_task);
    // The owner's preview names the hidden task it pushes; the guest's does not.
    let o = s.post(&preview, Some(&owner), later.clone()).await;
    assert_eq!(o.status, StatusCode::OK, "{:?}", o.body);
    assert!(o.body.to_string().contains(&hidden_task), "{:?}", o.body);
    let g = s.post(&preview, Some(&guest), later.clone()).await;
    assert_eq!(g.status, StatusCode::OK, "{:?}", g.body);
    assert!(!g.body.to_string().contains(&hidden_task), "{:?}", g.body);
    let shift = format!("/api/schedule/projects/{}/shift/preview", ids.project);
    let g = s.post(&shift, Some(&guest), json!({ "days": 3 })).await;
    assert_eq!(g.status, StatusCode::OK, "{:?}", g.body);
    assert!(!g.body.to_string().contains(&hidden_task) && !g.body.to_string().contains("ZQX"), "{:?}", g.body);
    // The drop itself: the answer's moved list keeps to WEB too.
    let g = s.post(&format!("/api/schedule/tasks/{}/dates", ids.other_task), Some(&guest), later).await;
    assert_eq!(g.status, StatusCode::OK, "{:?}", g.body);
    assert!(!g.body.to_string().contains(&hidden_task), "{:?}", g.body);
    assert!(g.body["moved"].as_array().unwrap().iter().any(|m| m["id"] == json!(ids.other_task)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn release_ops_routes_enforce_roles() {
    let s = server();
    let (owner, ids) = world(&s).await;
    let admin = s.join(&owner, "ada@example.com", "admin", json!([])).await;
    let member = s.join(&owner, "mo@example.com", "member", json!([])).await;
    let guest =
        s.join(&owner, "client@example.com", "guest", json!([{ "project_id": ids.project, "role": "viewer" }])).await;

    // Everyone signed in can read update status (for the update notice in the shell).
    for who in [&owner, &admin, &member, &guest] {
        let r = s.get("/api/ops/update-check", Some(who)).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    }

    // Only owners and admins can switch the update check; members and guests get 403.
    for method in [Method::POST, Method::PUT] {
        for who in [&member, &guest] {
            let r = s.call(method.clone(), "/api/ops/update-check", Some(who), Some(json!({ "enabled": false }))).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} -> {:?}", r.body);
        }
        for who in [&owner, &admin] {
            let r = s.call(method.clone(), "/api/ops/update-check", Some(who), Some(json!({ "enabled": false }))).await;
            // Test builds have no release key -> 409 Conflict (past the role check, never 403).
            assert_eq!(r.status, StatusCode::CONFLICT, "{method} -> {:?}", r.body);
            assert!(r.error().contains("no release key"), "{:?}", r.body);
        }
    }

    // Every signed-in role can read and update their own reminder and digest switches,
    // without touching anyone else's switches.
    for (who, email) in [
        (&owner, "asha@example.com"),
        (&admin, "ada@example.com"),
        (&member, "mo@example.com"),
        (&guest, "client@example.com"),
    ] {
        let r = s.get("/api/ops/reminders", Some(who)).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        assert_eq!(r.body["email"]["address"], json!(email));
        let r = s
            .call(Method::POST, "/api/ops/reminders", Some(who), Some(json!({ "digest": false, "overdue": false })))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        assert_eq!(r.body["kinds"][1]["enabled"], json!(false));
        assert_eq!(r.body["kinds"][2]["enabled"], json!(false));
    }
    // Re-enabling for member does not affect guest.
    let r = s.call(Method::PUT, "/api/ops/reminders", Some(&member), Some(json!({ "digest": true }))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["kinds"][2]["enabled"], json!(true));
    let g = s.get("/api/ops/reminders", Some(&guest)).await;
    assert_eq!(g.body["kinds"][2]["enabled"], json!(false));
}

/// Google Drive (docs/GOOGLE.md): each member saves reports to their own
/// Drive, but the workspace's backups to Drive, restoring one and its key
/// are the owners' and admins' only; a viewer is refused every Drive write
/// (the walk above).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_owners_and_admins_handle_backups_in_drive() {
    let s = server();
    let (owner, ids) = world(&s).await;
    let member =
        s.join(&owner, "mia@example.com", "member", json!([{ "project_id": ids.project, "role": "editor" }])).await;
    for (m, p, body) in [
        (Method::POST, "/api/calendar/drive/backup", Some(json!({ "on": true, "keep": 3 }))),
        (Method::POST, "/api/calendar/drive/backup/now", Some(json!({}))),
        (Method::POST, "/api/calendar/drive/backup-key", Some(json!({ "passphrase": null }))),
        (Method::GET, "/api/calendar/drive/backups", None),
        (Method::POST, "/api/calendar/drive/backups/restore", Some(json!({ "file_id": "x" }))),
        (Method::POST, "/api/calendar/drive/save", Some(json!({ "what": "workspace_json" }))),
    ] {
        let r = s.call(m.clone(), p, Some(&member), body).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p} -> {:?}", r.body);
    }
    // The member reads their own Drive status, and nobody's backups.
    let r = s.get("/api/calendar/drive", Some(&member)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["can_back_up"], false);
    assert!(r.body["backup"].is_null());
    // The owner passes the role check (and is then told what is missing).
    let r = s.post("/api/calendar/drive/backup", Some(&owner), json!({ "on": true })).await;
    assert_ne!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = s.get("/api/calendar/drive", Some(&owner)).await;
    assert_eq!(r.body["can_back_up"], true);
    // No key was exported, and nothing was logged for the refusals.
    let n: i64 = s
        .db()
        .query_row("SELECT count(*) FROM activity_event WHERE entity_type = 'google_drive'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

/// Settings → Workspace: owners and admins rename the workspace and set its
/// timezone; members and guests are refused. Everyone sets their own
/// timezone, and only their own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_settings_are_for_owners_and_admins() {
    let s = server();
    let (owner, ids) = world(&s).await;
    let admin = s.join(&owner, "ada@example.com", "admin", json!([])).await;
    let member = s.join(&owner, "mo@example.com", "member", json!([])).await;
    let guest =
        s.join(&owner, "client@example.com", "guest", json!([{ "project_id": ids.project, "role": "viewer" }])).await;

    for who in [&member, &guest] {
        let r = s.call(Method::PATCH, "/api/workspace", Some(who), Some(json!({ "name": "Taken over" }))).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    }
    let r = s.call(Method::PATCH, "/api/workspace", Some(&admin), Some(json!({ "name": "Northwind studio" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["name"], "Northwind studio");
    let r = s.call(Method::PATCH, "/api/workspace", Some(&owner), Some(json!({ "timezone": "Mars/Olympus" }))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    let r = s.call(Method::PATCH, "/api/workspace", Some(&owner), Some(json!({ "timezone": "Asia/Kolkata" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["timezone"], "Asia/Kolkata");

    // The log has both changes, with the old and new values.
    let c = s.db();
    let changes: Vec<String> = c
        .prepare(
            "SELECT changes FROM activity_event WHERE entity_type = 'workspace' AND action = 'updated' ORDER BY seq",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let last: Vec<Value> =
        changes.iter().rev().take(2).flat_map(|c| serde_json::from_str::<Vec<Value>>(c).unwrap()).collect();
    assert!(last.iter().any(|c| c["field"] == "timezone" && c["new"] == "Asia/Kolkata"), "{last:?}");
    assert!(
        last.iter().any(|c| c["field"] == "name" && c["new"] == "Northwind studio" && c["old"].is_string()),
        "{last:?}"
    );

    // Each person sets their own timezone; a guest too.
    for (who, email) in [(&member, "mo@example.com"), (&guest, "client@example.com")] {
        let r = s.call(Method::PUT, "/api/me/timezone", Some(who), Some(json!({ "timezone": "Europe/Berlin" }))).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        let tz: Option<String> =
            c.query_row("SELECT timezone FROM user WHERE email = ?1", [email], |r| r.get(0)).unwrap();
        assert_eq!(tz.as_deref(), Some("Europe/Berlin"));
    }
    let r = s.call(Method::PUT, "/api/me/timezone", Some(&member), Some(json!({ "timezone": "Nowhere/Here" }))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    let r = s.call(Method::PUT, "/api/me/timezone", Some(&member), Some(json!({ "timezone": null }))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let tz: Option<String> =
        c.query_row("SELECT timezone FROM user WHERE email = 'mo@example.com'", [], |r| r.get(0)).unwrap();
    assert_eq!(tz, None);
    // Nobody else's changed.
    let tz: Option<String> =
        c.query_row("SELECT timezone FROM user WHERE email = 'ada@example.com'", [], |r| r.get(0)).unwrap();
    assert_ne!(tz.as_deref(), Some("Europe/Berlin"));
}

/// Reads that are downloads: refused by "What they can see" when its
/// Exports switch is off.
fn is_export(path: &str) -> bool {
    path.ends_with(".csv")
        || path.ends_with("delivered.html")
        || path.ends_with("/workspace.json")
        || path == "/api/events/export"
        || path.starts_with("/api/calendar/export/")
}

/// Reports and Workload: the workspace default refuses someone who neither
/// leads nor manages; their own "What they can see" opens them, narrowed.
fn is_report_or_workload(path: &str) -> bool {
    path.starts_with("/api/calendar/report") || path == "/api/schedule/workload"
}

/// The walk over every read route, for "What they can see": Mo has their
/// own (their own work only, Exports off), Ed follows the workspace
/// default, and neither leads or manages anyone. Every download is refused
/// Mo for exports; Reports and Workload open for Mo where Ed is refused;
/// every other read answers Mo as it answers Ed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_they_can_see_is_checked_on_every_read_route() {
    let s = server();
    let (owner, ids) = world(&s).await;
    let mo = s.join(&owner, "mo@example.com", "member", json!([])).await;
    let ed = s.join(&owner, "ed@example.com", "member", json!([])).await;
    let mo_id = s.me(&mo).await["user"]["id"].as_str().unwrap().to_string();
    let r = s
        .call(
            Method::PATCH,
            &format!("/api/people/{mo_id}"),
            Some(&owner),
            Some(json!({ "visibility": { "scope": "own", "reports": true, "workload": true, "audit": true, "exports": false } })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let (mut exports, mut opened, mut same) = (0, 0, 0);
    for (m, p) in read_routes() {
        if p == "/api/events/live" || !p.starts_with("/api/") {
            continue;
        }
        for q in queries(&p, "WEB") {
            let path = format!("{}{q}", fill(&p, &ids));
            let a = s.call(m.clone(), &path, Some(&mo), None).await;
            let b = s.call(m.clone(), &path, Some(&ed), None).await;
            if is_export(&p) {
                assert_eq!(a.status, StatusCode::FORBIDDEN, "{path}: {:?}", a.body);
                assert!(a.error().contains("exports") || b.status == StatusCode::FORBIDDEN, "{path}: {}", a.error());
                exports += 1;
            } else if is_report_or_workload(&p) {
                assert_ne!(a.status, StatusCode::FORBIDDEN, "{path}: {:?}", a.body);
                assert_eq!(b.status, StatusCode::FORBIDDEN, "{path}: {:?}", b.body);
                opened += 1;
            } else {
                assert_eq!(
                    a.status == StatusCode::FORBIDDEN,
                    b.status == StatusCode::FORBIDDEN,
                    "{path}: {} {:?} / {} {:?}",
                    a.status,
                    a.body,
                    b.status,
                    b.body
                );
                same += 1;
            }
        }
    }
    assert!(exports >= 5 && opened >= 3 && same >= 40, "{exports} {opened} {same}");
    // The Drive save, the one write that is an export.
    let r = s.post("/api/calendar/drive/save", Some(&mo), json!({ "what": "tasks_csv" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    assert!(r.error().contains("exports"), "{}", r.error());
    // The guard's rule, straight: a principal with Exports off is refused
    // every export path, and the same principal with it on is not.
    let c = s.db();
    let who = roles::principal_for(
        &c,
        &teambrew_core::service::Actor {
            user_id: Some(mo_id.clone()),
            via: teambrew_core::service::Via::Web,
            agent: None,
        },
    )
    .unwrap()
    .unwrap();
    for path in ["/api/calendar/report.csv", "/api/calendar/report/delivered.csv", "/api/events/export"] {
        assert!(roles::authorize(&c, &who, &Method::GET, path, None).is_err(), "{path}");
    }
    assert!(roles::authorize(&c, &who, &Method::GET, "/api/calendar/report/delivered", None).is_ok());
}
