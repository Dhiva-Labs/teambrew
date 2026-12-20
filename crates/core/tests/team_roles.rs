//! Team roles on a team server (docs/dev/PLAN-reports-roles.md, parts A and
//! C): each sensitive-action rule allowed and refused per role, "Ask the
//! lead" and its one-click approval, the reviewer's approval, nudges, the
//! manager's "My team", the follow-ups panel and the team calendar.

mod server_util;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server_util::*;

struct Team {
    s: Srv,
    owner: String,
    /// Leads WEB (a member with a lead row).
    lee: String,
    lee_id: String,
    /// An editor in WEB and OPS.
    eve: String,
    eve_id: String,
    /// A member with no row: an editor everywhere.
    ben_id: String,
    web: String,
    ops: String,
    task: String,
}

async fn team() -> Team {
    let s = server();
    let owner = s.owner().await;
    let web = s.project(&owner, "WEB").await;
    let ops = s.project(&owner, "OPS").await;
    let lee = s.join(&owner, "lee@example.com", "member", json!([{ "project_id": web, "role": "lead" }])).await;
    let eve = s
        .join(
            &owner,
            "eve@example.com",
            "member",
            json!([{ "project_id": web, "role": "editor" }, { "project_id": ops, "role": "editor" }]),
        )
        .await;
    let ben = s.join(&owner, "ben@example.com", "member", json!([])).await;
    let id = |v: Value| v["user"]["id"].as_str().unwrap().to_string();
    let (lee_id, eve_id, ben_id) = (id(s.me(&lee).await), id(s.me(&eve).await), id(s.me(&ben).await));
    let t = s.post(&format!("/api/projects/{web}/tasks"), Some(&owner), json!({ "title": "Wireframes" })).await;
    assert_eq!(t.status, StatusCode::OK, "{:?}", t.body);
    let task = t.body["id"].as_str().unwrap().to_string();
    Team { s, owner, lee, lee_id, eve, eve_id, ben_id, web, ops, task }
}

async fn patch(s: &Srv, cookie: &str, path: &str, body: Value) -> Reply {
    s.call(Method::PATCH, path, Some(cookie), Some(body)).await
}

