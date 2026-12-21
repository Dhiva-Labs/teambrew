//! The ai slice's tools on top of the team and schedule slices, after the
//! merge (plan, 11.5 and 11.6):
//! - dependency pushes count toward the more-than-5 confirmation, and a
//!   bulk "move everything of a person in a project after a date by a week"
//!   asks first, then applies as one batch logged under the token's name
//!   with via mcp, and one revert_batch puts it all back;
//! - comments go through the team slice's service, so mentions notify;
//! - watching goes through the team slice's watchers.

#[path = "ai_helpers.rs"]
mod helpers;

use helpers::*;
use serde_json::{Value, json};
use teambrew_core::features::ai::tokens::Channel;
use teambrew_core::features::schedule::service as sched;
use teambrew_core::features::team::service::notify;
use teambrew_core::service::project;

fn dates(ws: &Ws, key: &str) -> (Option<String>, Option<String>) {
    let t = ws.svc.store().read(|c| teambrew_core::service::query::task(c, key)).unwrap();
    (t.planned_start, t.planned_end)
}

fn head(ws: &Ws) -> i64 {
    ws.svc.store().read(|c| Ok(c.query_row("SELECT max(seq) FROM activity_event", [], |r| r.get(0))?)).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bulk_move_counts_its_pushes_asks_first_and_applies_as_one_mcp_batch() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    ws.svc
        .command(&ws.owner, None, |w| project::update(w, &web, json!({"auto_schedule": true}).as_object().unwrap()))
        .unwrap();
    let ravi = person_with_role(&ws, "Ravi Kumar", "member");
    // Three of Ravi's tasks after 10 Jan, each with a task waiting for it
    // (nobody's), and one of his from before.
    let mut keys = Vec::new();
    for n in 0..3 {
        let day = 11 + 3 * n;
        let mine = task(
            &ws,
            &web,
            &format!("Ravi's task {n}"),
            json!({ "assignee_id": ravi, "planned_start": format!("2027-01-{day}"), "planned_end": format!("2027-01-{day}") }),
        );
        let next = task(
            &ws,
            &web,
            &format!("After Ravi's task {n}"),
            json!({ "planned_start": format!("2027-01-{}", day + 1), "planned_end": format!("2027-01-{}", day + 1) }),
        );
        ws.svc
            .command(&ws.owner, None, |w| {
                sched::add_dependency(
                    w,
                    &sched::NewDependency {
                        predecessor_id: mine.clone(),
                        successor_id: next.clone(),
                        lag_days: None,
                        kind: None,
                    },
                )
            })
            .unwrap();
        keys.push((mine, next));
    }
    task(
        &ws,
        &web,
        "Earlier",
        json!({ "assignee_id": ravi, "planned_start": "2027-01-05", "planned_end": "2027-01-06" }),
    );
    let all_keys: Vec<String> = (1..=7).map(|n| format!("WEB-{n}")).collect();
    let before: Vec<_> = all_keys.iter().map(|k| dates(&ws, k)).collect();

    let rw = token(&ws, "Claude on laptop", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;

    // Three tasks alone would apply at once; their three pushes make six.
    let start = head(&ws);
    let ask = json!({ "project": "WEB", "assignee": "Ravi Kumar", "starts_after": "2027-01-10", "shift_days": 7 });
    let p = c.ok("move_tasks", ask.clone()).await;
    assert_eq!(p["needs_confirmation"], true, "{p}");
    assert_eq!(p["tasks_changed"], 3, "{p}");
    assert_eq!(p["tasks_pushed_by_dependencies"], 3, "{p}");
    assert_eq!(head(&ws), start, "a preview writes nothing");
    let cid = p["confirm_id"].as_str().unwrap().to_string();

    let done = c.ok("move_tasks", json!({ "confirm_id": cid })).await;
    assert_eq!(done["tasks_changed"], 3, "{done}");
    assert_eq!(done["tasks_pushed_by_dependencies"], 3, "{done}");
    // Each of Ravi's tasks a week later, and the task after it pushed along.
    assert_eq!(dates(&ws, "WEB-1"), (Some("2027-01-18".into()), Some("2027-01-18".into())));
    let pushed = dates(&ws, "WEB-2");
    assert!(pushed.0.as_deref() > Some("2027-01-18"), "pushed past its predecessor: {pushed:?}");
    assert_eq!(dates(&ws, "WEB-7"), before[6], "before 10 Jan: not moved");

    // One batch, every event via mcp under the token's name.
    let rows: Vec<(String, String, Option<String>)> = ws
        .svc
        .store()
        .read(|c| {
            let mut st = c.prepare("SELECT batch_id, via, agent FROM activity_event WHERE seq > ?1")?;
            Ok(st
                .query_map([start], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .unwrap();
    assert_eq!(rows.len(), 6, "{rows:?}");
    assert!(rows.iter().all(|r| r.0 == rows[0].0), "one batch: {rows:?}");
    assert!(rows.iter().all(|r| r.1 == "mcp" && r.2.as_deref() == Some("Claude on laptop")), "{rows:?}");

    // One revert_batch puts all six back, as one new batch.
    let mark = head(&ws);
    let undo = done["undo"]["event_id"].as_str().unwrap().to_string();
    let u = c.ok("revert_batch", json!({ "event_id": undo })).await;
    // Undoing six tasks asks first too.
    let u = if u["needs_confirmation"] == true {
        c.ok("revert_batch", json!({ "confirm_id": u["confirm_id"] })).await
    } else {
        u
    };
    assert_eq!(u["done"], "Undid the batch", "{u}");
    let after: Vec<_> = all_keys.iter().map(|k| dates(&ws, k)).collect();
    assert_eq!(after, before);
    let batches: i64 = ws
        .svc
        .store()
        .read(|c| {
            Ok(c.query_row("SELECT count(DISTINCT batch_id) FROM activity_event WHERE seq > ?1", [mark], |r| r.get(0))?)
        })
        .unwrap();
    assert_eq!(batches, 1);
    let _ = keys;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claudes_comments_mention_and_notify_and_watching_is_the_team_slices() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    task(&ws, &web, "Homepage copy", json!({}));
    let ravi = person_with_role(&ws, "Ravi Kumar", "member");
    let rw = token(&ws, "Claude on laptop", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;

    let r = c
        .ok(
            "add_comment",
            json!({ "task": "WEB-1", "body": "@Ravi Kumar can you check the hero text? Thanks @nobody" }),
        )
        .await;
    assert!(r["done"].as_str().unwrap().starts_with("Commented on WEB-1"), "{r}");
    let (body, mentions): (String, String) = ws
        .svc
        .store()
        .read(|c| Ok(c.query_row("SELECT body, mentions FROM comment", [], |r| Ok((r.get(0)?, r.get(1)?)))?))
        .unwrap();
    assert!(body.starts_with(&format!("<@{ravi}> can you check")), "{body}");
    assert!(body.ends_with("Thanks @nobody"), "an unknown name stays as typed: {body}");
    let mentions: Value = serde_json::from_str(&mentions).unwrap();
    assert_eq!(mentions, json!([ravi]));
    // The team slice turns the mention into Ravi's notification.
    notify::process(ws.svc.store()).unwrap();
    let kinds: Vec<String> = ws
        .svc
        .store()
        .read(|c| {
            let mut st = c.prepare("SELECT kind FROM notification WHERE user_id = ?1")?;
            Ok(st.query_map([&ravi], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .unwrap();
    assert_eq!(kinds, vec!["mentioned".to_string()]);

    // Watching, for the token's person and for someone named.
    c.ok("watch_task", json!({ "task": "WEB-1" })).await;
    c.ok("watch_task", json!({ "task": "WEB-1", "person": "Ravi Kumar" })).await;
    let t = ws.svc.store().read(|c| teambrew_core::service::query::task(c, "WEB-1")).unwrap();
    let owner = ws.owner.user_id.clone().unwrap();
    let mut watchers: Vec<String> =
        t.watchers.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    watchers.sort();
    let mut want = vec![owner.clone(), ravi.clone()];
    want.sort();
    assert_eq!(watchers, want);
    c.ok("watch_task", json!({ "task": "WEB-1", "watch": false })).await;
    let t = ws.svc.store().read(|c| teambrew_core::service::query::task(c, "WEB-1")).unwrap();
    assert_eq!(t.watchers, json!([ravi]));
}
