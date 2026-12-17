//! Upgrades and restores (plan, 9.5, 9.6 and section 10):
//! - a database from the previous build upgrades and leaves a snapshot
//! - a database from a newer build is refused, with an offer to restore
//! - backups restore, and every file from outside is checked as hostile

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use crewline_core::db::{self, migrate};
use crewline_core::ops::{self, DataLock, backup, restore, upgrade};
use crewline_core::service::{Service, query};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures").join(name)
}

fn dir_with(file: &Path) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    crewline_core::config::prepare_data_dir(d.path()).unwrap();
    fs::copy(file, d.path().join("crewline.db")).unwrap();
    d
}

fn events(c: &rusqlite::Connection) -> Vec<(i64, String, String)> {
    c.prepare("SELECT seq, id, changes FROM activity_event ORDER BY seq")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn the_previous_builds_database_upgrades_and_leaves_a_snapshot() {
    let d = dir_with(&fixture("schema1.db"));
    let before = events(&db::connect_untrusted(&fixture("schema1.db")).unwrap());
    assert!(!before.is_empty());

    let lock = DataLock::try_acquire(d.path()).unwrap();
    let store = match upgrade::open_desktop(&lock).unwrap() {
        upgrade::Opened::Ready { store, upgraded } => {
            assert_eq!(upgraded, Some((1, migrate::LATEST)));
            store
        }
        _ => panic!("should open"),
    };
    // The snapshot holds the file as it was, at schema 1.
    let snaps = ops::list_snapshots(d.path());
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].kind, "pre-upgrade");
    assert_eq!(snaps[0].info.schema, 1);
    assert_eq!(snaps[0].info.head_seq, before.last().unwrap().0);

    // The log came through untouched, and the data reads at the new schema.
    store
        .read(|c| {
            assert_eq!(migrate::user_version(c)?, migrate::LATEST);
            assert_eq!(events(c), before);
            let tasks = query::tasks(c, &query::project(c, "WEB")?.id, true)?;
            assert!(tasks.iter().all(|t| t.labels == serde_json::json!([])));
            Ok(())
        })
        .unwrap();
    // New events go after the old head.
    let svc = Service::new(std::sync::Arc::new(store));
    let owner = svc.store().read(|c| Ok(query::owner(c)?.unwrap().id)).unwrap();
    let actor =
        crewline_core::service::Actor { user_id: Some(owner), via: crewline_core::service::Via::App, agent: None };
    let web = svc.store().read(|c| Ok(query::project(c, "WEB")?.id)).unwrap();
    let out = svc
        .command_outcome(&actor, None, |w| {
            crewline_core::service::label::create(
                w,
                &web,
                &crewline_core::service::label::NewLabel { name: "Launch".into(), colour: None },
            )
        })
        .unwrap();
    assert!(out.events[0] > before.last().unwrap().0);
}

#[test]
fn a_newer_database_is_refused_with_an_offer_to_restore() {
    // Upgrade the fixture (leaving a pre-upgrade snapshot), then pretend a
    // newer build moved the file on to a schema this build does not know.
    let d = dir_with(&fixture("schema1.db"));
    {
        let lock = DataLock::try_acquire(d.path()).unwrap();
        assert!(matches!(upgrade::open_desktop(&lock).unwrap(), upgrade::Opened::Ready { .. }));
    }
    let c = db::connect(&d.path().join("crewline.db")).unwrap();
    c.execute_batch("CREATE TABLE from_the_future (x); PRAGMA user_version = 99;").unwrap();
    drop(c);

    let lock = DataLock::try_acquire(d.path()).unwrap();
    let offers = match upgrade::open_desktop(&lock).unwrap() {
        upgrade::Opened::Newer { file, program, offers } => {
            assert_eq!((file, program), (99, migrate::LATEST));
            offers
        }
        _ => panic!("a newer file must be refused"),
    };
    assert_eq!(offers.len(), 1);
    assert_eq!(offers[0].info.schema, 1);
    // Nothing was changed.
    let c = db::connect_untrusted(&d.path().join("crewline.db")).unwrap();
    assert_eq!(migrate::user_version(&c).unwrap(), 99);
    drop(c);

    // The offer: restore the matching snapshot. It says what is lost.
    let prepared = restore::prepare(d.path(), restore::Source::PreUpgrade).unwrap();
    assert!(prepared.summary().contains("Changes after it are lost"), "{}", prepared.summary());
    let report = restore::commit(&lock, prepared).unwrap();
    assert_eq!(report.schema, 1);
    // The newer file is kept, not erased.
    let kept = report.previous_kept_as.unwrap();
    assert_eq!(migrate::user_version(&db::connect_untrusted(&kept).unwrap()).unwrap(), 99);
    // And the app opens again, upgrading the restored snapshot.
    assert!(matches!(upgrade::open_desktop(&lock).unwrap(), upgrade::Opened::Ready { upgraded: Some((1, _)), .. }));
}

