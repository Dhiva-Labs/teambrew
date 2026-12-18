//! Section 8's event rule, the iCal feed and "Export .ics":
//! - all-day events ending the day after the planned end, deadlines alone
//!   as "Due:", "Done:" titles, done tasks for 90 days, nothing archived
//! - a person's set and a project's set
//! - /feed/<token>.ics on a server: 200 and text/calendar for any GET, an
//!   empty calendar after "Reset link", never a challenge or a redirect
//! - the desktop listener keeps feeds closed and offers Export .ics

mod common;

use std::sync::Arc;

use chrono::NaiveDate;
use crewline_core::api::{self, App, AppKind, Mode};
use crewline_core::features::calendar::events::{self, Set};
use crewline_core::features::calendar::{service as cal, util};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use crewline_core::service::{Service, query};
use serde_json::{Map, json};

fn d(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

fn new_task(title: &str, rest: serde_json::Value) -> NewTask {
    NewTask { title: title.into(), rest: rest.as_object().cloned().unwrap_or_else(Map::new) }
}

struct Fixture {
    ws: common::Ws,
    web: String,
    ops: String,
    me: String,
}

fn fixture() -> Fixture {
    let ws = common::workspace();
    let me = ws.owner.user_id.clone().unwrap();
    let (web, ops) = ws
        .svc
        .command(&ws.owner, None, |w| {
            let web = project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )?;
            let ops = project::create(
                w,
                &NewProject { key: "OPS".into(), name: "Office".into(), colour: None, description: None, status: None },
            )?;
            Ok((web, ops))
        })
        .unwrap();
    let me2 = me.clone();
    let (web2, ops2) = (web.clone(), ops.clone());
    ws.svc
        .command(&ws.owner, None, move |w| {
            task::create(
                w,
                &web2,
                &new_task(
                    "Content audit",
                    json!({"planned_start": "2026-12-07", "planned_end": "2026-12-11", "deadline": "2026-12-15", "assignee_id": me2}),
                ),
            )?;
            task::create(w, &web2, &new_task("Launch", json!({"deadline": "2027-01-29"})))?;
            task::create(w, &web2, &new_task("No dates", json!({"assignee_id": me2})))?;
            let done = task::create(
                w,
                &web2,
                &new_task("Wireframes", json!({"planned_end": "2026-12-03", "assignee_id": me2})),
            )?;
            task::update(
                w,
                &done,
                json!({"status": "done", "completed_at": "2026-12-04"}).as_object().unwrap(),
            )?;
            let old = task::create(w, &web2, &new_task("Old work", json!({"planned_end": "2026-06-01"})))?;
            task::update(w, &old, json!({"status": "done", "completed_at": "2026-06-01"}).as_object().unwrap())?;
            task::create(w, &ops2, &new_task("Pack boxes", json!({"planned_start": "2026-12-20", "assignee_id": me2})))?;
            Ok(())
        })
        .unwrap();
    Fixture { ws, web, ops, me }
}

#[test]
fn tasks_become_all_day_events_by_section_8s_rule() {
    let f = fixture();
    let today = d("2026-12-18");
    let evs = f.ws.svc.store().read(|c| events::events(c, &Set::Project(f.web.clone()), today, None)).unwrap();
    let by: std::collections::HashMap<_, _> = evs.iter().map(|e| (e.summary.clone(), e)).collect();
    assert_eq!(evs.len(), 3, "{:?}", by.keys().collect::<Vec<_>>());
    let audit = by["WEB-1 Content audit"];
    assert_eq!(audit.start, d("2026-12-07"));
    assert_eq!(audit.end, d("2026-12-12"), "ends the day after the planned end");
    assert!(audit.description.contains("Project: Website (WEB)"));
    assert!(audit.description.contains("Status: Planned"));
    assert!(audit.description.contains("Assignee: Asha Rao"));
    assert!(audit.description.contains("Deadline: 15 Dec 2026"));
    let due = by["Due: WEB-2 Launch"];
    assert_eq!((due.start, due.end), (d("2027-01-29"), d("2027-01-30")));
    let done = by["Done: WEB-4 Wireframes"];
    assert!(done.done);
    assert!(!by.contains_key("Done: WEB-5 Old work"), "done more than 90 days ago");
    assert!(audit.sequence >= 0);

    let mine = f.ws.svc.store().read(|c| events::events(c, &Set::Person(f.me.clone()), today, None)).unwrap();
    let keys: Vec<_> = mine.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(keys, ["WEB-4", "WEB-1", "OPS-1"], "my tasks, by start date");

    // Archiving or deleting a project takes its tasks out.
    let ops = f.ops.clone();
    f.ws.svc
        .command(&f.ws.owner, None, move |w| {
            project::update(w, &ops, json!({"status": "archived"}).as_object().unwrap())
        })
        .unwrap();
    let mine = f.ws.svc.store().read(|c| events::events(c, &Set::Person(f.me.clone()), today, None)).unwrap();
    assert_eq!(mine.len(), 2);

    // The .ics text.
    let instance = f.ws.svc.store().read(crewline_core::ops::file_info).unwrap().instance_id.unwrap();
    let ics = events::to_ics("Crewline: Northwind", &instance, &evs);
    assert!(ics.starts_with("BEGIN:VCALENDAR\r\n"));
    assert!(ics.contains("DTSTART;VALUE=DATE:20261207\r\n"));
    assert!(ics.contains("DTEND;VALUE=DATE:20261212\r\n"));
    assert!(ics.contains("TRANSP:TRANSPARENT\r\n"));
    assert!(ics.contains("REFRESH-INTERVAL;VALUE=DURATION:PT1H\r\n"));
    let unfolded = ics.replace("\r\n ", "");
    assert!(unfolded.contains(&format!("UID:{}@{instance}\r\n", audit.task_id)), "UIDs are fixed per task");
    assert!(!ics.contains("BEGIN:VALARM"), "no alarms");
    assert!(ics.contains("SUMMARY:Due: WEB-2 Launch\r\n"));
}

