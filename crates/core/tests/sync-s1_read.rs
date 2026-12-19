//! S1, "Done looks like" 1: a laptop offline for a day reads the team plan,
//! searches it and sees History, marked "Offline copy as of <time>".

#[path = "sync-s1_support/mod.rs"]
mod support;

use crewline_core::features::sync_s1::client::bridge;
use crewline_core::features::sync_s1::client::settings::{Choice, CopyState};
use crewline_core::features::sync_s1::client::view::AS_OF_HEADER;
use serde_json::json;
use support::{Authority, Device, View};

#[test]
fn offline_for_a_day_reads_searches_and_history() {
    let a = Authority::start();
    let ravi = a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    let t1 = a.add_task_with(
        &web,
        "Launch page copy",
        json!({ "planned_start": "2027-01-04", "planned_end": "2027-01-08" }),
    );
    a.add_task(&web, "Pricing table");
    a.update_task(&t1, json!({ "title": "Launch page copy, second draft", "assignee_id": ravi }));

    let mut d = Device::new(&a, "ravi");
    let st = d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    assert_eq!(st.state, CopyState::Ready, "{st:?}");
    assert_eq!(st.team, "Northwind");
    assert!(st.as_of.is_some());

    // A change made while the laptop is still connected reaches the copy.
    a.update_task(&t1, json!({ "deadline": "2027-01-10" }));
    assert_eq!(d.step().state, CopyState::Ready);
    let (_, meta) = d.copy();

    // The laptop leaves the network for a day.
    d.offline(true);
    d.step();
    let st = d.step();
    assert!(!st.reachable, "two failed contacts make the team unreachable");
    let mut s = d.settings_on_disk();
    s.last_contact_at = Some((chrono::Utc::now() - chrono::Duration::hours(24)).to_rfc3339());
    s.save(&d.paths()).unwrap();
    // The team keeps changing; the copy can't see it.
    a.update_task(&t1, json!({ "title": "Changed while the laptop was away" }));

    let view = View::open(&mut d);
    let status = view.get("/api/sync/view/status");
    assert_eq!(status.status, 200, "{:?}", status.json);
    assert_eq!(status.json["as_of"], json!(meta.synced_at));
    assert_eq!(status.json["reachable"], json!(false));
    assert_eq!(status.json["team"], json!("Northwind"));
    assert_eq!(status.json["level"], json!("read_only"));

    let inst = view.get("/api/instance");
    assert_eq!(inst.json["mode"], json!("replica"));

    // The plan, in the same shapes as online.
    let projects = view.get("/api/projects");
    assert_eq!(projects.status, 200);
    assert_eq!(projects.json[0]["key"], json!("WEB"));
    assert_eq!(projects.json[0]["tasks"], json!(2));
    assert_eq!(projects.headers.get(AS_OF_HEADER).unwrap().to_str().unwrap(), meta.synced_at);
    let tasks = view.get("/api/projects/WEB/tasks");
    assert_eq!(tasks.status, 200);
    let first = tasks.json.as_array().unwrap().iter().find(|t| t["id"] == json!(t1)).unwrap().clone();
    assert_eq!(first["title"], json!("Launch page copy, second draft"));
    assert_eq!(first["deadline"], json!("2027-01-10"));
    assert_eq!(first["assignee_id"], json!(ravi));
    let task = view.get("/api/tasks/WEB-1");
    assert_eq!(task.json["key"], json!("WEB-1"));

    // History, with who did what.
    let history = view.get("/api/tasks/WEB-1/history");
    assert_eq!(history.status, 200);
    let events = history.json.as_array().unwrap();
    assert_eq!(events.len(), 3, "created and two updates: {events:?}");
    assert_eq!(events[0]["changes"][0]["field"], json!("deadline"));
    assert_eq!(events[2]["action"], json!("created"));
    assert_eq!(events[2]["actor_name"], json!("Asha Rao"));
    let activity = view.get("/api/projects/WEB/activity");
    assert_eq!(activity.status, 200);
    assert!(activity.json.as_array().unwrap().len() >= 4);

    // Search, as `crewline mcp --team` and the copy's search use it.
    let (conn, _) = d.copy();
    let hits = bridge::search(&conn, "pricing", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].key, "WEB-2");
    assert_eq!(bridge::search(&conn, "web-1", 10).unwrap()[0].id, t1);
    assert!(bridge::search(&conn, "Changed while", 10).unwrap().is_empty(), "the copy is as of its time");
}

#[test]
fn a_copy_without_a_connection_ever_again_stays_readable() {
    let a = Authority::start();
    let web = a.add_project("WEB", "Website");
    a.add_task(&web, "One");
    let mut d = Device::new(&a, "asha");
    d.sign_in(&a.owner_email.clone(), Choice::ReadEdit).unwrap();
    d.offline(true);
    for _ in 0..3 {
        let st = d.step();
        assert_eq!(st.state, CopyState::Ready);
        assert!(st.as_of.is_some());
    }
    assert_eq!(d.copy_count("SELECT count(*) FROM task"), 1);
}
