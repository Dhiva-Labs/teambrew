//! S1, "Done looks like" 6: Claude reads the copy offline with an "as of"
//! stamp, and its writes are refused (plan, 11.3 and D18; SYNC.md, 11).

#[path = "sync-s1_support/mod.rs"]
mod support;

use crewline_core::features::sync_s1::client::bridge::{self, Answer};
use crewline_core::features::sync_s1::client::settings::{Choice, CopyState};
use serde_json::{Map, Value, json};
use support::{Authority, Device};

const API_TOKEN: &str = "crw_the_persons_own_http_token_for_tests_0001";

fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn synced() -> (Authority, Device, String) {
    let a = Authority::start();
    let ravi = a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    let t = a.add_task(&web, "Draft the launch post");
    a.update_task(&t, json!({ "assignee_id": ravi, "deadline": "2027-02-01" }));
    a.add_task(&web, "Order stickers");
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    (a, d, ravi)
}

#[test]
fn bridge_reads_copy_offline_with_stamp_and_refuses_writes() {
    let (_a, d, ravi) = synced();
    let dir = d.dir.path();
    let id = d.worker.settings.instance_id.clone();
    // The last online contact checked this token (whoami) for Ravi.
    bridge::record_token_check(dir, &id, API_TOKEN, &ravi).unwrap();
    d.offline(true);
    let (_, meta) = d.copy();

    let Answer::Ok { text, json: v } = bridge::call_offline(dir, &id, Some(API_TOKEN), "list_projects", &Map::new())
    else {
        panic!("list_projects answers offline")
    };
    assert!(text.starts_with("Offline copy as of "), "{text}");
    assert_eq!(v["offline_copy_as_of"], json!(meta.synced_at));
    assert_eq!(v["results"][0]["key"], json!("WEB"));

    let Answer::Ok { json: v, .. } =
        bridge::call_offline(dir, &id, Some(API_TOKEN), "search_tasks", &args(json!({ "query": "stickers" })))
    else {
        panic!("search answers offline")
    };
    assert_eq!(v["results"][0]["title"], json!("Order stickers"));
    assert_eq!(v["offline_copy_as_of"], json!(meta.synced_at));

    let Answer::Ok { json: v, .. } =
        bridge::call_offline(dir, &id, Some(API_TOKEN), "get_task", &args(json!({ "task": "WEB-1" })))
    else {
        panic!("get_task answers offline")
    };
    assert_eq!(v["task"]["deadline"], json!("2027-02-01"));
    assert_eq!(v["history"].as_array().unwrap().len(), 2);
    assert_eq!(v["offline_copy_as_of"], json!(meta.synced_at));

    let Answer::Ok { json: v, .. } = bridge::call_offline(dir, &id, Some(API_TOKEN), "my_work", &Map::new()) else {
        panic!("my_work answers offline")
    };
    assert_eq!(v["results"].as_array().unwrap().len(), 1);

    for tool in
        ["create_task", "update_task", "add_comment", "delete_task", "move_tasks", "revert_batch", "anything_new"]
    {
        let ans = bridge::call_offline(dir, &id, Some(API_TOKEN), tool, &args(json!({ "title": "x" })));
        assert_eq!(
            ans,
            Answer::Refused(
                "Offline: Claude's changes need a connection to Northwind (kept on ravi.example.test).".into()
            ),
            "{tool}"
        );
    }
    // Nothing was written to the copy.
    assert_eq!(d.copy_count("SELECT count(*) FROM task"), 2);
}

#[test]
fn bridge_refuses_another_persons_token() {
    let (a, d, _) = synced();
    let id = d.worker.settings.instance_id.clone();
    bridge::record_token_check(d.dir.path(), &id, API_TOKEN, &a.owner_id).unwrap();
    let ans = bridge::call_offline(d.dir.path(), &id, Some(API_TOKEN), "list_projects", &Map::new());
    assert_eq!(ans, Answer::Refused("This token belongs to another person than this computer's offline copy.".into()));
}

#[test]
fn bridge_refuses_a_token_never_checked_online() {
    let (_a, d, ravi) = synced();
    let id = d.worker.settings.instance_id.clone();
    bridge::record_token_check(d.dir.path(), &id, API_TOKEN, &ravi).unwrap();
    let ans = bridge::call_offline(d.dir.path(), &id, Some("crw_another_token"), "list_projects", &Map::new());
    assert!(matches!(ans, Answer::Refused(ref m) if m.contains("has not been checked")), "{ans:?}");
    let ans = bridge::call_offline(d.dir.path(), &id, None, "list_projects", &Map::new());
    assert!(matches!(ans, Answer::Refused(ref m) if m.contains("CREWLINE_TOKEN")), "{ans:?}");
}

#[test]
fn bridge_asks_to_rebuild_on_schema_tag_mismatch() {
    let (_a, d, ravi) = synced();
    let id = d.worker.settings.instance_id.clone();
    bridge::record_token_check(d.dir.path(), &id, API_TOKEN, &ravi).unwrap();
    let c = rusqlite::Connection::open(d.paths().replica()).unwrap();
    c.execute("UPDATE replica_meta SET schema_tag = '1/1/1'", []).unwrap();
    drop(c);
    let ans = bridge::call_offline(d.dir.path(), &id, Some(API_TOKEN), "list_projects", &Map::new());
    assert_eq!(ans, Answer::Refused("Open Crewline to rebuild the offline copy.".into()));

    // The app says the same offline, and rebuilds at the next contact.
    let mut d = d;
    d.offline(true);
    let st = d.step();
    assert_eq!(st.state, CopyState::RebuildOffline);
    assert_eq!(st.message.as_deref(), Some("Connect once to rebuild your offline copy."));
    d.offline(false);
    assert_eq!(d.step().state, CopyState::Ready);
    assert_eq!(d.copy().1.schema_tag, crewline_core::features::sync_s1::client::replica::schema_tag(1));
}

#[test]
fn without_a_copy_every_call_cannot_reach_the_team() {
    let (_a, mut d, ravi) = synced();
    let id = d.worker.settings.instance_id.clone();
    bridge::record_token_check(d.dir.path(), &id, API_TOKEN, &ravi).unwrap();
    d.worker.turn_off();
    let ans = bridge::call_offline(d.dir.path(), &id, Some(API_TOKEN), "list_projects", &Map::new());
    assert_eq!(ans, Answer::Refused("Can't reach Northwind.".into()));
}
