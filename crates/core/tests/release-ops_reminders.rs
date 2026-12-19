//! Reminders and the daily digest (plan, section 8; M4's "more scheduler
//! jobs"):
//! - each person gets them at 8:00 their own time, across timezones and DST
//! - nothing is sent twice: not on a second tick, not after a restart, not
//!   after a crash between claiming an email and sending it
//! - switches, done tasks, moved due dates and disabled people
//! - the digest: content, once a day, retries for a failing mail server

mod common;

use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use crewline_core::db::Store;
use crewline_core::error::{Error, Result};
use crewline_core::features::release_ops::data::{self, Marker};
use crewline_core::features::release_ops::jobs::{
    DigestItem, DigestSource, Hooks, Mailer, Notifier, Reminder, Scheduler,
};
use crewline_core::features::release_ops::reminders::{DigestJob, ReminderJob};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use rusqlite::{Connection, Transaction};
use serde_json::json;

fn utc(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

#[derive(Default)]
struct FakeNotifier {
    shown: Mutex<Vec<Reminder>>,
    fail: Mutex<bool>,
    /// Refuses this task's reminders, every time, and counts the tries.
    refuse: Mutex<Option<String>>,
    refused: Mutex<usize>,
}

impl Notifier for FakeNotifier {
    fn notify(&self, tx: &Transaction<'_>, r: &Reminder) -> Result<()> {
        // It runs inside the marker's transaction.
        assert!(!tx.is_autocommit());
        if *self.fail.lock().unwrap() {
            return Err(Error::Refused("the notification list is unavailable".into()));
        }
        if self.refuse.lock().unwrap().as_deref() == Some(r.key.as_str()) {
            *self.refused.lock().unwrap() += 1;
            return Err(Error::Refused(format!("{} has no project access any more", r.user_id)));
        }
        self.shown.lock().unwrap().push(r.clone());
        Ok(())
    }
}

impl FakeNotifier {
    fn of(&self, user: &str) -> Vec<(String, String)> {
        self.shown
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.user_id == user)
            .map(|r| (r.kind.clone(), r.key.clone()))
            .collect()
    }
    fn count(&self) -> usize {
        self.shown.lock().unwrap().len()
    }
}

#[derive(Default)]
struct FakeMailer {
    sent: Mutex<Vec<(String, String, String)>>,
    failures_left: Mutex<usize>,
    tries: Mutex<usize>,
}

impl Mailer for FakeMailer {
    fn send(&self, to: &str, subject: &str, body: &str) -> Result<()> {
        *self.tries.lock().unwrap() += 1;
        let mut f = self.failures_left.lock().unwrap();
        if *f > 0 {
            *f -= 1;
            return Err(Error::Refused("The email was not sent: connection refused".into()));
        }
        self.sent.lock().unwrap().push((to.into(), subject.into(), body.into()));
        Ok(())
    }
}

struct FakeSource;

impl DigestSource for FakeSource {
    fn items(&self, _c: &Connection, _user: &str, since: Option<&str>) -> Result<Vec<DigestItem>> {
        Ok(vec![DigestItem {
            kind: "assigned".into(),
            text: format!("Maya assigned you WEB-9 Fix the footer (since {})", since.unwrap_or("ever")),
        }])
    }
}

fn add_person(path: &Path, name: &str, tz: &str, email: Option<&str>) -> String {
    let c = Connection::open(path).unwrap();
    let ws: String = c.query_row("SELECT id FROM workspace", [], |r| r.get(0)).unwrap();
    let id = crewline_core::clock::new_id();
    c.execute(
        "INSERT INTO user (id, workspace_id, name, colour, timezone, email, role, can_sign_in, disabled, created_at, updated_at)
         VALUES (?1, ?2, ?3, '#CFE0D8', ?4, ?5, 'member', ?6, 0, '2026-12-01T00:00:00.000Z', '2026-12-01T00:00:00.000Z')",
        rusqlite::params![id, ws, name, tz, email, email.is_some()],
    )
    .unwrap();
    id
}

fn sql(path: &Path, q: &str, p: impl rusqlite::Params) {
    Connection::open(path).unwrap().execute(q, p).unwrap();
}

fn project(ws: &common::Ws, key: &str) -> String {
    ws.svc
        .command(&ws.owner, None, |w| {
            project::create(
                w,
                &NewProject { key: key.into(), name: key.into(), colour: None, description: None, status: None },
            )
        })
        .unwrap()
}

