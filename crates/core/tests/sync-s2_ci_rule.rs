//! The CI rule of plan 2.8 (docs/dev/SYNC.md, 12.2): every write on a copy
//! produces one outbox command, which ends as applied, held or rejected; a
//! write with no offline form answers 409 `not_in_offline_copy` and changes
//! nothing. The routes are read from the source, so a new write route in
//! the core or a slice is covered without editing this test.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::Request;
use crewline_core::api::{self, App, Mode};
use crewline_core::features::sync_s2::client::view;
use serde_json::{Value, json};
use tower::ServiceExt;

/// (method, path) of every write route the core and the slices register.
fn write_routes() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![root.join("api/mod.rs")];
    for e in std::fs::read_dir(root.join("features")).unwrap().flatten() {
        let m = e.path().join("mod.rs");
        if m.exists() {
            files.push(m);
        }
    }
    let mut out = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        for (i, _) in text.match_indices(".route(\"") {
            let rest = &text[i + 8..];
            let path = &rest[..rest.find('"').unwrap()];
            let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
            // The authority's /api/sync/v1/ and the view's own routes never
            // reach the intercept.
            if path.starts_with("/api/sync/") {
                continue;
            }
            for m in ["post", "patch", "delete", "put"] {
                if line.contains(&format!("{m}(")) {
                    out.push((m.to_ascii_uppercase(), path.to_string()));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[test]
fn the_route_list_is_read() {
    let routes = write_routes();
    for want in [("PATCH", "/api/tasks/{id}"), ("POST", "/api/projects/{id}/tasks"), ("POST", "/api/setup")] {
        assert!(routes.iter().any(|(m, p)| m == want.0 && p == want.1), "{want:?} not in {routes:?}");
    }
}

async fn call(router: &axum::Router, method: &str, path: &str, body: Value) -> (u16, Value, bool) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status().as_u16();
    let pending = res.headers().contains_key("crewline-pending");
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), pending)
}