/// Binds a fixed test port. The slice's ports sit inside Linux's ephemeral
/// range, so another program's outgoing connection may hold one: retry for
/// a while, then take any free port rather than fail.
/// SEQUENCE, DTSTAMP and LAST-MODIFIED follow every logged change that shows
/// in the event, not only the task's own: a project's key or name, a renamed
/// status, the assignee's name. A change that doesn't show leaves them.
#[test]
fn sequence_rises_on_changes_that_show_whichever_row_changed() {
    let f = fixture();
    let today = d("2026-12-18");
    let audit = |f: &Fixture| {
        let evs = f.ws.svc.store().read(|c| events::events(c, &Set::Project(f.web.clone()), today, None)).unwrap();
        evs.into_iter().find(|e| e.summary.ends_with("Content audit")).unwrap()
    };
    let first = audit(&f);
    let web = f.web.clone();
    let patch = |v: serde_json::Value| {
        let web = web.clone();
        f.ws.svc.command(&f.ws.owner, None, move |w| project::update(w, &web, v.as_object().unwrap())).unwrap();
    };
    // Not shown in events: nothing moves.
    patch(json!({"description": "The new site"}));
    let same = audit(&f);
    assert_eq!((same.sequence, &same.last_modified), (first.sequence, &first.last_modified));
    // The project's key: the title changes, and so do SEQUENCE and DTSTAMP.
    patch(json!({"key": "WWW", "name": "Website 2027"}));
    let renamed = audit(&f);
    assert_eq!(renamed.summary, "WWW-1 Content audit");
    assert!(renamed.sequence > first.sequence, "{} > {}", renamed.sequence, first.sequence);
    assert!(renamed.last_modified >= first.last_modified);
    // The assignee's name.
    let me = f.me.clone();
    f.ws.svc
        .command(&f.ws.owner, None, move |w| {
            w.tx.execute("UPDATE user SET name = 'Asha R. Rao' WHERE id = ?1", [&me])?;
            w.event(
                "user",
                &me,
                None,
                "updated",
                &[crewline_core::service::Change {
                    field: "name".into(),
                    old: json!("Asha Rao"),
                    new: json!("Asha R. Rao"),
                }],
            )?;
            Ok(())
        })
        .unwrap();
    let after = audit(&f);
    assert!(after.description.contains("Assignee: Asha R. Rao"));
    assert!(after.sequence > renamed.sequence);
    // In the .ics text too.
    let ics = events::to_ics("x", "i", &[first.clone(), after.clone()]);
    assert!(
        ics.contains(&format!("SEQUENCE:{}", first.sequence)) && ics.contains(&format!("SEQUENCE:{}", after.sequence))
    );
}

fn bind_port(port: u16) -> std::net::TcpListener {
    for _ in 0..100 {
        if let Ok(l) = std::net::TcpListener::bind(("127.0.0.1", port)) {
            return l;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    eprintln!("port {port} stayed busy; using a free port instead");
    std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap()
}

/// Serves the routes on `port` (or a free one if it stays busy) and
/// answers the app and the port it got.
fn serve(
    svc: Service,
    lock: crewline_core::ops::DataLock,
    dir: &std::path::Path,
    kind: AppKind,
    port: u16,
) -> (Arc<App>, u16) {
    let l = bind_port(port);
    l.set_nonblocking(true).unwrap();
    let port = l.local_addr().unwrap().port();
    let storage = crewline_core::config::Storage::inspect(dir);
    let app =
        Arc::new(App::new(Mode::Normal(Arc::new(svc)), port, "a".repeat(64), Arc::new(lock), storage).with_kind(kind));
    let app2 = app.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            let router = match app2.kind {
                // A server puts the routes behind its own guard; here, none.
                AppKind::Server => api::routes().with_state(app2.clone()),
                AppKind::Desktop => api::router(app2.clone()),
            };
            axum::serve(l, router).await.unwrap();
        });
    });
    (app, port)
}

fn get(port: u16, path: &str, secret: Option<&str>) -> (u16, String, String) {
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).build().into();
    let mut rb = agent.get(&format!("http://127.0.0.1:{port}{path}"));
    if let Some(s) = secret {
        rb = rb.header("x-crewline-launch", s);
    }
    let mut res = rb.call().unwrap();
    let ct = res.headers().get("content-type").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
    (res.status().as_u16(), ct, res.body_mut().read_to_string().unwrap())
}