fn task_for(ws: &common::Ws, project: &str, title: &str, rest: serde_json::Value) -> String {
    ws.svc
        .command(&ws.owner, None, |w| {
            task::create(w, project, &NewTask { title: title.into(), rest: rest.as_object().unwrap().clone() })
        })
        .unwrap()
}

fn sched(notifier: &Arc<FakeNotifier>, mailer: Option<&Arc<FakeMailer>>) -> Scheduler {
    let hooks = Hooks {
        notifier: Some(notifier.clone()),
        mailer: mailer.map(|m| m.clone() as Arc<dyn Mailer>),
        digest_source: Some(Arc::new(FakeSource)),
        base_url: Some("https://plan.example.com".into()),
        ..Default::default()
    };
    Scheduler::new(hooks).with(ReminderJob).with(DigestJob)
}

fn tick(s: &Scheduler, store: &Store, dir: &Path, at: &str) {
    for r in s.tick(store, dir, utc(at)) {
        assert!(r.error.is_none(), "{} failed: {:?}", r.job, r.error);
    }
}

#[test]
fn each_person_hears_at_eight_their_time_across_zones_and_dst() {
    let ws = common::workspace();
    let path = ws.path();
    let asha = ws.owner.user_id.clone().unwrap(); // Europe/London
    let maya = add_person(&path, "Maya", "America/New_York", None);
    let ravi = add_person(&path, "Ravi", "Asia/Kolkata", None);
    let tama = add_person(&path, "Tama", "Pacific/Auckland", None);
    let web = project(&ws, "WEB");
    task_for(&ws, &web, "Ravi's", json!({"deadline": "2026-12-19", "assignee_id": ravi})); // WEB-1
    task_for(&ws, &web, "Tama's", json!({"deadline": "2026-12-20", "assignee_id": tama})); // WEB-2
    task_for(&ws, &web, "Maya's spring", json!({"planned_end": "2027-03-15", "assignee_id": maya})); // WEB-3
    task_for(&ws, &web, "Asha's spring", json!({"deadline": "2027-03-29", "assignee_id": asha})); // WEB-4
    task_for(&ws, &web, "Maya's autumn", json!({"deadline": "2027-11-08", "assignee_id": maya})); // WEB-5
    // The deadline wins over the planned end.
    task_for(
        &ws,
        &web,
        "Deadline first",
        json!({"planned_end": "2026-12-19", "deadline": "2027-06-01", "assignee_id": ravi}),
    ); // WEB-6

    let n = Arc::new(FakeNotifier::default());
    let s = sched(&n, None);
    let store = ws.svc.store();
    let dir = ws.dir.path();
    let due_tomorrow = |k: &str| ("due_tomorrow".to_string(), k.to_string());
    let overdue = |k: &str| ("overdue".to_string(), k.to_string());

    // Kolkata, UTC+5:30: 8:00 on 18 Dec is 02:30 UTC.
    tick(&s, store, dir, "2026-12-18T02:29:00Z");
    assert!(n.of(&ravi).is_empty());
    tick(&s, store, dir, "2026-12-18T02:30:00Z");
    assert_eq!(n.of(&ravi), vec![due_tomorrow("WEB-1")]);
    assert_eq!(n.count(), 1, "nobody else is due yet");

    // Auckland, UTC+13 in December: 8:00 on 19 Dec is 19:00 UTC on the 18th.
    tick(&s, store, dir, "2026-12-18T18:59:00Z");
    assert!(n.of(&tama).is_empty());
    tick(&s, store, dir, "2026-12-18T19:00:00Z");
    assert_eq!(n.of(&tama), vec![due_tomorrow("WEB-2")]);

    // Ravi's task, due on the 19th, is overdue from his 8:00 on the 20th.
    tick(&s, store, dir, "2026-12-20T02:29:00Z");
    assert_eq!(n.of(&ravi).len(), 1);
    tick(&s, store, dir, "2026-12-20T02:30:00Z");
    assert_eq!(n.of(&ravi), vec![due_tomorrow("WEB-1"), overdue("WEB-1")]);

    // New York on 14 March 2027, the day the clocks go forward: 8:00 EDT is
    // 12:00 UTC, where the day before it was 13:00.
    tick(&s, store, dir, "2027-03-13T12:30:00Z");
    assert!(n.of(&maya).is_empty(), "7:30 EST on the 13th; and WEB-3 is not due on the 14th anyway");
    tick(&s, store, dir, "2027-03-14T11:59:00Z");
    assert!(n.of(&maya).is_empty(), "7:59 EDT");
    tick(&s, store, dir, "2027-03-14T12:00:00Z");
    assert_eq!(n.of(&maya), vec![due_tomorrow("WEB-3")]);

    // London on 28 March 2027 (BST starts): 8:00 BST is 07:00 UTC.
    tick(&s, store, dir, "2027-03-28T06:59:00Z");
    assert!(n.of(&asha).is_empty());
    tick(&s, store, dir, "2027-03-28T07:00:00Z");
    assert_eq!(n.of(&asha), vec![due_tomorrow("WEB-4")]);

    // New York on 7 November 2027 (back to EST): 8:00 is 13:00 UTC again.
    tick(&s, store, dir, "2027-11-07T12:59:00Z");
    assert!(!n.of(&maya).contains(&due_tomorrow("WEB-5")));
    tick(&s, store, dir, "2027-11-07T13:00:00Z");
    assert!(n.of(&maya).contains(&due_tomorrow("WEB-5")));

    // Everything is sent once, whatever the number of ticks.
    let all = n.shown.lock().unwrap().clone();
    let mut keys: Vec<_> = all.iter().map(|r| (r.user_id.clone(), r.kind.clone(), r.task_id.clone())).collect();
    let before = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), before, "a reminder was sent twice");
    // WEB-6's deadline is in June, so its planned end on 19 Dec never counted.
    assert!(all.iter().all(|r| r.key != "WEB-6" || r.due == "2027-06-01"));
    assert!(all.iter().any(|r| r.key == "WEB-6" && r.kind == "overdue"), "overdue by November");
}