fn kinds(s: &Srv, uid: &str) -> Vec<String> {
    let c = s.db();
    let mut st = c.prepare("SELECT kind FROM notification WHERE user_id = ?1 ORDER BY created_at, kind").unwrap();
    st.query_map([uid], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn members_are_set_by_the_lead_only() {
    let t = team().await;
    let s = &t.s;
    let r = s.get(&format!("/api/team/projects/{}/members", t.web), Some(&t.eve)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["can_edit"], false);
    let roles: Vec<(String, String)> = r.body["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["name"].as_str().unwrap().to_string(), m["role"].as_str().unwrap().to_string()))
        .collect();
    assert!(roles.contains(&("lee".into(), "lead".into())), "{roles:?}");
    assert!(roles.contains(&("eve".into(), "editor".into())), "{roles:?}");
    // An editor can't change members; the lead can.
    let path = format!("/api/team/projects/{}/members/{}", t.web, t.ben_id);
    let r = s.call(Method::PUT, &path, Some(&t.eve), Some(json!({ "role": "viewer" }))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = s.call(Method::PUT, &path, Some(&t.lee), Some(json!({ "role": "viewer" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert!(r.body["members"].as_array().unwrap().iter().any(|m| m["user_id"] == t.ben_id && m["role"] == "viewer"));
    let r = s.call(Method::PUT, &path, Some(&t.lee), Some(json!({ "role": "boss" }))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    // Logged as membership events by the lead.
    let n: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM activity_event WHERE entity_type = 'membership' AND actor_id = ?1
               AND changes LIKE '%viewer%'",
            [&t.lee_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_editor_is_refused_a_reassignment_and_asks_the_lead() {
    let t = team().await;
    let s = &t.s;
    let task = format!("/api/tasks/{}", t.task);
    // An editor may take an unassigned task, and let it go again.
    assert_eq!(patch(s, &t.eve, &task, json!({ "assignee_id": t.eve_id })).await.status, StatusCode::OK);
    assert_eq!(patch(s, &t.eve, &task, json!({ "assignee_id": null })).await.status, StatusCode::OK);
    // Giving it to someone else is the lead's.
    let r = patch(s, &t.eve, &task, json!({ "assignee_id": t.ben_id })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    assert_eq!(r.body["error"], "Only the project lead can assign or reassign other people's tasks.");
    // So she asks the lead, who is notified.
    let _ = s.get("/api/notifications", Some(&t.lee)).await;
    let r = s
        .post(
            "/api/team/requests",
            Some(&t.eve),
            json!({ "kind": "assign", "task": t.task, "payload": { "assignee_id": t.ben_id }, "note": "Ben knows the CMS" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let req = r.body["id"].as_str().unwrap().to_string();
    // Asking twice is refused.
    let again = s
        .post(
            "/api/team/requests",
            Some(&t.eve),
            json!({ "kind": "assign", "task": t.task, "payload": { "assignee_id": t.ben_id } }),
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{:?}", again.body);
    let list = s.get("/api/notifications", Some(&t.lee)).await;
    assert!(list.body.as_array().unwrap().iter().any(|n| n["kind"] == "request"), "{:?}", list.body);
    let reqs = s.get("/api/team/requests", Some(&t.lee)).await;
    assert_eq!(reqs.body["to_decide"].as_array().unwrap().len(), 1, "{:?}", reqs.body);
    assert_eq!(reqs.body["to_decide"][0]["summary"], "Assign to ben");
    // The editor can't approve her own request; the lead approves in one click.
    let r = s.post(&format!("/api/team/requests/{req}/decide"), Some(&t.eve), json!({ "approve": true })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = s.post(&format!("/api/team/requests/{req}/decide"), Some(&t.lee), json!({ "approve": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let got = s.get(&task, Some(&t.eve)).await;
    assert_eq!(got.body["assignee_id"], t.ben_id);
    // One batch, as the lead: the change and the request's approval. History
    // shows both people (the request names who asked).
    let c = s.db();
    let (actor, batch): (String, String) = c
        .query_row(
            "SELECT actor_id, batch_id FROM activity_event WHERE entity_type = 'task' AND entity_id = ?1
              ORDER BY seq DESC LIMIT 1",
            [&t.task],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(actor, t.lee_id);
    let in_batch: i64 = c
        .query_row(
            "SELECT count(*) FROM activity_event WHERE batch_id = ?1 AND entity_type = 'access_request'",
            [&batch],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(in_batch, 1);
    let history = s.get(&format!("/api/team/tasks/{}/requests", t.task), Some(&t.eve)).await;
    assert_eq!(history.body[0]["requested_by_name"], "eve");
    assert_eq!(history.body[0]["decided_by_name"], "lee");
    assert_eq!(history.body[0]["status"], "approved");
    // A decided request can't be decided again, and the asker hears back.
    let r = s.post(&format!("/api/team/requests/{req}/decide"), Some(&t.lee), json!({ "approve": false })).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{:?}", r.body);
    let _ = s.get("/api/notifications/count", Some(&t.eve)).await;
    assert!(kinds(s, &t.eve_id).contains(&"request_decided".to_string()));
    // The lead reassigns directly; an admin-set permission lets editors too.
    assert_eq!(patch(s, &t.lee, &task, json!({ "assignee_id": t.eve_id })).await.status, StatusCode::OK);
    let r = patch(s, &t.owner, "/api/team/permissions", json!({ "assign": ["editor", "lead", "admin"] })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(patch(s, &t.eve, &task, json!({ "assignee_id": t.ben_id })).await.status, StatusCode::OK);
    // Only owners and admins change permissions.
    let r = patch(s, &t.lee, "/api/team/permissions", json!({ "assign": null })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_needs_the_lead_of_both_projects() {
    let t = team().await;
    let s = &t.s;
    let mv = format!("/api/tasks/{}/move", t.task);
    let r = s.post(&mv, Some(&t.eve), json!({ "project_id": t.ops })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    assert_eq!(r.body["error"], "Only the lead of both projects can move a task between them.");
    // Lee leads WEB but only edits OPS: still refused.
    let path = format!("/api/admin/users/{}/projects/{}", t.lee_id, t.ops);
    assert_eq!(
        s.call(Method::PUT, &path, Some(&t.owner), Some(json!({ "role": "editor" }))).await.status,
        StatusCode::OK
    );
    let r = s.post(&mv, Some(&t.lee), json!({ "project_id": t.ops })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    assert_eq!(
        s.call(Method::PUT, &path, Some(&t.owner), Some(json!({ "role": "lead" }))).await.status,
        StatusCode::OK
    );
    let r = s.post(&mv, Some(&t.lee), json!({ "project_id": t.ops })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn baselines_and_shifts_are_the_leads() {
    let t = team().await;
    let s = &t.s;
    let path = format!("/api/schedule/projects/{}/baselines", t.web);
    let r = s.post(&path, Some(&t.eve), json!({ "name": "Plan" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = s.post(&format!("/api/schedule/projects/{}/shift", t.web), Some(&t.eve), json!({ "days": 2 })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = s.post(&path, Some(&t.lee), json!({ "name": "Plan" })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let b = r.body["id"].as_str().unwrap().to_string();
    let r = s.call(Method::DELETE, &format!("/api/schedule/baselines/{b}"), Some(&t.eve), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    // Deleting the project: the owners' and admins', not the lead's.
    let r = s.call(Method::DELETE, &format!("/api/projects/{}", t.web), Some(&t.lee), None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    // Exports of the whole workspace and imports: admins only.
    let r = s.get("/api/calendar/export/workspace.json", Some(&t.lee)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_review_gates_done_when_the_project_requires_it() {
    let t = team().await;
    let s = &t.s;
    let task = format!("/api/tasks/{}", t.task);
    assert_eq!(
        patch(s, &t.lee, &format!("/api/projects/{}", t.web), json!({ "require_review": true })).await.status,
        StatusCode::OK
    );
    // No reviewer: the editor can't finish it.
    let r = patch(s, &t.eve, &task, json!({ "status": "done" })).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{:?}", r.body);
    assert_eq!(
        patch(s, &t.eve, &task, json!({ "reviewer_id": t.lee_id, "assignee_id": t.eve_id })).await.status,
        StatusCode::OK
    );
    let r = patch(s, &t.eve, &task, json!({ "status": "done" })).await;
    assert!(r.error().contains("reviewer's approval"), "{:?}", r.body);
    let _ = s.get("/api/notifications", Some(&t.lee)).await;
    assert_eq!(patch(s, &t.eve, &task, json!({ "review_state": "ready" })).await.status, StatusCode::OK);
    let _ = s.get("/api/notifications", Some(&t.lee)).await;
    assert!(kinds(s, &t.lee_id).contains(&"review_requested".to_string()));
    // Only the reviewer (or the lead) approves.
    let r = patch(s, &t.eve, &task, json!({ "review_state": "approved" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    assert_eq!(patch(s, &t.lee, &task, json!({ "review_state": "approved" })).await.status, StatusCode::OK);
    let r = patch(s, &t.eve, &task, json!({ "status": "done" })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["review_state"], "approved");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lead_nudges_and_follows_up() {
    let t = team().await;
    let s = &t.s;
    let task = format!("/api/tasks/{}", t.task);
    assert_eq!(
        patch(s, &t.lee, &task, json!({ "assignee_id": t.eve_id, "deadline": "2026-01-05" })).await.status,
        StatusCode::OK
    );
    let _ = s.get("/api/notifications", Some(&t.eve)).await;
    // An editor can't nudge; the lead can, and it is logged.
    let nudge = format!("/api/team/tasks/{}/nudge", t.task);
    let r = s.post(&nudge, Some(&t.eve), json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = s.post(&nudge, Some(&t.lee), json!({ "note": "Any news?" })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = s.post(&nudge, Some(&t.lee), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let _ = s.get("/api/notifications", Some(&t.eve)).await;
    let nudges = kinds(s, &t.eve_id).into_iter().filter(|k| k == "nudged").count();
    assert_eq!(nudges, 2, "each nudge notifies");
    let logged: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM activity_event WHERE entity_type = 'follow_up' AND actor_id = ?1 AND project_id = ?2",
            [&t.lee_id, &t.web],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(logged, 2);
    // The follow-ups panel: overdue, owned by eve, with the last nudge.
    let f = s.get("/api/team/follow-ups", Some(&t.lee)).await;
    assert_eq!(f.status, StatusCode::OK, "{:?}", f.body);
    let row = f.body.as_array().unwrap().iter().find(|r| r["task_id"] == t.task).cloned().unwrap();
    assert_eq!(row["group"], "overdue");
    assert_eq!(row["assignee_name"], "eve");
    assert!(row["days_late"].as_i64().unwrap() > 300);
    assert_eq!(row["last_nudged_by"], "lee");
    // Blocked goes first, and tells the lead.
    let t2 = s.post(&format!("/api/projects/{}/tasks", t.web), Some(&t.lee), json!({ "title": "Copy" })).await;
    let t2 = t2.body["id"].as_str().unwrap().to_string();
    let r = patch(s, &t.eve, &format!("/api/tasks/{t2}"), json!({ "blocked_reason": "Waiting on the client" })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let f = s.get("/api/team/follow-ups", Some(&t.lee)).await;
    assert_eq!(f.body[0]["task_id"], t2);
    assert_eq!(f.body[0]["group"], "blocked");
    let _ = s.get("/api/notifications", Some(&t.lee)).await;
    assert!(kinds(s, &t.lee_id).contains(&"blocked".to_string()));
    // An editor who leads nothing follows nobody.
    let f = s.get("/api/team/follow-ups", Some(&t.eve)).await;
    assert_eq!(f.body.as_array().unwrap().len(), 0, "{:?}", f.body);
    // The overdue reminder tells the lead as well as the assignee.
    let svc = s.app.service().unwrap();
    let day = chrono::NaiveDate::from_ymd_opt(2026, 1, 9).unwrap();
    crewline_core::features::team::service::notify::reminders(svc.store(), day).unwrap();
    assert!(kinds(s, &t.eve_id).contains(&"overdue".to_string()));
    assert!(kinds(s, &t.lee_id).contains(&"team_overdue".to_string()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_manager_sees_their_reports() {
    let t = team().await;
    let s = &t.s;
    // Admins place people; a member can't for someone who signs in.
    let path = format!("/api/people/{}", t.ben_id);
    let r = patch(s, &t.eve, &path, json!({ "manager_id": t.eve_id })).await;
    assert!(r.status.is_client_error(), "{:?}", r.body);
    let r = patch(s, &t.owner, &path, json!({ "manager_id": t.eve_id, "job_title": "Developer", "team": "Web" })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["job_title"], "Developer");
    // No loops.
    let r = patch(s, &t.owner, &format!("/api/people/{}", t.eve_id), json!({ "manager_id": t.ben_id })).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    // Ben's overdue task in OPS shows on Eve's My team and follow-ups.
    let tk = s
        .post(
            &format!("/api/projects/{}/tasks", t.ops),
            Some(&t.owner),
            json!({ "title": "Server", "assignee_id": t.ben_id, "deadline": "2026-02-01" }),
        )
        .await;
    assert_eq!(tk.status, StatusCode::OK, "{:?}", tk.body);
    let mt = s.get("/api/team/my-team", Some(&t.eve)).await;
    assert_eq!(mt.status, StatusCode::OK, "{:?}", mt.body);
    assert_eq!(mt.body["reports"], 1);
    let ben = mt.body["people"].as_array().unwrap().iter().find(|p| p["id"] == t.ben_id).cloned().unwrap();
    assert_eq!(ben["direct"], true);
    assert_eq!(ben["overdue"], 1);
    let f = s.get("/api/team/follow-ups", Some(&t.eve)).await;
    assert!(f.body.as_array().unwrap().iter().any(|r| r["assignee_id"] == t.ben_id));
    // Eve may nudge her report; Lee (who neither leads OPS nor manages Ben) can't.
    let tid = tk.body["id"].as_str().unwrap();
    assert_eq!(s.post(&format!("/api/team/tasks/{tid}/nudge"), Some(&t.eve), json!({})).await.status, StatusCode::OK);
    assert_eq!(
        s.post(&format!("/api/team/tasks/{tid}/nudge"), Some(&t.lee), json!({})).await.status,
        StatusCode::FORBIDDEN
    );
    // Lee's team is WEB's people; Ben is not in it.
    let mt = s.get("/api/team/my-team", Some(&t.lee)).await;
    assert!(mt.body["people"].as_array().unwrap().iter().all(|p| p["id"] != t.ben_id), "{:?}", mt.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_team_calendar_shows_the_leads_people_and_drop_to_assign_follows_the_rules() {
    let t = team().await;
    let s = &t.s;
    let mk = |title: &str, who: Option<&str>| {
        let mut b = json!({ "title": title, "planned_start": "2026-12-14", "planned_end": "2026-12-16" });
        if let Some(w) = who {
            b["assignee_id"] = json!(w);
        }
        b
    };
    let a = s.post(&format!("/api/projects/{}/tasks", t.web), Some(&t.owner), mk("WEB work", Some(&t.eve_id))).await;
    let o = s.post(&format!("/api/projects/{}/tasks", t.ops), Some(&t.owner), mk("OPS work", Some(&t.ben_id))).await;
    assert_eq!((a.status, o.status), (StatusCode::OK, StatusCode::OK));
    let cal = s.get("/api/team/calendar?from=2026-12-01&to=2026-12-31", Some(&t.lee)).await;
    assert_eq!(cal.status, StatusCode::OK, "{:?}", cal.body);
    let titles: Vec<&str> =
        cal.body["tasks"].as_array().unwrap().iter().map(|t| t["title"].as_str().unwrap()).collect();
    assert_eq!(titles, vec!["WEB work"], "the lead's team only");
    assert!(cal.body["team"].as_array().unwrap().iter().any(|p| *p == json!(t.eve_id)));
    assert!(cal.body["unassigned"].as_array().unwrap().iter().any(|u| u["id"] == json!(t.task)));
    let all = s.get("/api/team/calendar?from=2026-12-01&to=2026-12-31&filter=all", Some(&t.lee)).await;
    assert_eq!(all.body["tasks"].as_array().unwrap().len(), 2);
    // Dropping an unassigned WEB task on Eve: fine for the lead.
    assert_eq!(
        patch(s, &t.lee, &format!("/api/tasks/{}", t.task), json!({ "assignee_id": t.eve_id })).await.status,
        StatusCode::OK
    );
    // Dropping OPS's task on Eve: Lee doesn't lead OPS, so it is refused.
    let oid = o.body["id"].as_str().unwrap();
    let r = patch(s, &t.lee, &format!("/api/tasks/{oid}"), json!({ "assignee_id": t.eve_id })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    // Dragging to another day moves the dates.
    let aid = a.body["id"].as_str().unwrap();
    let r = s
        .post(
            &format!("/api/schedule/tasks/{aid}/dates"),
            Some(&t.lee),
            json!({ "planned_start": "2026-12-15", "planned_end": "2026-12-17" }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_editor_cannot_unassign_or_revert_someone_elses_assignment() {
    let t = team().await;
    let s = &t.s;
    let task = format!("/api/tasks/{}", t.task);
    assert_eq!(patch(s, &t.lee, &task, json!({ "assignee_id": t.lee_id })).await.status, StatusCode::OK);
    let r = patch(s, &t.eve, &task, json!({ "assignee_id": null })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    // Undoing the lead's assignment is the lead's too.
    let event: String = s
        .db()
        .query_row(
            "SELECT id FROM activity_event WHERE entity_id = ?1 AND changes LIKE '%assignee_id%' ORDER BY seq DESC LIMIT 1",
            [&t.task],
            |r| r.get(0),
        )
        .unwrap();
    let r =
        s.post(&format!("/api/events/{event}/revert"), Some(&t.eve), json!({ "batch": false, "confirm": true })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r =
        s.post(&format!("/api/events/{event}/revert"), Some(&t.lee), json!({ "batch": false, "confirm": true })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // Everyone's Workload and Reports: not for an editor who leads nothing.
    let r = s.get("/api/schedule/workload", Some(&t.eve)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    assert_eq!(s.get("/api/schedule/workload", Some(&t.lee)).await.status, StatusCode::OK);
}

/// Reports, the year-end report and Workload show a lead the projects they
/// lead and a manager their people (plan, A.5); owners see everyone; the
/// team and manager filters narrow the report.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reports_show_a_lead_their_projects_and_a_manager_their_people() {
    let t = team().await;
    let s = &t.s;
    let r = patch(s, &t.owner, &format!("/api/people/{}", t.ben_id), json!({ "manager_id": t.eve_id, "team": "Ops" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // Finished today: one in WEB (nobody's), one in OPS for Ben, one in OPS for the owner.
    let owner_id = s.me(&t.owner).await["user"]["id"].as_str().unwrap().to_string();
    for (project, title, who) in [
        (&t.web, "Web done", None),
        (&t.ops, "Ben done", Some(t.ben_id.as_str())),
        (&t.ops, "Owner done", Some(owner_id.as_str())),
    ] {
        let tk = s
            .post(
                &format!("/api/projects/{project}/tasks"),
                Some(&t.owner),
                json!({ "title": title, "assignee_id": who }),
            )
            .await;
        assert_eq!(tk.status, StatusCode::OK, "{:?}", tk.body);
        let id = tk.body["id"].as_str().unwrap();
        let r =
            s.call(Method::PATCH, &format!("/api/tasks/{id}"), Some(&t.owner), Some(json!({ "status": "done" }))).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    }
    let today = chrono::Utc::now().date_naive();
    let (from, to) = (today - chrono::Duration::days(3), today + chrono::Duration::days(3));
    let titles = |v: &Value| -> Vec<String> {
        let mut out: Vec<String> =
            v["tasks"].as_array().unwrap().iter().map(|x| x["title"].as_str().unwrap().to_string()).collect();
        out.sort();
        out
    };
    let done = format!("/api/calendar/report?from={from}&to={to}");
    let delivered = format!("/api/calendar/report/delivered?from={from}&to={to}");
    // The owner sees all three.
    let r = s.get(&delivered, Some(&t.owner)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(titles(&r.body), ["Ben done", "Owner done", "Web done"]);
    assert_eq!(r.body["everyone"], true);
    // Lee leads WEB: WEB's task only, in totals too.
    for path in [&done, &delivered] {
        let r = s.get(path, Some(&t.lee)).await;
        assert_eq!(r.status, StatusCode::OK, "{path} {:?}", r.body);
        assert_eq!(titles(&r.body), ["Web done"], "{path}");
        assert_eq!(r.body["totals"]["done"], 1, "{path}");
    }
    // Eve manages Ben: Ben's task only.
    for path in [&done, &delivered] {
        let r = s.get(path, Some(&t.eve)).await;
        assert_eq!(r.status, StatusCode::OK, "{path} {:?}", r.body);
        assert_eq!(titles(&r.body), ["Ben done"], "{path}");
    }
    let r = s.get(&delivered, Some(&t.eve)).await;
    assert_eq!(r.body["everyone"], false);
    assert!(r.body["slippage"].as_array().unwrap().is_empty(), "no project figures for a project she does not lead");
    // The CSV follows the same rule.
    let r = s.get(&format!("/api/calendar/report/delivered.csv?from={from}&to={to}"), Some(&t.lee)).await;
    assert_eq!(r.status, StatusCode::OK);
    // Ben neither leads nor manages: refused.
    let ben = s.join(&t.owner, "ben2@example.com", "member", json!([])).await;
    assert_eq!(s.get(&delivered, Some(&ben)).await.status, StatusCode::FORBIDDEN);
    // The team and manager filters.
    let r = s.get(&format!("{delivered}&team=ops"), Some(&t.owner)).await;
    assert_eq!(titles(&r.body), ["Ben done"]);
    assert_eq!(r.body["team"], "ops");
    let r = s.get(&format!("{delivered}&manager={}", t.eve_id), Some(&t.owner)).await;
    assert_eq!(titles(&r.body), ["Ben done"]);
    assert_eq!(r.body["manager"], "Reports to eve");
    // Workload: Eve sees herself and Ben, not the owner or Lee.
    let w = s.get("/api/schedule/workload", Some(&t.eve)).await;
    assert_eq!(w.status, StatusCode::OK, "{:?}", w.body);
    let ids: Vec<&str> = w.body["people"].as_array().unwrap().iter().filter_map(|p| p["id"].as_str()).collect();
    assert!(ids.contains(&t.ben_id.as_str()), "{ids:?}");
    assert!(!ids.contains(&owner_id.as_str()) && !ids.contains(&t.lee_id.as_str()), "{ids:?}");
}