#[test]
fn a_backup_restores_and_says_what_is_lost() {
    let ws = common::workspace();
    let report = backup::backup(ws.dir.path(), None).unwrap();
    assert!(report.path.starts_with(ws.dir.path().join("backups")));
    let head = report.manifest.file.head_seq;
    // Two more changes after the backup.
    ws.svc
        .command(&ws.owner, None, |w| {
            crewline_core::service::project::create(
                w,
                &crewline_core::service::project::NewProject {
                    key: "LATE".into(),
                    name: "After the backup".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )
        })
        .unwrap();
    let path = ws.path();
    let common::Ws { dir, lock, svc, .. } = ws;
    drop(svc);
    let prepared = restore::prepare(dir.path(), restore::Source::File(report.path.clone())).unwrap();
    assert_eq!(prepared.events_lost, Some(1));
    assert!(prepared.summary().contains("1 event will be dropped"), "{}", prepared.summary());
    restore::commit(&lock, prepared).unwrap();
    let c = db::connect(&path).unwrap();
    assert_eq!(ops::file_info(&c).unwrap().head_seq, head);
    assert!(
        !dir.path().join("crewline.db-wal").exists()
            || fs::metadata(dir.path().join("crewline.db-wal")).unwrap().len() == 0
    );
}

#[test]
fn files_from_outside_are_checked_as_hostile() {
    let t = tempfile::tempdir().unwrap();
    // Not SQLite at all.
    let junk = t.path().join("junk.db");
    fs::write(&junk, b"SQLite format 3\0 but not really").unwrap();
    assert!(restore::check_hostile(&junk, "desktop").is_err());
    // An extra view hidden in the schema.
    let sneaky = t.path().join("sneaky.db");
    fs::copy(fixture("schema1.db"), &sneaky).unwrap();
    rusqlite::Connection::open(&sneaky).unwrap().execute_batch("CREATE VIEW v AS SELECT 1").unwrap();
    let e = restore::check_hostile(&sneaky, "desktop").unwrap_err().to_string();
    assert!(e.contains("unexpected view v"), "{e}");
    // The append-only trigger removed.
    let open_log = t.path().join("open-log.db");
    fs::copy(fixture("schema1.db"), &open_log).unwrap();
    rusqlite::Connection::open(&open_log).unwrap().execute_batch("DROP TRIGGER activity_event_no_delete").unwrap();
    assert!(restore::check_hostile(&open_log, "desktop").is_err());
    // A server-mode file is refused by the desktop.
    let server = t.path().join("server.db");
    fs::copy(fixture("schema1.db"), &server).unwrap();
    rusqlite::Connection::open(&server).unwrap().execute_batch("UPDATE instance SET mode = 'server'").unwrap();
    let e = restore::check_hostile(&server, "desktop").unwrap_err().to_string();
    assert!(e.contains("server workspace"), "{e}");
    // The fixture itself passes.
    restore::check_hostile(&fixture("schema1.db"), "desktop").unwrap();
}

#[test]
fn a_second_program_cannot_take_the_lock() {
    let d = tempfile::tempdir().unwrap();
    let _held = DataLock::try_acquire(d.path()).unwrap();
    assert!(DataLock::try_acquire(d.path()).is_err());
    assert!(DataLock::held_elsewhere(d.path()));
}
