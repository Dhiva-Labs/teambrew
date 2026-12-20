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

/// Every release's database (tests/fixtures/schemaN.db: schema 1 from
/// before M0's labels, schema 2 written by the M0 release, 1a52a52) upgrades
/// through every step to the latest, leaving a snapshot of the file as it
/// was, with its log untouched and every slice's tables in place.
#[test]
fn every_releases_database_upgrades_to_the_latest_with_a_snapshot() {
    let mut found = Vec::new();
    for e in fs::read_dir(fixture("")).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if let Some(n) =
            name.strip_prefix("schema").and_then(|r| r.strip_suffix(".db")).and_then(|n| n.parse::<i64>().ok())
        {
            found.push((n, e.path()));
        }
    }
    found.sort();
    assert!(found.iter().any(|(n, _)| *n == 2), "the M0 release's schema-2 fixture is kept: {found:?}");
    for (schema, file) in found {
        let original = db::connect_untrusted(&file).unwrap();
        assert_eq!(migrate::user_version(&original).unwrap(), schema, "{}", file.display());
        let before = events(&original);
        drop(original);
        let d = dir_with(&file);
        let lock = DataLock::try_acquire(d.path()).unwrap();
        let store = match upgrade::open_desktop(&lock).unwrap() {
            upgrade::Opened::Ready { store, upgraded } => {
                let want = if schema < migrate::LATEST { Some((schema, migrate::LATEST)) } else { None };
                assert_eq!(upgraded, want, "{}", file.display());
                store
            }
            _ => panic!("{} should open", file.display()),
        };
        let snaps = ops::list_snapshots(d.path());
        if schema < migrate::LATEST {
            assert_eq!(snaps.len(), 1, "{}", file.display());
            assert_eq!((snaps[0].kind.as_str(), snaps[0].info.schema), ("pre-upgrade", schema));
        } else {
            assert!(snaps.is_empty(), "{}", file.display());
        }
        store
            .read(|c| {
                assert_eq!(migrate::user_version(c)?, migrate::LATEST);
                assert_eq!(events(c), before, "the log came through untouched");
                // Each slice's step is there: server, moves, team, calendar, ai.
                for table in [
                    "credential",
                    "session",
                    "notification",
                    "revert_link",
                    "feed_token",
                    "api_token",
                    "task_fts",
                    "drive_file",
                    "google_drive",
                    "drive_backup",
                    "access_request",
                    "follow_up",
                ] {
                    let n: i64 =
                        c.query_row("SELECT count(*) FROM sqlite_master WHERE name = ?1", [table], |r| r.get(0))?;
                    assert_eq!(n, 1, "{table} after upgrading {}", file.display());
                }
                let imported: i64 = c.query_row("SELECT count(imported_at) FROM activity_event", [], |r| r.get(0))?;
                assert_eq!(imported, 0, "old events are native, not imported");
                // Tasks read at the new schema, with the shared columns' defaults.
                let tasks = query::tasks(c, &query::project(c, "WEB")?.id, true)?;
                assert!(!tasks.is_empty());
                assert!(tasks.iter().all(|t| t.assignee_id.is_none() && t.watchers == serde_json::json!([])));
                // Step 17's columns read as their defaults: no reviewer, not
                // blocked, no review required, default permissions.
                assert!(tasks.iter().all(|t| t.reviewer_id.is_none() && t.blocked_reason.is_none()));
                assert!(!query::project(c, "WEB")?.require_review);
                let perms = crewline_core::features::server::roles::permissions(c)?;
                assert!(
                    perms.iter().all(|(a, who)| who.iter().map(String::as_str).eq(a.default_who().iter().copied()))
                );
                // Step 18's two-way Google columns are there.
                for (table, col) in [
                    ("google_link", "two_way"),
                    ("google_link", "sync_token"),
                    ("google_link", "last_pull_at"),
                    ("google_event", "pushed_start"),
                    ("google_event", "pushed_end"),
                ] {
                    let n: i64 = c.query_row(
                        &format!("SELECT count(*) FROM pragma_table_info('{table}') WHERE name = ?1"),
                        [col],
                        |r| r.get(0),
                    )?;
                    assert_eq!(n, 1, "{table}.{col} after upgrading {}", file.display());
                }
                // The search index was filled from the tasks already there.
                let hits = crewline_core::features::ai::search::search(
                    c,
                    &crewline_core::features::ai::search::Filter {
                        text: Some("wireframes".into()),
                        ..Default::default()
                    },
                    None,
                    0,
                    10,
                )?;
                assert_eq!(hits.len(), 1, "{}", file.display());
                if schema >= 2 {
                    // M0's labels came through, on their task.
                    let wire = tasks.iter().find(|t| t.title == "Wireframes").unwrap();
                    assert_eq!(wire.labels.as_array().map(Vec::len), Some(1));
                }
                Ok(())
            })
            .unwrap();
        // And it takes new changes after its old head, through every slice.
        let svc = Service::new(std::sync::Arc::new(store));
        let owner = svc.store().read(|c| Ok(query::owner(c)?.unwrap().id)).unwrap();
        let actor =
            crewline_core::service::Actor { user_id: Some(owner), via: crewline_core::service::Via::App, agent: None };
        let wire = svc
            .store()
            .read(|c| Ok(c.query_row("SELECT id FROM task WHERE title = 'Wireframes'", [], |r| r.get::<_, String>(0))?))
            .unwrap();
        let out = svc
            .command_outcome(&actor, None, |w| {
                crewline_core::features::team::service::comments::add(w, &wire, "Upgraded and still here")
            })
            .unwrap();
        assert!(out.events[0] > before.last().unwrap().0);
    }
}