#[test]
fn the_feed_answers_any_get_and_reset_ends_the_old_link() {
    let f = fixture();
    let common::Ws { dir, lock, svc, owner } = f.ws;
    let svc2 = Service::new(svc.store_arc());
    let me = f.me.clone();
    let token = util::new_secret().unwrap();
    let hash = util::sha256_hex(&token);
    svc.command(&owner, None, |w| cal::feed_create(w, &me, None, &hash)).unwrap();
    let ptoken = util::new_secret().unwrap();
    let phash = util::sha256_hex(&ptoken);
    let web = f.web.clone();
    svc.command(&owner, None, |w| cal::feed_create(w, &me, Some(&web), &phash)).unwrap();

    let (_app, port) = serve(svc2, lock, dir.path(), AppKind::Server, 47181);
    let (status, ct, body) = get(port, &format!("/feed/{token}.ics"), None);
    assert_eq!(status, 200);
    assert!(ct.starts_with("text/calendar"), "{ct}");
    assert!(body.contains("X-WR-CALNAME:Crewline: Asha Rao's tasks (Northwind Studio)"), "{body}");
    assert!(body.contains("SUMMARY:WEB-1 Content audit"));
    assert!(body.contains("SUMMARY:OPS-1 Pack boxes"));
    assert!(!body.contains("Launch"), "not mine");

    let (_, _, pbody) = get(port, &format!("/feed/{ptoken}.ics"), None);
    assert!(pbody.contains("SUMMARY:Due: WEB-2 Launch"));
    assert!(!pbody.contains("OPS-1"));

    let used: Option<String> = svc
        .store()
        .read(|c| Ok(c.query_row("SELECT last_used_at FROM feed_token WHERE token_hash = ?1", [&hash], |r| r.get(0))?))
        .unwrap();
    assert!(used.is_some(), "last used is kept");

    // Reset: the old link answers an empty calendar, still 200, no challenge.
    let token2 = util::new_secret().unwrap();
    let hash2 = util::sha256_hex(&token2);
    svc.command(&owner, None, |w| cal::feed_create(w, &me, None, &hash2)).unwrap();
    let (status, ct, body) = get(port, &format!("/feed/{token}.ics"), None);
    assert_eq!(status, 200);
    assert!(ct.starts_with("text/calendar"));
    assert!(!body.contains("BEGIN:VEVENT"));
    let (status, _, body) = get(port, "/feed/not-a-token.ics", None);
    assert_eq!(status, 200);
    assert!(!body.contains("BEGIN:VEVENT"));
    let (_, _, body) = get(port, &format!("/feed/{token2}.ics"), None);
    assert!(body.contains("BEGIN:VEVENT"));

    // Only hashes are stored.
    let raw = std::fs::read(dir.path().join("crewline.db")).unwrap();
    let raw = String::from_utf8_lossy(&raw);
    assert!(!raw.contains(&token2) && !raw.contains(&token));
    let _ = query::owner;
}

#[test]
fn the_desktop_keeps_feeds_closed_and_exports_ics() {
    let f = fixture();
    let common::Ws { dir, lock, svc, owner: _ } = f.ws;
    let me = f.me.clone();
    let token = util::new_secret().unwrap();
    let hash = util::sha256_hex(&token);
    svc.command(&common_owner(&svc), None, |w| cal::feed_create(w, &me, None, &hash)).unwrap();
    let secret = "a".repeat(64);
    let (_app, port) = serve(Service::new(svc.store_arc()), lock, dir.path(), AppKind::Desktop, 47182);
    // Without the launch secret, the desktop listener refuses the feed.
    let (status, _, _) = get(port, &format!("/feed/{token}.ics"), None);
    assert_eq!(status, 401);
    // Export .ics, with the secret: a download of the same events.
    let (status, ct, body) = get(port, "/api/calendar/export.ics", Some(&secret));
    assert_eq!(status, 200, "{body}");
    assert!(ct.starts_with("text/calendar"));
    assert!(body.contains("SUMMARY:WEB-1 Content audit"));
    let (status, _, body) = get(port, "/api/calendar/export.ics?project=WEB", Some(&secret));
    assert_eq!(status, 200);
    assert!(body.contains("SUMMARY:Due: WEB-2 Launch"));
    // Making a link is refused on the desktop.
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let res = agent
        .post(&format!("http://127.0.0.1:{port}/api/calendar/feeds"))
        .header("x-crewline-launch", &secret)
        .header("origin", &format!("http://127.0.0.1:{port}"))
        .header("content-type", "application/json")
        .send("{}")
        .unwrap();
    assert_eq!(res.status().as_u16(), 409);
}

fn common_owner(svc: &Service) -> crewline_core::service::Actor {
    let owner = svc.store().read(query::owner).unwrap().unwrap();
    crewline_core::service::Actor { user_id: Some(owner.id), via: crewline_core::service::Via::App, agent: None }
}