#[tokio::test(flavor = "multi_thread")]
async fn every_copy_write_ends_applied_held_or_rejected() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let ops = auth.project("OPS", false);
    // Moving a task between projects is for the lead of both (team roles).
    for p in [&web, &ops] {
        let (p, r) = (p.clone(), ravi.clone());
        auth.svc
            .command(&auth.ws.owner, None, move |w| {
                crewline_core::features::team::service::lead::set_member(w, &p, &r, Some("lead"))
            })
            .unwrap();
    }
    let t_patch = auth.task(&web, "Edit me", json!({}));
    let t_delete = auth.task(&web, "Delete me", json!({}));
    let t_restore = auth.task(&web, "Restore me", json!({}));
    let t_move = auth.task(&web, "Move me", json!({}));
    let t_dep_a = auth.task(&web, "Dep A", json!({}));
    let t_dep_b = auth.task(&web, "Dep B", json!({}));
    let t_dep_c = auth.task(&web, "Dep C", json!({}));
    let dep_id = auth
        .svc
        .command(&auth.ws.owner, None, {
            let a = t_dep_a.clone();
            let b = t_dep_b.clone();
            move |w| {
                Ok(crewline_core::features::schedule::service::add_dependency(
                    w,
                    &crewline_core::features::schedule::service::NewDependency {
                        predecessor_id: a,
                        successor_id: b,
                        kind: Some("fs".into()),
                        lag_days: Some(json!(0)),
                    },
                )?
                .id)
            }
        })
        .unwrap();
    let dep_del_id = auth
        .svc
        .command(&auth.ws.owner, None, {
            let b = t_dep_b.clone();
            let c = t_dep_c.clone();
            move |w| {
                Ok(crewline_core::features::schedule::service::add_dependency(
                    w,
                    &crewline_core::features::schedule::service::NewDependency {
                        predecessor_id: b,
                        successor_id: c,
                        kind: Some("fs".into()),
                        lag_days: Some(json!(0)),
                    },
                )?
                .id)
            }
        })
        .unwrap();
    let tid = t_restore.clone();
    auth.svc.command(&auth.ws.owner, None, move |w| crewline_core::service::task::delete(w, &tid)).unwrap();
    let event_id: String = auth
        .svc
        .store()
        .read(
            |c| Ok(c.query_row("SELECT id FROM activity_event WHERE entity_type = 'task' LIMIT 1", [], |r| r.get(0))?),
        )
        .unwrap();
    let dev = support::device(&auth, &ravi, "Ravi's ThinkPad");
    dev.offline(true);

    let lockdir = tempfile::tempdir().unwrap();
    let lock = Arc::new(crewline_core::ops::DataLock::try_acquire(lockdir.path()).unwrap());
    let app = Arc::new(App::new(
        Mode::Normal(auth.svc.clone()),
        0,
        "s".into(),
        lock,
        crewline_core::config::Storage::inspect(lockdir.path()),
    ));
    *app.slices.sync_s2.copy.write().unwrap() = Some(dev.copy.clone());
    let router = api::routes()
        .merge(view::routes())
        .layer(axum::middleware::from_fn_with_state(app.clone(), view::intercept))
        .with_state(app.clone());

    let pending_events = |dev: &support::Dev| -> i64 {
        if !dev.working_path().exists() {
            return 0;
        }
        dev.copy
            .read(true, |c| Ok(c.query_row("SELECT count(*) FROM activity_event WHERE pending = 1", [], |r| r.get(0))?))
            .unwrap()
    };
    let mut mapped = Vec::new();
    for (method, pattern) in write_routes() {
        let (path, body) = match (method.as_str(), pattern.as_str()) {
            ("POST", "/api/projects/{id}/tasks") => {
                (format!("/api/projects/{web}/tasks"), json!({"title": "Made in the view"}))
            }
            ("PATCH", "/api/tasks/{id}") => (format!("/api/tasks/{t_patch}"), json!({"title": "Edited in the view"})),
            ("DELETE", "/api/tasks/{id}") => (format!("/api/tasks/{t_delete}"), json!({})),
            ("POST", "/api/tasks/{id}/restore") => (format!("/api/tasks/{t_restore}/restore"), json!({})),
            ("POST", "/api/tasks/{id}/move") => (format!("/api/tasks/{t_move}/move"), json!({"project_id": ops})),
            ("POST", "/api/tasks/{id}/comments") => {
                (format!("/api/tasks/{t_patch}/comments"), json!({"body": "Offline comment"}))
            }
            ("POST", "/api/tasks/{id}/watchers") => {
                (format!("/api/tasks/{t_patch}/watchers"), json!({"watching": true}))
            }
            ("POST", "/api/team/board/{id}/place") => {
                (format!("/api/team/board/{t_patch}/place"), json!({"status": "in_progress"}))
            }
            ("POST", "/api/events/{event_id}/revert") => {
                (format!("/api/events/{event_id}/revert"), json!({"batch": false}))
            }
            ("POST", "/api/schedule/tasks/{id}/dates") => (
                format!("/api/schedule/tasks/{t_patch}/dates"),
                json!({"planned_start": "2026-06-01", "planned_end": "2026-06-05"}),
            ),
            ("POST", "/api/schedule/projects/{id}/shift") => {
                (format!("/api/schedule/projects/{web}/shift"), json!({"days": 2}))
            }
            ("POST", "/api/schedule/projects/{id}/baselines") => {
                (format!("/api/schedule/projects/{web}/baselines"), json!({"name": "Offline base"}))
            }
            ("POST", "/api/schedule/dependencies") => (
                "/api/schedule/dependencies".into(),
                json!({"predecessor_id": t_patch, "successor_id": t_dep_a, "lag_days": 0}),
            ),
            ("PATCH", "/api/schedule/dependencies/{id}") => {
                (format!("/api/schedule/dependencies/{dep_id}"), json!({"lag_days": 1}))
            }
            ("DELETE", "/api/schedule/dependencies/{id}") => {
                (format!("/api/schedule/dependencies/{dep_del_id}"), json!({}))
            }
            _ => {
                let p = pattern
                    .replace("/api/projects/{id}", &format!("/api/projects/{web}"))
                    .replace("/api/tasks/{id}", &format!("/api/tasks/{t_patch}"))
                    .replace("{event_id}", &event_id)
                    .replace("{id}", &t_patch);
                (p, json!({}))
            }
        };
        let rows_before = dev.copy.outbox.rows().unwrap().len();
        let pending_before = pending_events(&dev);
        let (status, v, pending) = call(&router, &method, &path, body).await;
        let rows_after = dev.copy.outbox.rows().unwrap().len();
        if status == 409 && v["code"] == "not_in_offline_copy" {
            assert_eq!(rows_after, rows_before, "{method} {pattern} queued a command");
            assert_eq!(pending_events(&dev), pending_before, "{method} {pattern} changed the working copy");
            assert!(v["error"].as_str().unwrap().starts_with("Not available in an offline copy"));
        } else {
            assert!(status == 200 || status == 201, "{method} {pattern}: {status} {v}");
            assert!(pending, "{method} {pattern}: no Crewline-Pending header");
            assert_eq!(rows_after, rows_before + 1, "{method} {pattern}: one outbox command");
            mapped.push(format!("{method} {pattern}"));
        }
    }
    mapped.sort();
    assert_eq!(
        mapped,
        vec![
            "DELETE /api/schedule/dependencies/{id}",
            "DELETE /api/tasks/{id}",
            "PATCH /api/schedule/dependencies/{id}",
            "PATCH /api/tasks/{id}",
            "POST /api/events/{event_id}/revert",
            "POST /api/projects/{id}/tasks",
            "POST /api/schedule/dependencies",
            "POST /api/schedule/projects/{id}/baselines",
            "POST /api/schedule/projects/{id}/shift",
            "POST /api/schedule/tasks/{id}/dates",
            "POST /api/tasks/{id}/comments",
            "POST /api/tasks/{id}/move",
            "POST /api/tasks/{id}/restore",
            "POST /api/tasks/{id}/watchers",
            "POST /api/team/board/{id}/place",
        ]
    );
    // The answers came from the copy the view serves.
    let (s, v, _) = call(&router, "PATCH", &format!("/api/tasks/{t_patch}"), json!({"priority": "high"})).await;
    assert_eq!((s, v["title"].as_str()), (200, Some("Edited in the view")));

    // Back online, every command ends applied, held or rejected.
    let d2 = dev.copy.clone();
    let link = dev.link.clone();
    let pull = dev.pull.clone();
    let report = tokio::task::spawn_blocking(move || {
        link.inner.set_offline(false);
        pull.offline.store(false, std::sync::atomic::Ordering::SeqCst);
        d2.set_reachable(true);
        d2.sync().unwrap()
    })
    .await
    .unwrap();
    assert_eq!(report.applied + report.held + report.rejected, mapped.len() + 1, "{report:?}");
    assert!(dev.copy.outbox.is_empty().unwrap());
    assert_eq!(auth.row(&t_patch)["title"], "Edited in the view");
    assert!(auth.row(&t_delete)["deleted_at"].is_string());
    assert!(auth.row(&t_restore)["deleted_at"].is_null());
    assert_eq!(auth.row(&t_move)["project_id"], json!(ops));
    assert_eq!(auth.count("SELECT count(*) FROM task WHERE title = 'Made in the view'"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_copy_refuses_writes_in_the_view() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let t = auth.task(&web, "Edit me", json!({}));
    let dev = support::device(&auth, &ravi, "A");
    dev.copy.set_level("read_only");
    let lockdir = tempfile::tempdir().unwrap();
    let lock = Arc::new(crewline_core::ops::DataLock::try_acquire(lockdir.path()).unwrap());
    let app = Arc::new(App::new(
        Mode::Normal(auth.svc.clone()),
        0,
        "s".into(),
        lock,
        crewline_core::config::Storage::inspect(lockdir.path()),
    ));
    *app.slices.sync_s2.copy.write().unwrap() = Some(dev.copy.clone());
    let router =
        api::routes().layer(axum::middleware::from_fn_with_state(app.clone(), view::intercept)).with_state(app.clone());
    let (s, v, _) = call(&router, "PATCH", &format!("/api/tasks/{t}"), json!({"title": "x"})).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("read_only_copy")));
    assert_eq!(v["error"], "Northwind's admin allows read-only copies");
    assert!(dev.copy.outbox.is_empty().unwrap());
}
