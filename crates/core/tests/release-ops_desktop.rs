//! The desktop scheduler (plan, M5: "After two days closed, relaunching the
//! desktop app writes a backup and shows an overdue reminder"): a daily
//! backup at launch keeping 14, and reminders with catch-up on launch.

mod common;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use rusqlite::Transaction;
use serde_json::json;
use teambrew_core::error::Result;
use teambrew_core::features::release_ops::desktop;
use teambrew_core::features::release_ops::jobs::{Hooks, Notifier, Reminder, Scheduler};
use teambrew_core::ops::doctor::{self, Level};
use teambrew_core::service::project::{self, NewProject};
use teambrew_core::service::task::{self, NewTask};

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
        // Both names: archives from before the rename to Teambrew too.
        .filter(|n| (n.starts_with("teambrew-backup-") || n.starts_with("crewline-backup-")) && n.ends_with(".tar"))
        .collect();
    // By time: both prefixes are 16 characters long.
    v.sort_by(|a, b| a[16..].cmp(&b[16..]));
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
    let m = teambrew_core::ops::backup::extract(&dir.join("backups").join(&kept[13]), &scratch.path().join("c.db"))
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
    let checks = teambrew_core::features::release_ops::doctor::checks(dir);
    let age = checks.iter().find(|c| c.name == "backup age").unwrap();
    assert_eq!(age.level, Level::Warn);
    assert!(age.detail.contains("2 days ago"), "{}", age.detail);
}

#[test]
fn no_backup_before_the_workspace_is_set_up() {
    let d = tempfile::tempdir().unwrap();
    teambrew_core::config::prepare_data_dir(d.path()).unwrap();
    let lock = teambrew_core::ops::DataLock::try_acquire(d.path()).unwrap();
    let store = match teambrew_core::ops::upgrade::open_desktop(&lock).unwrap() {
        teambrew_core::ops::upgrade::Opened::Ready { store, .. } => store,
        _ => panic!(),
    };
    let sched = desktop::scheduler(Hooks::default());
    let r = desktop::on_launch(&sched, &store, d.path(), Utc::now());
    assert!(!r.backup_written());
    assert!(r.ran.iter().all(|x| x.error.is_none()), "{:?}", r.ran);
    assert!(backups(d.path()).is_empty());
}

fn set_mtime(p: &Path, t: std::time::SystemTime) {
    let f = if p.is_dir() { fs::File::open(p) } else { fs::OpenOptions::new().write(true).open(p) }.unwrap();
    f.set_modified(t).unwrap();
}

fn backup_only(free_bytes: fn(&Path) -> Option<u64>) -> Scheduler {
    Scheduler::new(Hooks::default()).with(desktop::DesktopBackupJob { free_bytes })
}

fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