#[test]
fn nothing_is_sent_twice_across_restarts() {
    let ws = common::workspace();
    let path = ws.path();
    let asha = ws.owner.user_id.clone().unwrap();
    sql(&path, "UPDATE user SET email = 'asha@example.com', can_sign_in = 1 WHERE id = ?1", [&asha]);
    let web = project(&ws, "WEB");
    task_for(&ws, &web, "Due tomorrow", json!({"deadline": "2026-12-19", "assignee_id": asha}));
    task_for(&ws, &web, "Late", json!({"deadline": "2026-12-10", "assignee_id": asha}));

    let n = Arc::new(FakeNotifier::default());
    let m = Arc::new(FakeMailer::default());
    {
        let s = sched(&n, Some(&m));
        tick(&s, ws.svc.store(), ws.dir.path(), "2026-12-18T09:00:00Z");
        tick(&s, ws.svc.store(), ws.dir.path(), "2026-12-18T09:05:00Z");
    }
    assert_eq!(n.count(), 2);
    assert_eq!(m.sent.lock().unwrap().len(), 1);

    // A restart: a new process opens the same file, with new hooks.
    let common::Ws { dir, lock, svc, .. } = ws;
    drop(svc);
    let store = Store::open(&path).unwrap();
    let n2 = Arc::new(FakeNotifier::default());
    let m2 = Arc::new(FakeMailer::default());
    let s2 = sched(&n2, Some(&m2));
    for at in ["2026-12-18T09:10:00Z", "2026-12-18T17:00:00Z", "2026-12-19T07:59:00Z"] {
        tick(&s2, &store, dir.path(), at);
    }
    assert_eq!(n2.count(), 0, "in-app reminders came back after a restart");
    assert!(m2.sent.lock().unwrap().is_empty(), "the digest went twice");

    // The next morning: a new digest, and the task due on the 19th is not
    // overdue yet; nothing else repeats.
    tick(&s2, &store, dir.path(), "2026-12-19T08:00:00Z");
    assert_eq!(n2.count(), 0);
    assert_eq!(m2.sent.lock().unwrap().len(), 1);

    // A crash after an email was claimed but before it went: never resent.
    store
        .write(|tx| {
            let m = Marker { user_id: &asha, kind: "digest", reference: "2026-12-20", channel: "email" };
            assert!(data::claim(tx, m, "2026-12-20T08:00:00.000Z")?);
            Ok(())
        })
        .unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    let m3 = Arc::new(FakeMailer::default());
    let s3 = sched(&n2, Some(&m3));
    tick(&s3, &store, dir.path(), "2026-12-20T08:01:00Z");
    assert!(m3.sent.lock().unwrap().is_empty());
    assert_eq!(*m3.tries.lock().unwrap(), 0);
    // The 20th's in-app reminders are separate from its email: "Due tomorrow"
    // became overdue on the 20th.
    assert_eq!(n2.of(&asha), vec![("overdue".to_string(), "WEB-1".to_string())]);
    drop(lock);
}

