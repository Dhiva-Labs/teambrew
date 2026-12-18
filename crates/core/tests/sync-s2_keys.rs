//! S2 "Done looks like" 2 (docs/dev/SYNC.md, 12.8 and 13.2): a task made
//! offline gets its key when it syncs, and the key never changes again.

mod common;
#[path = "sync-s2_support/mod.rs"]
mod support;

use crewline_core::clock;
use crewline_core::features::sync_s2::client::Submitted;
use serde_json::json;

#[test]
fn offline_create_gets_its_key_once() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    for i in 1..=56 {
        auth.task(&web, &format!("Task {i}"), json!({}));
    }
    let dev = support::device(&auth, &ravi, "Ravi's ThinkPad");
    dev.offline(true);

    let id = clock::new_id();
    let s = dev.submit("create_task", json!({"id": id, "project_id": web, "title": "Write the launch post"}));
    assert!(matches!(s, Submitted::Queued { .. }));
    // A subtask made offline points at it by id.
    let sub = clock::new_id();
    dev.submit("create_task", json!({"id": sub, "project_id": web, "title": "Pick the photos", "parent_id": id}));

    // Offline: no key, a provisional one, and no negative number anywhere.
    let t = dev.task(&id);
    assert_eq!(t["key"], serde_json::Value::Null);
    assert_eq!(t["number"], serde_json::Value::Null);
    let pk = t["provisional_key"].as_str().unwrap().to_string();
    assert_eq!(pk, format!("WEB-\u{2022}{}", &id[id.len() - 4..]));
    assert_eq!(dev.task(&sub)["parent_id"], json!(id));
    // The working copy never touched the authority's counter.
    let next: i64 = dev
        .copy
        .read(true, |c| Ok(c.query_row("SELECT next_task_number FROM project WHERE key = 'WEB'", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(next, 57);

    // It syncs: the authority gives it WEB-57, and the subtask WEB-58.
    dev.offline(false);
    let r = dev.sync();
    assert_eq!(r.applied, 2, "{r:?}");
    assert_eq!(auth.key(&id), "WEB-57");
    assert_eq!(auth.key(&sub), "WEB-58");
    assert_eq!(auth.row(&sub)["parent_id"], json!(id));
    let t = dev.task(&id);
    assert_eq!(t["key"], "WEB-57");
    assert_eq!(t["provisional_key"], serde_json::Value::Null);
    assert!(!dev.working_path().exists());

    // Later pulls, edits (online and offline) and a rebuild keep 57.
    auth.edit(&auth.owner, &id, json!({"title": "Write the launch post, v2"}));
    dev.submit("update_task", json!({"id": id, "patch": {"priority": "high"}}));
    assert_eq!(dev.task(&id)["key"], "WEB-57");
    dev.offline(true);
    dev.submit("update_task", json!({"id": id, "patch": {"description": "Draft by Friday"}}));
    assert_eq!(dev.task(&id)["key"], "WEB-57");
    // A pull while a command is pending rebuilds the working copy.
    auth.edit(&auth.owner, &id, json!({"progress": 10}));
    let changed = dev.pull.build().unwrap();
    assert!(changed);
    dev.copy.after_pull(changed).unwrap();
    assert_eq!(dev.task(&id)["key"], "WEB-57");
    dev.offline(false);
    dev.sync();
    assert_eq!(auth.key(&id), "WEB-57");
    assert_eq!(auth.row(&id)["description"], "Draft by Friday");
    assert_eq!(auth.row(&id)["progress"], 10);
    assert_eq!(auth.count("SELECT count(*) FROM task WHERE title LIKE 'Write the launch post%'"), 1);
}

#[test]
fn a_rebuild_replays_in_order_with_the_same_placeholders() {
    let auth = support::authority();
    let ravi = auth.add_person("Ravi");
    let web = auth.project("WEB", false);
    let dev = support::device(&auth, &ravi, "A");
    dev.offline(true);
    let ids: Vec<String> = (0..5).map(|_| clock::new_id()).collect();
    for (i, id) in ids.iter().enumerate() {
        dev.submit("create_task", json!({"id": id, "project_id": web, "title": format!("Offline {i}")}));
    }
    let before: Vec<String> =
        ids.iter().map(|id| dev.task(id)["provisional_key"].as_str().unwrap().to_string()).collect();
    let numbers = |dev: &support::Dev| -> Vec<i64> {
        ids.iter()
            .map(|id| {
                dev.copy
                    .read(true, |c| Ok(c.query_row("SELECT number FROM task WHERE id = ?1", [id], |r| r.get(0))?))
                    .unwrap()
            })
            .collect()
    };
    let n1 = numbers(&dev);
    assert_eq!(n1, vec![-1, -2, -3, -4, -5]);
    // Remove the working copy; recovery rebuilds it from the confirmed copy
    // and the outbox.
    std::fs::remove_file(dev.working_path()).unwrap();
    let dev2 = support::device_in(&auth, &ravi, "A", dev.dir, Some(&dev.identity.device_id));
    dev2.offline(true);
    assert_eq!(numbers(&dev2), n1);
    let after: Vec<String> =
        ids.iter().map(|id| dev2.task(id)["provisional_key"].as_str().unwrap().to_string()).collect();
    assert_eq!(before, after);
}