#[test]
fn a_failed_backup_waits_hours_not_a_tick_and_doctor_says_so() {
    if is_root() {
        eprintln!("skipped: root writes into a read-only folder");
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let ws = common::workspace();
    let dir = ws.dir.path().to_path_buf();
    let store = ws.svc.store();
    let s = backup_only(|_| None);
    let folder = dir.join("backups");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    let t0 = Utc::now();

    let r = s.tick(store, &dir, t0).remove(0);
    assert!(r.error.is_some(), "{r:?}");
    // The next ticks do not try again: no full copy every five minutes.
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    for m in [5, 60, 175] {
        let r = s.tick(store, &dir, t0 + Duration::minutes(m)).remove(0);
        assert_eq!((r.done, r.error.as_deref()), (0, None), "{r:?}");
        assert!(r.note.as_deref().unwrap_or("").contains("the next try is after"), "{r:?}");
    }
    assert!(backups(&dir).is_empty());
    let checks = teambrew_core::features::release_ops::doctor::checks_at(&dir, t0 + Duration::minutes(10));
    let failed = checks.iter().find(|c| c.name == "daily backup").expect("doctor names the failed backup");
    assert_eq!(failed.level, Level::Warn);
    assert!(failed.detail.contains("failed"), "{failed:?}");

    // Three hours on, it tries again, and the warning goes.
    let r = s.tick(store, &dir, t0 + desktop::BACKUP_RETRY).remove(0);
    assert_eq!((r.done, r.error.as_deref()), (1, None), "{r:?}");
    assert_eq!(backups(&dir).len(), 1);
    let checks = teambrew_core::features::release_ops::doctor::checks_at(&dir, t0 + Duration::hours(4));
    assert!(checks.iter().all(|c| c.name != "daily backup"), "{checks:?}");
    // Nothing a failed attempt wrote is left.
    let hidden: Vec<_> = fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(hidden.is_empty(), "{hidden:?}");
}

#[test]
fn no_backup_starts_without_room_for_it() {
    let ws = common::workspace();
    let dir = ws.dir.path().to_path_buf();
    let r = backup_only(|_| Some(10 * 1024 * 1024)).tick(ws.svc.store(), &dir, Utc::now()).remove(0);
    let e = r.error.expect("refused");
    assert!(e.contains("Not enough free space for today's backup: 10 MB free"), "{e}");
    assert_eq!(fs::read_dir(dir.join("backups")).unwrap().count(), 0, "nothing was written");
    // The rule: room for the copy and the archive, and 64 MB to spare.
    assert_eq!(desktop::backup_space_needed(100 * 1024 * 1024), 264 * 1024 * 1024);
}

#[test]
fn what_an_interrupted_backup_left_is_removed_and_never_counted() {
    let ws = common::workspace();
    let dir = ws.dir.path().to_path_buf();
    let folder = dir.join("backups");
    let now = Utc::now();
    for i in 0..14 {
        let old = now - Duration::days(30 + i);
        fs::write(folder.join(format!("crewline-backup-{}.tar", stamp(old))), b"old").unwrap();
    }
    // A crash left these, long ago.
    let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    let stale = [".crewline-backup-20200913T122640000Z.db.tmp", "crewline-backup-20200913T122640000Z.tar.tmp"];
    for n in stale {
        fs::write(folder.join(n), vec![0u8; 4096]).unwrap();
        set_mtime(&folder.join(n), long_ago);
    }
    // A `teambrew backup` writing right now: left alone, and not a backup.
    let busy = format!("crewline-backup-{}.tar.tmp", stamp(now - Duration::minutes(1)));
    fs::write(folder.join(&busy), b"half an archive").unwrap();

    let r = backup_only(|_| None).tick(ws.svc.store(), &dir, now).remove(0);
    assert_eq!((r.done, r.error.as_deref()), (1, None), "{r:?}");
    for n in stale {
        assert!(!folder.join(n).exists(), "{n} was left");
    }
    assert!(folder.join(&busy).exists());
    let kept = backups(&dir);
    assert_eq!(kept.len(), 14, "fourteen real backups: {kept:?}");
    assert!(r.note.as_deref().unwrap().ends_with(&kept[13]), "the new one is kept: {kept:?}");
}

#[test]
fn a_backup_that_fails_leaves_nothing_behind() {
    let ws = common::workspace();
    let dir = ws.dir.path();
    let leftovers = |d: &Path| -> Vec<String> {
        fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("-backup-") || n.ends_with(".tmp"))
            .collect()
    };
    // The archive can't be made (something is in the way of its temp file),
    // after the database copy was written.
    let out = tempfile::tempdir().unwrap();
    fs::create_dir(out.path().join("b.tar.tmp")).unwrap();
    assert!(teambrew_core::ops::backup::backup(dir, Some(&out.path().join("b.tar"))).is_err());
    assert_eq!(leftovers(out.path()), vec!["b.tar.tmp".to_string()], "only what was in the way");
    // The archive was written but can't take its name.
    let out = tempfile::tempdir().unwrap();
    fs::create_dir(out.path().join("b.tar")).unwrap();
    assert!(teambrew_core::ops::backup::backup(dir, Some(&out.path().join("b.tar"))).is_err());
    assert!(leftovers(out.path()).is_empty(), "{:?}", leftovers(out.path()));
}