#[test]
fn a_failed_notification_rolls_back_its_marker() {
    let ws = common::workspace();
    let asha = ws.owner.user_id.clone().unwrap();
    let web = project(&ws, "WEB");
    task_for(&ws, &web, "Late", json!({"deadline": "2026-12-10", "assignee_id": asha}));
    let n = Arc::new(FakeNotifier::default());
    *n.fail.lock().unwrap() = true;
    let s = sched(&n, None);
    let ran = s.tick(ws.svc.store(), ws.dir.path(), utc("2026-12-18T09:00:00Z"));
    let r = ran.iter().find(|r| r.job == "reminders").unwrap();
    assert!(r.error.as_deref().unwrap_or("").contains("1 failed: WEB-1 for overdue"), "{r:?}");
    let markers: i64 =
        Connection::open(ws.path()).unwrap().query_row("SELECT count(*) FROM reminder_sent", [], |r| r.get(0)).unwrap();
    assert_eq!(markers, 0, "no notification, no marker");
    *n.fail.lock().unwrap() = false;
    tick(&s, ws.svc.store(), ws.dir.path(), "2026-12-18T09:05:00Z");
    assert_eq!(n.count(), 1, "tried again, and shown once");
}

#[test]
fn one_failing_reminder_holds_back_nobody_else() {
    let ws = common::workspace();
    let path = ws.path();
    let asha = ws.owner.user_id.clone().unwrap(); // Europe/London
    let maya = add_person(&path, "Maya", "Europe/London", None);
    let web = project(&ws, "WEB");
    task_for(&ws, &web, "Refused", json!({"deadline": "2026-12-19", "assignee_id": asha})); // WEB-1, due tomorrow
    task_for(&ws, &web, "Late", json!({"deadline": "2026-12-10", "assignee_id": asha})); // WEB-2, overdue
    task_for(&ws, &web, "Maya's", json!({"deadline": "2026-12-19", "assignee_id": maya})); // WEB-3
    let n = Arc::new(FakeNotifier::default());
    *n.refuse.lock().unwrap() = Some("WEB-1".into());
    let s = sched(&n, None);
    let store = ws.svc.store();
    let dir = ws.dir.path();

    let reminders = |at: &str| s.tick(store, dir, utc(at)).into_iter().find(|r| r.job == "reminders").unwrap();
    let r = reminders("2026-12-18T09:00:00Z");
    assert!(r.error.as_deref().unwrap_or("").contains("2 reminders shown, 1 failed: WEB-1"), "{r:?}");
    let mut shown: Vec<String> = n.shown.lock().unwrap().iter().map(|r| r.key.clone()).collect();
    shown.sort();
    assert_eq!(shown, vec!["WEB-2", "WEB-3"], "the others are shown");
    // It is tried again on every tick (doctor shows the error) and the
    // others are never shown twice.
    for m in ["09:05", "09:10", "09:15"] {
        let r = reminders(&format!("2026-12-18T{m}:00Z"));
        assert!(r.error.as_deref().unwrap_or("").contains("0 reminders shown, 1 failed: WEB-1"), "{r:?}");
    }
    assert_eq!(*n.refused.lock().unwrap(), 4);
    assert_eq!(n.count(), 2, "nothing shown twice");
    // Once the notifier takes it, it is shown, once.
    *n.refuse.lock().unwrap() = None;
    assert_eq!(reminders("2026-12-18T09:20:00Z").error, None);
    assert_eq!(n.count(), 3);
    assert_eq!(reminders("2026-12-18T09:25:00Z").done, 0);
}

