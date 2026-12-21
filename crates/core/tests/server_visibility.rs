//! What a lead or manager can see (docs/dev/PLAN-reports-roles.md, part D),
//! on a team server: each scope (their own work, the projects they lead,
//! the people who report to them, both, the whole workspace) and each
//! switch (Reports & charts, Workload, Audit log, Exports), that only owners
//! and admins set it and nobody widens their own, and that the project
//! header's lead is the one its Members show.

mod server_util;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use server_util::*;

struct World {
    s: Srv,
    owner: String,
    owner_id: String,
    /// Leads OPS and manages Ben: lead and manager both.
    mia: String,
    mia_id: String,
    /// Leads WEB.
    lee: String,
    lee_id: String,
    ben_id: String,
    web: String,
    ops: String,
    doc: String,
}

fn id(v: &Value) -> String {
    v["user"]["id"].as_str().unwrap().to_string()
}

async fn world() -> World {
    let s = server();
    let owner = s.owner().await;
    let web = s.project(&owner, "WEB").await;
    let ops = s.project(&owner, "OPS").await;
    let doc = s.project(&owner, "DOC").await;
    let lee = s.join(&owner, "lee@example.com", "member", json!([{ "project_id": web, "role": "lead" }])).await;
    let mia = s.join(&owner, "mia@example.com", "member", json!([{ "project_id": ops, "role": "lead" }])).await;
    let ben = s.join(&owner, "ben@example.com", "member", json!([])).await;
    let (owner_id, lee_id, mia_id, ben_id) =
        (id(&s.me(&owner).await), id(&s.me(&lee).await), id(&s.me(&mia).await), id(&s.me(&ben).await));
    let r = s
        .call(Method::PATCH, &format!("/api/people/{ben_id}"), Some(&owner), Some(json!({ "manager_id": mia_id })))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // Finished today, one each: WEB's (nobody's), OPS's (the owner's), and
    // in DOC, which nobody leads, Ben's, Mia's, Lee's and the owner's.
    for (project, title, who) in [
        (&web, "Web done", None),
        (&ops, "Ops done", Some(owner_id.as_str())),
        (&doc, "Ben done", Some(ben_id.as_str())),
        (&doc, "Mia own", Some(mia_id.as_str())),
        (&doc, "Lee own", Some(lee_id.as_str())),
        (&doc, "Owner doc", Some(owner_id.as_str())),
    ] {
        let t = s
            .post(
                &format!("/api/projects/{project}/tasks"),
                Some(&owner),
                json!({ "title": title, "assignee_id": who }),
            )
            .await;
        assert_eq!(t.status, StatusCode::OK, "{:?}", t.body);
        let tid = t.body["id"].as_str().unwrap();
        let r =
            s.call(Method::PATCH, &format!("/api/tasks/{tid}"), Some(&owner), Some(json!({ "status": "done" }))).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    }
    // Mia makes one change of her own in DOC, for the audit log.
    let r = s.post(&format!("/api/projects/{doc}/tasks"), Some(&mia), json!({ "title": "Mia's note" })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    World { s, owner, owner_id, mia, mia_id, lee, lee_id, ben_id, web, ops, doc }
}

fn vis(scope: &str, reports: bool, workload: bool, audit: bool, exports: bool) -> Value {
    json!({ "scope": scope, "reports": reports, "workload": workload, "audit": audit, "exports": exports })
}

async fn set(w: &World, who: &str, cookie: &str, v: Value) -> Reply {
    w.s.call(Method::PATCH, &format!("/api/people/{who}"), Some(cookie), Some(json!({ "visibility": v }))).await
}

fn period() -> String {
    let today = chrono::Utc::now().date_naive();
    format!("from={}&to={}", today - chrono::Duration::days(3), today + chrono::Duration::days(3))
}

fn titles(v: &Value) -> Vec<String> {
    let mut out: Vec<String> =
        v["tasks"].as_array().unwrap().iter().map(|x| x["title"].as_str().unwrap().to_string()).collect();
    out.sort();
    out
}

async fn report(w: &World, cookie: &str) -> Vec<String> {
    let r = w.s.get(&format!("/api/calendar/report/delivered?{}", period()), Some(cookie)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let done = w.s.get(&format!("/api/calendar/report?{}", period()), Some(cookie)).await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(titles(&done.body), titles(&r.body), "the Done report and What we delivered agree");
    titles(&r.body)
}

async fn workload(w: &World, cookie: &str) -> Vec<String> {
    let r = w.s.get("/api/schedule/workload", Some(cookie)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let mut ids: Vec<String> =
        r.body["people"].as_array().unwrap().iter().filter_map(|p| p["id"].as_str().map(str::to_string)).collect();
    ids.sort();
    ids
}

/// The audit log as `cookie` reads it: (project id, actor id) of each event.
async fn audit(w: &World, cookie: &str) -> Vec<(Option<String>, Option<String>)> {
    let r = w.s.get("/api/events?limit=500", Some(cookie)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    r.body
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["project_id"].as_str().map(str::to_string), e["actor_id"].as_str().map(str::to_string)))
        .collect()
}

fn sorted(mut v: Vec<&str>) -> Vec<String> {
    v.sort();
    v.into_iter().map(str::to_string).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_scope_decides_what_reports_and_workload_count() {
    let w = world().await;
    // The workspace default, for someone who leads and manages: both.
    assert_eq!(report(&w, &w.mia).await, sorted(vec!["Ben done", "Mia own", "Ops done"]));
    for (scope, want) in [
        ("own", vec!["Mia own"]),
        ("led", vec!["Mia own", "Ops done"]),
        ("reports", vec!["Ben done", "Mia own"]),
        ("both", vec!["Ben done", "Mia own", "Ops done"]),
        ("all", vec!["Ben done", "Lee own", "Mia own", "Ops done", "Owner doc", "Web done"]),
    ] {
        let r = set(&w, &w.mia_id, &w.owner, vis(scope, true, true, true, true)).await;
        assert_eq!(r.status, StatusCode::OK, "{scope} {:?}", r.body);
        assert_eq!(report(&w, &w.mia).await, sorted(want), "{scope}");
    }
    // Workload: "led" shows the people with work in OPS (the owner) and
    // herself; "reports" shows Ben and herself; "own" herself only.
    for (scope, want) in [
        ("own", vec![w.mia_id.as_str()]),
        ("led", vec![w.mia_id.as_str(), w.owner_id.as_str()]),
        ("reports", vec![w.mia_id.as_str(), w.ben_id.as_str()]),
    ] {
        set(&w, &w.mia_id, &w.owner, vis(scope, true, true, true, true)).await;
        let mut want: Vec<String> = want.into_iter().map(str::to_string).collect();
        want.sort();
        assert_eq!(workload(&w, &w.mia).await, want, "{scope}");
    }
    set(&w, &w.mia_id, &w.owner, vis("all", true, true, true, true)).await;
    let everyone = workload(&w, &w.mia).await;
    assert!(everyone.contains(&w.lee_id) && everyone.contains(&w.owner_id), "{everyone:?}");

    // Lee is a lead only; manager-only for Lee is just their own work.
    assert_eq!(report(&w, &w.lee).await, sorted(vec!["Lee own", "Web done"]));
    set(&w, &w.lee_id, &w.owner, vis("reports", true, true, true, true)).await;
    assert_eq!(report(&w, &w.lee).await, sorted(vec!["Lee own"]));

    // "Their own work only" opens Reports for someone the workspace default
    // refuses (Ben neither leads nor manages).
    let ben = w.s.signin("ben@example.com", PASSWORD).await.cookie().unwrap();
    let path = format!("/api/calendar/report/delivered?{}", period());
    assert_eq!(w.s.get(&path, Some(&ben)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(w.s.get("/api/schedule/workload", Some(&ben)).await.status, StatusCode::FORBIDDEN);
    set(&w, &w.ben_id, &w.owner, vis("own", true, true, true, true)).await;
    assert_eq!(report(&w, &ben).await, sorted(vec!["Ben done"]));
    assert_eq!(workload(&w, &ben).await, vec![w.ben_id.clone()]);

    // Back to the workspace default.
    let r = set(&w, &w.mia_id, &w.owner, Value::Null).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(report(&w, &w.mia).await, sorted(vec!["Ben done", "Mia own", "Ops done"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn each_switch_narrows_its_own_area() {
    let w = world().await;
    // Reports off: the whole workspace in Workload, her own work in Reports.
    set(&w, &w.mia_id, &w.owner, vis("all", false, true, true, true)).await;
    assert_eq!(report(&w, &w.mia).await, sorted(vec!["Mia own"]));
    assert!(workload(&w, &w.mia).await.contains(&w.lee_id));
    // Workload off: herself only there, the whole workspace in Reports.
    set(&w, &w.mia_id, &w.owner, vis("all", true, false, true, true)).await;
    assert_eq!(report(&w, &w.mia).await.len(), 6);
    assert_eq!(workload(&w, &w.mia).await, vec![w.mia_id.clone()]);

    // Audit on, projects she leads: OPS's events and her own, nothing else.
    set(&w, &w.mia_id, &w.owner, vis("led", true, true, true, true)).await;
    let log = audit(&w, &w.mia).await;
    assert!(!log.is_empty());
    assert!(
        log.iter().all(|(p, a)| p.as_deref() == Some(w.ops.as_str()) || a.as_deref() == Some(w.mia_id.as_str())),
        "{log:?}"
    );
    assert!(log.iter().any(|(p, a)| p.as_deref() == Some(w.ops.as_str()) && a.as_deref() == Some(w.owner_id.as_str())));
    assert!(!log.iter().any(|(p, _)| p.as_deref() == Some(w.web.as_str())));
    // The timeline counts the same events.
    let days = w.s.get("/api/events/days", Some(&w.mia)).await;
    assert_eq!(days.status, StatusCode::OK, "{:?}", days.body);
    let counted: i64 = days.body.as_array().unwrap().iter().map(|d| d["events"].as_i64().unwrap_or(0)).sum();
    assert_eq!(counted as usize, log.len(), "{:?}", days.body);
    // Audit off: only what she did herself.
    set(&w, &w.mia_id, &w.owner, vis("led", true, true, false, true)).await;
    let log = audit(&w, &w.mia).await;
    assert!(!log.is_empty());
    assert!(log.iter().all(|(_, a)| a.as_deref() == Some(w.mia_id.as_str())), "{log:?}");
    // The workspace default shows a member the whole log (today's rule).
    set(&w, &w.mia_id, &w.owner, Value::Null).await;
    assert!(audit(&w, &w.mia).await.iter().any(|(p, _)| p.as_deref() == Some(w.web.as_str())));

    // Exports off: every download and Drive save is refused; the pages open.
    set(&w, &w.mia_id, &w.owner, vis("both", true, true, true, false)).await;
    let q = period();
    for path in [
        format!("/api/calendar/report.csv?{q}"),
        format!("/api/calendar/report/delivered.csv?{q}"),
        format!("/api/calendar/report/delivered.html?{q}"),
        "/api/calendar/export/tasks.csv".to_string(),
        "/api/events/export".to_string(),
    ] {
        let r = w.s.get(&path, Some(&w.mia)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
        assert!(r.error().contains("exports"), "{path}: {}", r.error());
    }
    let today = chrono::Utc::now().date_naive().to_string();
    let r =
        w.s.post("/api/calendar/drive/save", Some(&w.mia), json!({ "what": "done_csv", "from": today, "to": today }))
            .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    assert_eq!(report(&w, &w.mia).await, sorted(vec!["Ben done", "Mia own", "Ops done"]));
    // Exports on: the CSV counts what her Reports count, no more.
    set(&w, &w.mia_id, &w.owner, vis("led", true, true, true, true)).await;
    let r = w.s.get(&format!("/api/calendar/report/delivered.csv?{q}"), Some(&w.mia)).await;
    assert_eq!(r.status, StatusCode::OK);
    let csv = r.body.as_str().map(str::to_string).unwrap_or_else(|| r.body.to_string());
    assert!(csv.contains("Ops done") && csv.contains("Mia own"), "{csv}");
    assert!(!csv.contains("Web done") && !csv.contains("Ben done") && !csv.contains("Owner doc"), "{csv}");
    let r = w.s.get("/api/events/export?format=jsonl", Some(&w.mia)).await;
    assert_eq!(r.status, StatusCode::OK);
    let text = r.body.as_str().map(str::to_string).unwrap_or_else(|| r.body.to_string());
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let e: Value = serde_json::from_str(line).unwrap();
        assert!(
            e["project_id"].as_str() == Some(w.ops.as_str()) || e["actor_id"].as_str() == Some(w.mia_id.as_str()),
            "{line}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_owners_and_admins_set_it_and_nobody_widens_their_own() {
    let w = world().await;
    // Mia can't widen her own, nor Lee's, nor narrow Lee's.
    for target in [&w.mia_id, &w.lee_id] {
        let r = set(&w, target, &w.mia, vis("all", true, true, true, true)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
        assert_eq!(r.error(), "Only owners and admins can change what someone can see.");
    }
    // Nor alongside a change she may make to her own details.
    let r =
        w.s.call(
            Method::PATCH,
            &format!("/api/people/{}", w.mia_id),
            Some(&w.mia),
            Some(json!({ "name": "Mia", "visibility": vis("all", true, true, true, true) })),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let stored: Option<String> =
        w.s.db().query_row("SELECT visibility FROM user WHERE id = ?1", [&w.mia_id], |r| r.get(0)).unwrap();
    assert_eq!(stored, None);
    // An owner narrows her, and the change is logged with old and new values.
    let r = set(&w, &w.mia_id, &w.owner, vis("led", true, false, true, false)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let changes: String = w
        .s
        .db()
        .query_row(
            "SELECT changes FROM activity_event WHERE entity_type = 'user' AND entity_id = ?1 ORDER BY seq DESC LIMIT 1",
            [&w.mia_id],
            |r| r.get(0),
        )
        .unwrap();
    let ch: Value = serde_json::from_str(&changes).unwrap();
    assert_eq!(ch[0]["field"], "visibility");
    assert!(ch[0]["old"].is_null());
    assert_eq!(ch[0]["new"], vis("led", true, false, true, false));
    // Still she can't widen it back.
    let r = set(&w, &w.mia_id, &w.mia, vis("led", true, true, true, true)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // An admin may set it; an admin's own and the owner's can't be set.
    let ada = w.s.join(&w.owner, "ada@example.com", "admin", json!([])).await;
    let ada_id = id(&w.s.me(&ada).await);
    let r = set(&w, &w.lee_id, &ada, vis("own", true, true, true, true)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    for target in [&ada_id, &w.owner_id] {
        let r = set(&w, target, &w.owner, vis("own", true, true, true, true)).await;
        assert_ne!(r.status, StatusCode::OK, "{:?}", r.body);
        assert!(r.error().contains("Owners and admins always see the whole workspace"), "{}", r.error());
    }
    // Bad values are refused plainly.
    for bad in [json!({ "scope": "everything" }), json!("all"), json!({ "scope": "own", "reports": true })] {
        let r = set(&w, &w.lee_id, &w.owner, bad.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad} {:?}", r.body);
    }
    // People shows it: the row carries it and "Can see: …".
    let people = w.s.get("/api/people", Some(&w.owner)).await.body;
    let row = |uid: &str| people.as_array().unwrap().iter().find(|p| p["id"] == uid).unwrap().clone();
    assert_eq!(row(&w.mia_id)["can_see"], "Projects they lead · Reports & charts, Audit log");
    assert_eq!(row(&w.ben_id)["can_see"], "Their own work only (workspace default)");
    assert_eq!(row(&w.owner_id)["can_see"], "Whole workspace (owners and admins see everything)");
    assert_eq!(row(&w.mia_id)["leads"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_header_lead_is_the_members_lead() {
    let w = world().await;
    let lead_of = |p: &str| -> Option<String> {
        w.s.db().query_row("SELECT lead_id FROM project WHERE id = ?1", [p], |r| r.get(0)).unwrap()
    };
    // The owner made OPS, but Mia's lead row came after: the header and
    // Portfolio name Mia.
    assert_eq!(lead_of(&w.ops), Some(w.mia_id.clone()));
    let p = w.s.get(&format!("/api/projects/{}", w.ops), Some(&w.owner)).await;
    assert_eq!(p.body["lead_id"], w.mia_id.as_str(), "{:?}", p.body);
    let port = w.s.get("/api/schedule/portfolio", Some(&w.owner)).await;
    let row = port.body.as_array().unwrap().iter().find(|r| r["id"] == w.ops.as_str()).cloned();
    assert_eq!(row.unwrap()["lead_name"], "mia");
    // Mia steps down to editor: nobody leads OPS by name (the owner leads it
    // as the workspace owner), and the change is logged.
    let r =
        w.s.call(
            Method::PUT,
            &format!("/api/team/projects/{}/members/{}", w.ops, w.mia_id),
            Some(&w.owner),
            Some(json!({ "role": "editor" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(lead_of(&w.ops), None);
    let logged: i64 =
        w.s.db()
            .query_row(
                "SELECT count(*) FROM activity_event WHERE entity_type = 'project' AND entity_id = ?1
               AND changes LIKE '%\"lead_id\"%'",
                [&w.ops],
                |r| r.get(0),
            )
            .unwrap();
    assert!(logged >= 2, "{logged}");
    // Making Lee lead of OPS names Lee.
    let r =
        w.s.call(
            Method::PUT,
            &format!("/api/team/projects/{}/members/{}", w.ops, w.lee_id),
            Some(&w.owner),
            Some(json!({ "role": "lead" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(lead_of(&w.ops), Some(w.lee_id.clone()));
    let m = w.s.get(&format!("/api/team/projects/{}/members", w.ops), Some(&w.owner)).await;
    assert_eq!(m.body["lead_id"], w.lee_id.as_str());
    // Removing Lee leaves nobody named.
    let r =
        w.s.call(
            Method::PUT,
            &format!("/api/team/projects/{}/members/{}", w.ops, w.lee_id),
            Some(&w.owner),
            Some(json!({ "role": null })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(lead_of(&w.ops), None);
    // A member who made a project (named lead, no row) keeps leading it
    // when someone else is made lead too: they are given a lead row.
    let mine = w.s.project(&w.mia, "MIA").await;
    assert_eq!(lead_of(&mine), Some(w.mia_id.clone()));
    let r =
        w.s.call(
            Method::PUT,
            &format!("/api/team/projects/{mine}/members/{}", w.lee_id),
            Some(&w.mia),
            Some(json!({ "role": "lead" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(lead_of(&mine), Some(w.mia_id.clone()));
    let role: String =
        w.s.db()
            .query_row(
                "SELECT role FROM membership WHERE project_id = ?1 AND user_id = ?2 AND deleted_at IS NULL",
                [&mine, &w.mia_id],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(role, "lead");
    // Naming a lead through the project makes their row a lead row.
    let r =
        w.s.call(
            Method::PUT,
            &format!("/api/team/projects/{}/members/{}", w.doc, w.lee_id),
            Some(&w.owner),
            Some(json!({ "role": "viewer" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = w
        .s
        .call(Method::PATCH, &format!("/api/projects/{}", w.doc), Some(&w.owner), Some(json!({ "lead_id": w.lee_id })))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let role: String =
        w.s.db()
            .query_row(
                "SELECT role FROM membership WHERE project_id = ?1 AND user_id = ?2 AND deleted_at IS NULL",
                [&w.doc, &w.lee_id],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(role, "lead");
    // Naming the owner, who has no row, while Lee has one: the owner gets a
    // lead row too, so the name stays theirs and Members agrees.
    let r =
        w.s.call(
            Method::PATCH,
            &format!("/api/projects/{}", w.doc),
            Some(&w.owner),
            Some(json!({ "lead_id": w.owner_id })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(lead_of(&w.doc), Some(w.owner_id.clone()));
    let m = w.s.get(&format!("/api/team/projects/{}/members", w.doc), Some(&w.owner)).await;
    let leads: Vec<&str> = m.body["members"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["role"] == "lead" && x["source"] == "row")
        .map(|x| x["user_id"].as_str().unwrap())
        .collect();
    assert!(leads.contains(&w.owner_id.as_str()) && leads.contains(&w.lee_id.as_str()), "{leads:?}");
    // Naming nobody leaves the name to Members: the first lead row.
    let r =
        w.s.call(Method::PATCH, &format!("/api/projects/{}", w.doc), Some(&w.owner), Some(json!({ "lead_id": null })))
            .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(lead_of(&w.doc), Some(w.lee_id.clone()));
    // Removing a person without sign-in who is named lead moves the name on.
    let p = w.s.post("/api/people", Some(&w.owner), json!({ "name": "Pat" })).await;
    let pat = p.body["id"].as_str().unwrap().to_string();
    let r =
        w.s.call(Method::PATCH, &format!("/api/projects/{}", w.web), Some(&w.owner), Some(json!({ "lead_id": pat })))
            .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(lead_of(&w.web), Some(pat.clone()));
    let r = w.s.call(Method::DELETE, &format!("/api/people/{pat}"), Some(&w.owner), None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(lead_of(&w.web), Some(w.lee_id.clone()));
}
