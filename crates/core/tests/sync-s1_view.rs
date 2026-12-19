//! The copy view (SYNC.md, 7.6): the desktop guard, the S1 write refusal on
//! every write route, the courtesy lock, and swaps.

#[path = "sync-s1_support/mod.rs"]
mod support;

use crewline_core::features::sync_s1::client::settings::{Choice, CopyState};
use serde_json::json;
use support::{Authority, Device, View};

fn synced() -> (Authority, Device, String) {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    let t = a.add_task(&web, "One");
    let mut d = Device::new(&a, "ravi");
    assert_eq!(d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap().state, CopyState::Ready);
    (a, d, t)
}

#[test]
fn s1_every_write_route_answers_read_only_copy() {
    let (_a, mut d, t) = synced();
    let view = View::open(&mut d);
    let routes = [
        ("POST", "/api/setup".to_string()),
        ("POST", "/api/projects".into()),
        ("PATCH", "/api/projects/WEB".into()),
        ("DELETE", "/api/projects/WEB".into()),
        ("POST", "/api/projects/WEB/restore".into()),
        ("POST", "/api/projects/WEB/tasks".into()),
        ("POST", "/api/projects/WEB/labels".into()),
        ("PATCH", "/api/labels/x".into()),
        ("DELETE", "/api/labels/x".into()),
        ("PATCH", format!("/api/tasks/{t}")),
        ("DELETE", "/api/tasks/WEB-1".into()),
        ("POST", "/api/tasks/WEB-1/restore".into()),
        ("POST", "/api/tasks/WEB-1/move".into()),
        ("POST", "/api/recovery/restore".into()),
        ("PUT", "/api/tasks/WEB-1".into()),
        ("POST", "/api/sync/view/status".into()),
        ("POST", "/api/a-route-a-slice-adds-later".into()),
    ];
    for (method, path) in routes {
        let ans = view.send(method, &path, json!({ "title": "x", "name": "x", "key": "NEW" }));
        assert_eq!(ans.status, 409, "{method} {path}: {:?}", ans.json);
        assert_eq!(ans.json["code"], json!("read_only_copy"), "{method} {path}");
        assert_eq!(ans.json["error"], json!("This is a read-only offline copy of Northwind."));
    }
    // Nothing changed in the copy.
    assert_eq!(d.copy_count("SELECT count(*) FROM project"), 1);
    assert_eq!(d.copy_count("SELECT count(*) FROM task WHERE title = 'One'"), 1);
    assert_eq!(view.get("/api/tasks/WEB-1").json["title"], json!("One"));
}

#[test]
fn view_guard_checks_host_origin_and_secret() {
    let (_a, mut d, _) = synced();
    let view = View::open(&mut d);
    let host = ("host", format!("127.0.0.1:{}", view.port));
    let secret = ("x-crewline-launch", view.secret.clone());
    assert_eq!(view.request("GET", "/api/projects", &[host.clone(), secret.clone()], None).status, 200);
    assert_eq!(view.request("GET", "/api/projects", std::slice::from_ref(&host), None).status, 401, "no secret");
    let wrong = ("x-crewline-launch", "wrong".to_string());
    assert_eq!(view.request("GET", "/api/projects", &[host.clone(), wrong], None).status, 401);
    let other_host = ("host", "localhost:47221".to_string());
    assert_eq!(view.request("GET", "/api/projects", &[other_host, secret.clone()], None).status, 421);
    let origin = ("origin", "http://evil.example".to_string());
    assert_eq!(view.request("GET", "/api/projects", &[host.clone(), secret.clone(), origin], None).status, 403);
    let ok = view.get("/api/projects");
    assert_eq!(ok.headers.get("x-frame-options").unwrap(), "DENY");
    // A session or token is never accepted here.
    let bearer = ("authorization", "Bearer crwd_whatever".to_string());
    assert_eq!(view.request("GET", "/api/projects", &[host, bearer], None).status, 401);
}

#[test]
fn courtesy_lock_answers_423() {
    let (a, mut d, _) = synced();
    a.set_policy(json!({ "offline_max_days": 2 }));
    assert_eq!(d.step().state, CopyState::Ready);
    let view = View::open(&mut d);
    assert_eq!(view.get("/api/projects").status, 200);

    // Three days without contact, on the person's own clock.
    let mut s = d.settings_on_disk();
    s.last_contact_at = Some((chrono::Utc::now() - chrono::Duration::days(3)).to_rfc3339());
    s.save(&d.paths()).unwrap();
    let ans = view.get("/api/projects");
    assert_eq!(ans.status, 423);
    assert_eq!(ans.json["code"], json!("copy_locked"));
    assert_eq!(ans.json["error"], json!("This offline copy is locked until you connect to Northwind."));
    let status = view.get("/api/sync/view/status");
    assert_eq!(status.status, 200);
    assert_eq!(status.json["locked"], json!(true));

    // A contact lifts it.
    assert_eq!(d.step().state, CopyState::Ready);
    assert_eq!(view.get("/api/projects").status, 200);
}

#[test]
fn a_rebuild_swaps_the_file_under_an_open_view() {
    let (a, mut d, t) = synced();
    let view = View::open(&mut d);
    assert_eq!(view.get("/api/tasks/WEB-1").json["title"], json!("One"));
    let before = d.copy().1;

    // An access change makes the next pull a rebuild (a new file swapped in).
    let ravi = d.worker.settings.user_id.clone().unwrap();
    a.set_role(&ravi, "admin");
    a.update_task(&t, json!({ "title": "After the swap" }));
    assert_eq!(d.step().state, CopyState::Ready);
    assert!(d.copy().1.built_at >= before.built_at);
    assert_eq!(view.get("/api/tasks/WEB-1").json["title"], json!("After the swap"));
    let status = view.get("/api/sync/view/status");
    assert_eq!(status.json["serving"], json!(true));
}

#[test]
fn a_wiped_copy_is_no_longer_served() {
    let (a, mut d, _) = synced();
    let view = View::open(&mut d);
    a.revoke_device(&d.device_id());
    d.step();
    let ans = view.get("/api/projects");
    assert_ne!(ans.status, 200, "{:?}", ans.json);
    assert!(!d.has_copy());
}