#[test]
fn switches_done_tasks_moved_dates_and_disabled_people() {
    let ws = common::workspace();
    let path = ws.path();
    let asha = ws.owner.user_id.clone().unwrap();
    let ravi = add_person(&path, "Ravi", "Europe/London", Some("ravi@example.com"));
    let web = project(&ws, "WEB");
    let late = task_for(&ws, &web, "Late", json!({"deadline": "2026-12-10", "assignee_id": asha}));
    let done = task_for(&ws, &web, "Done already", json!({"deadline": "2026-12-10", "assignee_id": asha}));
    ws.svc
        .command(&ws.owner, None, |w| task::update(w, &done, json!({"status": "done"}).as_object().unwrap()))
        .unwrap();
    let deleted = task_for(&ws, &web, "Deleted", json!({"deadline": "2026-12-10", "assignee_id": asha}));
    ws.svc.command(&ws.owner, None, |w| task::delete(w, &deleted)).unwrap();
    task_for(&ws, &web, "Nobody's", json!({"deadline": "2026-12-10"}));
    task_for(&ws, &web, "Ravi's", json!({"deadline": "2026-12-19", "assignee_id": ravi}));

    // Asha turns overdue reminders off; Ravi is disabled.
    ws.svc.store().write(|tx| data::set_enabled(tx, &asha, "overdue", false, "2026-12-18T00:00:00.000Z")).unwrap();
    sql(&path, "UPDATE user SET disabled = 1 WHERE id = ?1", [&ravi]);

    let n = Arc::new(FakeNotifier::default());
    let m = Arc::new(FakeMailer::default());
    let s = sched(&n, Some(&m));
    tick(&s, ws.svc.store(), ws.dir.path(), "2026-12-18T09:00:00Z");
    assert_eq!(n.count(), 0, "off, done, deleted, unassigned on a server, or disabled");
    assert!(m.sent.lock().unwrap().is_empty());

    // On again: the late task shows. Then its deadline moves, and moves past
    // again: a new due date is a new reminder.
    ws.svc.store().write(|tx| data::set_enabled(tx, &asha, "overdue", true, "2026-12-18T00:00:00.000Z")).unwrap();
    tick(&s, ws.svc.store(), ws.dir.path(), "2026-12-18T09:05:00Z");
    assert_eq!(n.of(&asha), vec![("overdue".to_string(), "WEB-1".to_string())]);
    ws.svc
        .command(&ws.owner, None, |w| task::update(w, &late, json!({"deadline": "2026-12-12"}).as_object().unwrap()))
        .unwrap();
    tick(&s, ws.svc.store(), ws.dir.path(), "2026-12-18T09:10:00Z");
    assert_eq!(n.count(), 2);
    let dues: Vec<String> = n.shown.lock().unwrap().iter().map(|r| r.due.clone()).collect();
    assert_eq!(dues, vec!["2026-12-10", "2026-12-12"]);
}

