//! The two tools the Claude Code plugin's skills lean on: `link_tasks`
//! (dependencies, through the schedule slice's service) and `done_report`
//! (the calendar slice's Done report, kept to what the token can see).

#[path = "ai_helpers.rs"]
mod helpers;

use helpers::*;
use serde_json::{Value, json};
use teambrew_core::features::ai::tokens::Channel;
use teambrew_core::service::project;

fn auto_schedule(ws: &Ws, project_id: &str) {
    ws.svc
        .command(&ws.owner, None, |w| {
            project::update(w, project_id, json!({ "auto_schedule": true }).as_object().unwrap())
        })
        .unwrap();
}

fn deps(ws: &Ws) -> Vec<(String, String, i64, bool)> {
    ws.svc
        .store()
        .read(|c| {
            let mut s = c.prepare(
                "SELECT pp.key || '-' || p.number, sp.key || '-' || s.number, d.lag_days, d.deleted_at IS NOT NULL
                   FROM dependency d JOIN task p ON p.id = d.predecessor_id JOIN task s ON s.id = d.successor_id
                   JOIN project pp ON pp.id = p.project_id JOIN project sp ON sp.id = s.project_id ORDER BY d.created_at",
            )?;
            let r = s
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(r)
        })
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn link_tasks_adds_logged_dependencies_and_one_undo_removes_them() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    task(&ws, &web, "Write the copy", json!({ "planned_start": "2027-03-01", "planned_end": "2027-03-03" }));
    task(&ws, &web, "Design the page", json!({ "planned_start": "2027-03-04", "planned_end": "2027-03-05" }));
    task(&ws, &web, "Launch", json!({ "planned_start": "2027-03-08", "planned_end": "2027-03-08" }));
    let rw = token(&ws, "Claude Code", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    let names = c.tool_names().await;
    assert!(names.contains(&"link_tasks".to_string()) && names.contains(&"done_report".to_string()), "{names:?}");

    let out = c
        .ok(
            "link_tasks",
            json!({ "links": [{ "before": "WEB-1", "after": "WEB-2" }, { "before": "web-2", "after": "WEB-3", "lag_days": 1 }] }),
        )
        .await;
    assert!(out.get("needs_confirmation").is_none(), "{out}");
    assert_eq!(out["links"].as_array().unwrap().len(), 2, "{out}");
    assert_eq!(out["links"][1]["lag_days"], 1);
    let undo = out["undo"]["event_id"].as_str().unwrap_or_else(|| panic!("no undo: {out}")).to_string();
    assert_eq!(deps(&ws), vec![("WEB-1".into(), "WEB-2".into(), 0, false), ("WEB-2".into(), "WEB-3".into(), 1, false)]);

    // Logged as an MCP change, under the token's name, with the new values.
    let logged: Vec<(String, Option<String>, String)> = ws
        .svc
        .store()
        .read(|c| {
            let mut s = c.prepare(
                "SELECT via, agent, changes FROM activity_event WHERE entity_type = 'dependency' ORDER BY seq",
            )?;
            let r = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
            Ok(r)
        })
        .unwrap();
    assert_eq!(logged.len(), 2);
    for (via, agent, changes) in &logged {
        assert_eq!(via, "mcp");
        assert_eq!(agent.as_deref(), Some("Claude Code"));
        assert!(changes.contains("predecessor_id") && changes.contains("\"old\":null"), "{changes}");
    }

    // A loop and a repeat are refused, naming the tasks; nothing changes.
    let e = c.err("link_tasks", json!({ "links": [{ "before": "WEB-3", "after": "WEB-1" }] })).await;
    assert!(e.contains("WEB-3 before WEB-1") && e.contains("loop"), "{e}");
    let e = c.err("link_tasks", json!({ "links": [{ "before": "WEB-1", "after": "WEB-2" }] })).await;
    assert!(e.contains("already linked"), "{e}");
    assert!(c.err("link_tasks", json!({ "links": [] })).await.contains("at least one"));
    assert_eq!(deps(&ws).len(), 2);

    // get_task shows the link.
    let t = c.ok("get_task", json!({ "task": "WEB-2" })).await;
    assert_eq!(t["waits_on"][0]["key"], "WEB-1", "{t}");

    // One revert_batch removes both links; removing asks first.
    let p = c.ok("revert_batch", json!({ "event_id": undo })).await;
    assert_eq!(p["needs_confirmation"], true, "{p}");
    assert_eq!(p["also_deletes"].as_array().unwrap().len(), 2, "{p}");
    c.ok("revert_batch", json!({ "confirm_id": p["confirm_id"] })).await;
    assert!(deps(&ws).iter().all(|d| d.3), "{:?}", deps(&ws));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn link_tasks_previews_big_pushes_and_keeps_to_the_persons_rights() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let ops = project(&ws, "OPS", "Office move");
    auto_schedule(&ws, &web);
    task(&ws, &web, "Sign the contract", json!({ "planned_start": "2027-03-01", "planned_end": "2027-03-12" }));
    for n in 0..6 {
        let d = format!("2027-03-0{}", n + 1);
        task(&ws, &web, &format!("Step {n}"), json!({ "planned_start": d, "planned_end": d }));
    }
    task(&ws, &ops, "Book the movers", json!({}));
    let rw = token(&ws, "Claude Code", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;

    // Six successors pushed past WEB-1's end: more than 5 tasks move, so a preview.
    let links: Vec<Value> = (2..=7).map(|n| json!({ "before": "WEB-1", "after": format!("WEB-{n}") })).collect();
    let p = c.ok("link_tasks", json!({ "links": links })).await;
    assert_eq!(p["needs_confirmation"], true, "{p}");
    assert_eq!(p["tasks_pushed_by_dependencies"], 6, "{p}");
    assert!(deps(&ws).is_empty(), "a preview changes nothing");
    let done = c.ok("link_tasks", json!({ "confirm_id": p["confirm_id"] })).await;
    assert!(done.get("needs_confirmation").is_none(), "{done}");
    assert_eq!(deps(&ws).len(), 6);
    let t = c.ok("get_task", json!({ "task": "WEB-7" })).await;
    assert!(t["planned_start"].as_str().unwrap() > "2027-03-12", "{t}");

    // A WEB-only token cannot name an OPS task: it reads as not found.
    let limited = token(&ws, "WEB only", "read_write", Channel::Stdio, Some(vec!["WEB".into()]));
    let mut l = StdioClient::start(&ws, Some(&limited)).await;
    l.initialize("2025-06-18").await;
    let e = l.err("link_tasks", json!({ "links": [{ "before": "OPS-1", "after": "WEB-1" }] })).await;
    assert!(e.contains("not found"), "{e}");

    // A viewer of WEB may not add links there.
    let vera = person_with_role(&ws, "Vera Viewer", "member");
    member_of(&ws, &web, &vera, "viewer");
    let vt = token_for(&ws, &vera, "Vera's Claude", "read_write", Channel::Stdio, None);
    let mut v = StdioClient::start(&ws, Some(&vt)).await;
    v.initialize("2025-06-18").await;
    let e = v.err("link_tasks", json!({ "links": [{ "before": "WEB-2", "after": "WEB-3" }] })).await;
    assert!(e.contains("does not allow changes"), "{e}");

    // A read-only token is refused.
    let ro = token(&ws, "Reader", "read_only", Channel::Stdio, None);
    let mut r = StdioClient::start(&ws, Some(&ro)).await;
    r.initialize("2025-06-18").await;
    assert!(
        r.err("link_tasks", json!({ "links": [{ "before": "WEB-2", "after": "WEB-3" }] })).await.contains("read-only")
    );
    assert_eq!(deps(&ws).len(), 6);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn done_report_lists_what_was_delivered_within_reach() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let ops = project(&ws, "OPS", "Office move");
    let today = chrono::Local::now().date_naive();
    let day = |n: i64| (today + chrono::Duration::days(n)).format("%Y-%m-%d").to_string();
    task(
        &ws,
        &web,
        "Ship the homepage",
        json!({ "planned_start": day(-5), "planned_end": day(1), "assignee_id": ws.owner.user_id }),
    );
    task(&ws, &web, "Fix the footer", json!({ "planned_start": day(-9), "planned_end": day(-3) }));
    task(&ws, &web, "Write the FAQ", json!({ "planned_end": day(-2) }));
    task(&ws, &web, "Plan the launch", json!({ "planned_end": day(3) }));
    task(&ws, &ops, "Pack the archive room", json!({ "planned_end": day(-1) }));
    task(&ws, &ops, "Overdue at the office", json!({ "planned_end": day(-4) }));
    let rw = token(&ws, "Claude Code", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&rw)).await;
    c.initialize("2025-06-18").await;
    for k in ["WEB-1", "WEB-2", "OPS-1"] {
        c.ok("set_status", json!({ "task": k, "status": "Done" })).await;
    }

    let r = c.ok("done_report", json!({})).await;
    assert_eq!(r["to"], day(0));
    assert_eq!(r["from"], day(-6));
    assert_eq!(r["totals"]["done"], 3, "{r}");
    // WEB-1 finished before its planned end (on time); WEB-2 and OPS-1 after (late).
    assert_eq!(r["totals"]["on_time"], 1, "{r}");
    assert_eq!(r["totals"]["late"], 2, "{r}");
    assert_eq!(r["by_project"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(r["by_person"][0]["person"], "Asha Rao", "{r}");
    let keys: Vec<&str> = r["tasks"].as_array().unwrap().iter().map(|t| t["key"].as_str().unwrap()).collect();
    assert!(keys.contains(&"WEB-1") && keys.contains(&"OPS-1"), "{keys:?}");
    assert_eq!(r["overdue_count"], 2, "{r}");
    assert_eq!(r["due_soon_count"], 1, "{r}");

    // One project.
    let w = c.ok("done_report", json!({ "project": "web" })).await;
    assert_eq!(w["totals"]["done"], 2, "{w}");
    assert_eq!(w["project"], "WEB");
    assert!(!w.to_string().contains("OPS"), "{w}");

    // Paged task list.
    let p1 = c.ok("done_report", json!({ "limit": 2 })).await;
    assert_eq!(p1["tasks"].as_array().unwrap().len(), 2);
    let p2 = c.ok("done_report", json!({ "limit": 2, "cursor": p1["next_cursor"] })).await;
    assert_eq!(p2["tasks"].as_array().unwrap().len(), 1, "{p2}");
    assert!(p2["next_cursor"].is_null());

    // A WEB-only token sees no trace of OPS: tasks, totals, groups, open work.
    let limited = token(&ws, "WEB only", "read_only", Channel::Stdio, Some(vec!["WEB".into()]));
    let mut l = StdioClient::start(&ws, Some(&limited)).await;
    l.initialize("2025-06-18").await;
    let r = l.ok("done_report", json!({})).await;
    assert_eq!(r["totals"]["done"], 2, "{r}");
    assert_eq!(r["overdue_count"], 1, "{r}");
    let text = r.to_string();
    assert!(!text.contains("OPS") && !text.contains("Office") && !text.contains("archive"), "{text}");
    assert!(l.err("done_report", json!({ "project": "OPS" })).await.contains("not found"));

    // Bad dates are refused plainly.
    assert!(c.err("done_report", json!({ "from": "last week" })).await.contains("YYYY-MM-DD"));
    assert!(c.err("done_report", json!({ "from": day(0), "to": day(-3) })).await.contains("ends before"));
}

/// The workspace's "Who may do what" rules bind tokens: shifting a whole
/// project is the lead's, and done_report and get_workload count only what
/// the person's Reports page shows.
#[tokio::test]
async fn tools_follow_the_lead_and_report_rules() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let ops = project(&ws, "OPS", "Office move");
    let lee = person_with_role(&ws, "Lee", "member");
    let eve = person_with_role(&ws, "Eve", "member");
    member_of(&ws, &web, &lee, "lead");
    member_of(&ws, &ops, &lee, "viewer");
    member_of(&ws, &web, &eve, "editor");
    member_of(&ws, &ops, &eve, "editor");
    let today = chrono::Local::now().date_naive();
    let day = |n: i64| (today + chrono::Duration::days(n)).format("%Y-%m-%d").to_string();
    task(&ws, &web, "Homepage", json!({ "planned_start": day(1), "planned_end": day(3), "estimate_hours": 4 }));
    task(
        &ws,
        &ops,
        "Archive",
        json!({ "planned_start": day(1), "planned_end": day(3), "estimate_hours": 4, "assignee_id": ws.owner.user_id }),
    );
    task(&ws, &web, "Footer", json!({ "planned_end": day(-1) }));
    task(&ws, &ops, "Boxes", json!({ "planned_end": day(-1) }));
    let own = token(&ws, "Owner", "read_write", Channel::Stdio, None);
    let mut o = StdioClient::start(&ws, Some(&own)).await;
    o.initialize("2025-06-18").await;
    for k in ["WEB-2", "OPS-2"] {
        o.ok("set_status", json!({ "task": k, "status": "Done" })).await;
    }

    // Lee leads WEB: his report is WEB's; he may shift WEB, not OPS.
    let lt = token_for(&ws, &lee, "Lee's Claude", "read_write", Channel::Stdio, None);
    let mut l = StdioClient::start(&ws, Some(&lt)).await;
    l.initialize("2025-06-18").await;
    let r = l.ok("done_report", json!({})).await;
    assert_eq!(r["totals"]["done"], 1, "{r}");
    assert!(!r.to_string().contains("OPS"), "{r}");
    l.ok("shift_project", json!({ "project": "WEB", "days": 1 })).await;
    let e = l.err("shift_project", json!({ "project": "OPS", "days": 1 })).await;
    assert!(e.contains("does not allow changes"), "{e}");

    // Eve edits both but leads neither and manages nobody: shifting a whole
    // project is refused, and reports and workload keep to her own tasks.
    let et = token_for(&ws, &eve, "Eve's Claude", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&et)).await;
    c.initialize("2025-06-18").await;
    let e = c.err("shift_project", json!({ "project": "WEB", "days": 1 })).await;
    assert!(e.contains("Only the project lead"), "{e}");
    let r = c.ok("done_report", json!({})).await;
    assert_eq!(r["totals"]["done"], 0, "{r}");
    let w = c.ok("get_workload", json!({})).await;
    assert!(!w.to_string().contains("OPS-1"), "{w}");
    // The owner sees everyone's.
    let w = o.ok("get_workload", json!({})).await;
    assert!(w.to_string().contains("OPS-1"), "{w}");
}

/// The MCP tools obey a person's own "What they can see": done_report its
/// Reports switch, get_workload its Workload switch, get_activity its Audit
/// log switch, each with its scope.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tools_obey_what_their_person_can_see() {
    let ws = workspace();
    let web = project(&ws, "WEB", "Website");
    let ops = project(&ws, "OPS", "Office move");
    let mia = person_with_role(&ws, "Mia Chen", "member");
    member_of(&ws, &ops, &mia, "lead");
    let owner = ws.owner.user_id.clone().unwrap();
    let today = chrono::Local::now().date_naive();
    let day = |n: i64| (today + chrono::Duration::days(n)).format("%Y-%m-%d").to_string();
    task(&ws, &web, "Web nobody's", json!({ "planned_end": day(-1) }));
    task(&ws, &ops, "Ops nobody's", json!({ "planned_end": day(-1) }));
    task(&ws, &web, "Web Mia's", json!({ "planned_end": day(-1), "assignee_id": mia }));
    // Open work this week: the owner's in WEB, Mia's in WEB.
    task(&ws, &web, "Owner open", json!({ "planned_start": day(0), "planned_end": day(2), "assignee_id": owner }));
    task(&ws, &web, "Mia open", json!({ "planned_start": day(0), "planned_end": day(2), "assignee_id": mia }));
    let own = token(&ws, "Owner", "read_write", Channel::Stdio, None);
    let mut o = StdioClient::start(&ws, Some(&own)).await;
    o.initialize("2025-06-18").await;
    for k in ["WEB-1", "OPS-1", "WEB-2"] {
        o.ok("set_status", json!({ "task": k, "status": "Done" })).await;
    }
    let secret = token_for(&ws, &mia, "Mia's Claude", "read_write", Channel::Stdio, None);
    let mut c = StdioClient::start(&ws, Some(&secret)).await;
    c.initialize("2025-06-18").await;
    // Mia makes one change herself, for the log.
    c.ok("create_task", json!({ "project": "OPS", "title": "Mia's note" })).await;
    let set = |v: Value| {
        ws.svc
            .command(&ws.owner, None, |w| {
                teambrew_core::features::team::service::people::update(
                    w,
                    &mia,
                    json!({ "visibility": v }).as_object().unwrap(),
                )
            })
            .unwrap()
    };
    let vis = |scope: &str, reports: bool, workload: bool, audit: bool| json!({ "scope": scope, "reports": reports, "workload": workload, "audit": audit, "exports": true });
    let done = |r: &Value| -> Vec<String> {
        let mut t: Vec<String> =
            r["tasks"].as_array().unwrap().iter().map(|x| x["title"].as_str().unwrap().to_string()).collect();
        t.sort();
        t
    };
    let people = |r: &Value| -> Vec<String> {
        let mut t: Vec<String> =
            r["people"].as_array().unwrap().iter().map(|x| x["person"].as_str().unwrap().to_string()).collect();
        t.sort();
        t
    };

    // The workspace default for a lead: OPS, and her own.
    assert_eq!(done(&c.ok("done_report", json!({})).await), ["Ops nobody's", "Web Mia's"]);
    set(vis("own", true, true, true));
    assert_eq!(done(&c.ok("done_report", json!({})).await), ["Web Mia's"]);
    set(vis("all", true, true, true));
    assert_eq!(done(&c.ok("done_report", json!({})).await), ["Ops nobody's", "Web Mia's", "Web nobody's"]);
    assert_eq!(people(&c.ok("get_workload", json!({})).await), ["Asha Rao", "Mia Chen"]);
    // Reports off: her own there; Workload off: herself there.
    set(vis("all", false, true, true));
    assert_eq!(done(&c.ok("done_report", json!({})).await), ["Web Mia's"]);
    assert_eq!(people(&c.ok("get_workload", json!({})).await), ["Asha Rao", "Mia Chen"]);
    set(vis("all", true, false, true));
    assert_eq!(done(&c.ok("done_report", json!({})).await).len(), 3);
    assert_eq!(people(&c.ok("get_workload", json!({})).await), ["Mia Chen"]);

    // The log: the whole of it with "all"; OPS and hers with "led"; only
    // hers with the Audit log switch off. One task's history stays whole.
    let whats = |r: &Value| -> Vec<(String, String)> {
        r["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (e["by"].as_str().unwrap().to_string(), e["what"].as_str().unwrap().to_string()))
            .collect()
    };
    let all = whats(&c.ok("get_activity", json!({ "limit": 100 })).await);
    assert!(all.iter().any(|(_, w)| w.contains("WEB-1")), "{all:?}");
    set(vis("led", true, true, true));
    let led = whats(&c.ok("get_activity", json!({ "limit": 100 })).await);
    assert!(!led.is_empty() && led.iter().all(|(by, w)| by == "Mia Chen" || !w.contains("WEB")), "{led:?}");
    assert!(led.iter().any(|(_, w)| w.contains("OPS-1")), "{led:?}");
    set(vis("led", true, true, false));
    let mine = whats(&c.ok("get_activity", json!({ "limit": 100 })).await);
    assert!(!mine.is_empty() && mine.iter().all(|(by, _)| by == "Mia Chen"), "{mine:?}");
    let history = whats(&c.ok("get_activity", json!({ "task": "WEB-1" })).await);
    assert!(history.iter().any(|(by, _)| by == "Asha Rao"), "{history:?}");
}
