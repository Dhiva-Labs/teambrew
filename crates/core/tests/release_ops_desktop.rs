//! The desktop scheduler (plan, M5: "After two days closed, relaunching the
//! desktop app writes a backup and shows an overdue reminder"): a daily
//! backup at launch keeping 14, and reminders with catch-up on launch.

mod common;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use crewline_core::error::Result;
use crewline_core::features::release_ops::desktop;
use crewline_core::features::release_ops::jobs::{Hooks, Notifier, Reminder};
use crewline_core::ops::doctor::{self, Level};
use crewline_core::service::project::{self, NewProject};
use crewline_core::service::task::{self, NewTask};
use rusqlite::Transaction;
use serde_json::json;

#[derive(Default)]
struct Shown(Mutex<Vec<Reminder>>);

impl Notifier for Shown {
    fn notify(&self, _tx: &Transaction<'_>, r: &Reminder) -> Result<()> {
        self.0.lock().unwrap().push(r.clone());
        Ok(())
    }
}

fn backups(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir.join("backups"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with("crewline-backup-") && n.ends_with(".tar"))
        .collect();
    v.sort();
    v
}

fn stamp(t: DateTime<Utc>) -> String {
    t.format("%Y%m%dT%H%M%S%.3fZ").to_string().replace('.', "")
}

#[test]
fn after_two_days_closed_a_launch_writes_a_backup_and_shows_an_overdue_reminder() {
    let ws = common::workspace(); // Europe/London
    let dir = ws.dir.path().to_path_buf();
    let owner = ws.owner.user_id.clone().unwrap();
    let now = Utc::now();
    let today = now.with_timezone(&chrono_tz::Europe::London).date_naive();
    let web = ws
        .svc
        .command(&ws.owner, None, |w| {
            project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )
        })
        .unwrap();
    // Nobody is assigned: on a desktop kept to itself, it is the owner's.
    let due = (today - Duration::days(2)).to_string();
    ws.svc
        .command(&ws.owner, None, |w| {
            task::create(
                w,
                &web,
                &NewTask {
                    title: "Send the invoice".into(),
                    rest: json!({"deadline": due}).as_object().unwrap().clone(),
                },
            )
        })
        .unwrap();

    let shown = Arc::new(Shown::default());
    let sched = desktop::scheduler(Hooks { notifier: Some(shown.clone()), ..Default::default() });

    // The last time the app was open, two days ago: a backup, and the task
    // was not overdue yet.
    let then = now - Duration::days(2);
    let r = desktop::on_launch(&sched, ws.svc.store(), &dir, then);
    assert!(r.backup_written());
    assert!(shown.0.lock().unwrap().iter().all(|r| r.kind != "overdue"), "not overdue two days ago");
    // That backup carries the time it was taken then.
    let made = backups(&dir);
    assert_eq!(made.len(), 1);
    fs::rename(
        dir.join("backups").join(&made[0]),
        dir.join("backups").join(format!("crewline-backup-{}.tar", stamp(then))),
    )
    .unwrap();
    // Older backups, to check that 14 are kept.
    for i in 0..14 {
        let old = then - Duration::days(30 + i);
        fs::write(dir.join("backups").join(format!("crewline-backup-{}.tar", stamp(old))), b"old").unwrap();
    }
    let shown_before = shown.0.lock().unwrap().len();

    // Closed for two days, then opened again.
    let r = desktop::on_launch(&sched, ws.svc.store(), &dir, now);
    assert!(r.backup_written(), "{:?}", r.ran);
    assert_eq!(r.reminders_shown(), 1, "{:?}", r.ran);
    let new: Vec<Reminder> = shown.0.lock().unwrap()[shown_before..].to_vec();
    assert_eq!(new.len(), 1);
    assert_eq!(
        (new[0].kind.as_str(), new[0].key.as_str(), new[0].user_id.as_str()),
        ("overdue", "WEB-1", owner.as_str())
    );
    assert_eq!(new[0].due, due);
    let kept = backups(&dir);
    assert_eq!(kept.len(), 14, "{kept:?}");
    assert!(kept[12].contains(&stamp(then)[..8]), "the backup from two days ago is kept: {kept:?}");
    let scratch = tempfile::tempdir().unwrap();
    let m = crewline_core::ops::backup::extract(&dir.join("backups").join(&kept[13]), &scratch.path().join("c.db"))
        .unwrap();
    assert!(m.file.events > 0, "the new backup is a real one");

    // A second launch the same day: no second backup, no second reminder.
    let r = desktop::on_launch(&sched, ws.svc.store(), &dir, now + Duration::seconds(1));
    assert!(!r.backup_written());
    assert_eq!(r.reminders_shown(), 0);
    assert_eq!(backups(&dir), kept);

    // doctor sees the fresh backup and the scheduler's runs.
    let checks = doctor::run(&dir);
    let find = |n: &str| checks.iter().find(|c| c.name == n).unwrap_or_else(|| panic!("no {n} check: {checks:?}"));
    assert_eq!(find("backup age").level, Level::Ok, "{:?}", find("backup age"));
    assert_eq!(find("backups folder").level, Level::Ok);
    assert!(find("scheduler").detail.contains("desktop_backup"), "{:?}", find("scheduler"));
}

#[test]
fn doctor_warns_after_48_hours_without_a_backup() {
    let ws = common::workspace();
    let dir = ws.dir.path();
    let old = Utc::now() - Duration::hours(60);
    fs::write(dir.join("backups").join(format!("crewline-backup-{}.tar", stamp(old))), b"x").unwrap();
    let checks = crewline_core::features::release_ops::doctor::checks(dir);
    let age = checks.iter().find(|c| c.name == "backup age").unwrap();
    assert_eq!(age.level, Level::Warn);
    assert!(age.detail.contains("2 days ago"), "{}", age.detail);
}

#[test]
fn no_backup_before_the_workspace_is_set_up() {
    let d = tempfile::tempdir().unwrap();
    crewline_core::config::prepare_data_dir(d.path()).unwrap();
    let lock = crewline_core::ops::DataLock::try_acquire(d.path()).unwrap();
    let store = match crewline_core::ops::upgrade::open_desktop(&lock).unwrap() {
        crewline_core::ops::upgrade::Opened::Ready { store, .. } => store,
        _ => panic!(),
    };
    let sched = desktop::scheduler(Hooks::default());
    let r = desktop::on_launch(&sched, &store, d.path(), Utc::now());
    assert!(!r.backup_written());
    assert!(r.ran.iter().all(|x| x.error.is_none()), "{:?}", r.ran);
    assert!(backups(d.path()).is_empty());
}