#[test]
fn the_digest_goes_once_a_day_and_retries_a_failing_server() {
    let ws = common::workspace();
    let path = ws.path();
    let asha = ws.owner.user_id.clone().unwrap();
    sql(&path, "UPDATE user SET email = 'asha@example.com', can_sign_in = 1 WHERE id = ?1", [&asha]);
    let quiet = add_person(&path, "Quiet", "Europe/London", Some("quiet@example.com"));
    // An email from a moved desktop workspace, but no sign-in yet: no mail.
    let unjoined = add_person(&path, "Unjoined", "Europe/London", Some("unjoined@example.com"));
    sql(&path, "UPDATE user SET can_sign_in = 0 WHERE id = ?1", [&unjoined]);
    let web = project(&ws, "WEB");
    task_for(&ws, &web, "Sign the lease", json!({"deadline": "2026-12-19", "assignee_id": asha}));
    task_for(&ws, &web, "Content audit", json!({"planned_end": "2026-12-15", "assignee_id": asha}));
    ws.svc.store().write(|tx| data::set_enabled(tx, &quiet, "digest", false, "2026-12-18T00:00:00.000Z")).unwrap();

    let n = Arc::new(FakeNotifier::default());
    let m = Arc::new(FakeMailer::default());
    *m.failures_left.lock().unwrap() = 2;
    let s = sched(&n, Some(&m));
    let store = ws.svc.store();
    let dir = ws.dir.path();

    // Before 8:00 no digest goes, not even yesterday's: it would arrive at
    // whatever hour this is.
    tick(&s, store, dir, "2026-12-18T07:59:00Z");
    assert_eq!(*m.tries.lock().unwrap(), 0);
    // At 8:00 the 18th's digest fails (try 1), fails again on the next tick
    // (try 2), and goes on the third.
    tick(&s, store, dir, "2026-12-18T08:00:00Z");
    tick(&s, store, dir, "2026-12-18T08:05:00Z");
    assert!(m.sent.lock().unwrap().is_empty());
    tick(&s, store, dir, "2026-12-18T08:10:00Z");
    let sent = m.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let (to, subject, body) = &sent[0];
    assert_eq!(to, "asha@example.com");
    assert_eq!(subject, "Crewline (Northwind Studio): 1 overdue, 1 due tomorrow, 1 update");
    assert!(body.contains("Your Crewline digest for Friday 18 December 2026."), "{body}");
    assert!(body.contains("WEB-2  Content audit (due Tue 15 Dec)  https://plan.example.com/t/WEB-2"), "{body}");
    assert!(body.contains("WEB-1  Sign the lease  https://plan.example.com/t/WEB-1"), "{body}");
    assert!(body.contains("Maya assigned you WEB-9 Fix the footer (since ever)"), "{body}");

    // Quiet switched the digest off, Unjoined has not joined, and Asha
    // gets nothing more today.
    tick(&s, store, dir, "2026-12-18T20:00:00Z");
    assert_eq!(m.sent.lock().unwrap().len(), 1);
    assert!(sent.iter().all(|(to, _, _)| to == "asha@example.com"));

    // Nothing was ever claimed for the 17th.
    let old: i64 = store
        .read(|c| Ok(c.query_row("SELECT count(*) FROM reminder_sent WHERE ref = '2026-12-17'", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(old, 0);
    // The next morning's digest lists what happened since this one.
    tick(&s, store, dir, "2026-12-19T08:00:00Z");
    let sent = m.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert!(sent[1].2.contains("since 2026-12-18T08:10:00.000Z"), "{}", sent[1].2);
    assert_eq!(*m.tries.lock().unwrap(), 4);
}

#[test]
fn a_failing_server_is_given_up_after_three_tries() {
    let ws = common::workspace();
    let path = ws.path();
    let asha = ws.owner.user_id.clone().unwrap();
    sql(&path, "UPDATE user SET email = 'asha@example.com', can_sign_in = 1 WHERE id = ?1", [&asha]);
    let web = project(&ws, "WEB");
    task_for(&ws, &web, "Late", json!({"deadline": "2026-12-10", "assignee_id": asha}));
    let n = Arc::new(FakeNotifier::default());
    let m = Arc::new(FakeMailer::default());
    *m.failures_left.lock().unwrap() = 10;
    let s = sched(&n, Some(&m));
    for i in 0..6 {
        let at = format!("2026-12-18T09:{:02}:00Z", i * 5);
        let ran = s.tick(ws.svc.store(), ws.dir.path(), utc(&at));
        assert!(ran.iter().all(|r| r.error.is_none()));
    }
    assert_eq!(*m.tries.lock().unwrap(), 3);
    assert!(m.sent.lock().unwrap().is_empty());
}

#[test]
fn a_task_is_never_due_tomorrow_on_its_due_date() {
    // Closed all of the 18th, opened at 07:30 on the 19th, the day the task
    // is due: yesterday's slot would have called it "due tomorrow".
    let ws = common::workspace();
    let asha = ws.owner.user_id.clone().unwrap();
    let web = project(&ws, "WEB");
    task_for(&ws, &web, "Sign the lease", json!({"deadline": "2026-12-19", "assignee_id": asha}));
    let n = Arc::new(FakeNotifier::default());
    let s = sched(&n, None);
    for at in ["2026-12-19T07:30:00Z", "2026-12-19T08:00:00Z", "2026-12-19T23:00:00Z"] {
        tick(&s, ws.svc.store(), ws.dir.path(), at);
    }
    assert_eq!(n.count(), 0, "{:?}", n.shown.lock().unwrap());
    tick(&s, ws.svc.store(), ws.dir.path(), "2026-12-20T07:59:00Z");
    assert_eq!(n.count(), 0, "not overdue before the 20th's slot");
    tick(&s, ws.svc.store(), ws.dir.path(), "2026-12-20T08:00:00Z");
    assert_eq!(n.of(&asha), vec![("overdue".to_string(), "WEB-1".to_string())]);
}
