//! Move to a server, end to end in one process (plan, 2.4 and 9.3): the
//! export bundle locks the desktop and leaves out sessions and receipts;
//! the import treats the file as hostile, copies every row and the whole
//! log with the original authors and times, marks each event imported,
//! and is refused once the server has a workspace or for a newer file.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crewline_core::Error;
use crewline_core::db::{self, migrate};
use crewline_core::features::moves::{self, bundle, service as mv};
use crewline_core::ops::{DataLock, backup};
use crewline_core::service::fields::{self, CONTENT_TABLES};
use crewline_core::service::task;
use crewline_core::service::{Actor, Via, query};
use rusqlite::Connection;
use serde_json::{Map, Value, json};

/// A desktop workspace with the sample, some edits and an op receipt.
fn desktop() -> common::Ws {
    let ws = common::workspace();
    ws.svc
        .command(&ws.owner, None, |w| mv::sample::create(w, chrono::NaiveDate::from_ymd_opt(2026, 12, 18).unwrap()))
        .unwrap();
    let t = ws.svc.store().read(|c| query::task(c, "WEB-5")).unwrap();
    ws.svc
        .command(&ws.owner, Some("op-1"), |w| {
            task::update(
                w,
                &t.id,
                json!({"title": "Write the homepage copy, all pages", "progress": 40}).as_object().unwrap(),
            )
        })
        .unwrap();
    ws
}

fn server_dir() -> (tempfile::TempDir, DataLock) {
    let d = tempfile::tempdir().unwrap();
    crewline_core::config::prepare_data_dir(d.path()).unwrap();
    let lock = DataLock::try_acquire(d.path()).unwrap();
    (d, lock)
}

fn export(ws: &common::Ws, moved_to: Option<&str>) -> bundle::ExportReport {
    bundle::export_bundle(&ws.svc, &ws.owner, ws.dir.path(), None, moved_to).unwrap()
}

fn rows(c: &Connection, table: &str) -> BTreeMap<String, Map<String, Value>> {
    let cols = fields::logged_columns(table);
    let names: Vec<&str> = cols.iter().map(|c| c.name).collect();
    let mut stmt = c.prepare(&format!("SELECT id, {} FROM {table}", names.join(", "))).unwrap();
    let mut out = BTreeMap::new();
    let mut q = stmt.query([]).unwrap();
    while let Some(r) = q.next().unwrap() {
        let mut m = Map::new();
        for (i, col) in cols.iter().enumerate() {
            m.insert(col.name.into(), fields::to_json(col.kind, r.get_ref(i + 1).unwrap()));
        }
        out.insert(r.get(0).unwrap(), m);
    }
    out
}

type Ev = (String, String, Option<String>, String, String, String, String, String, Option<String>);

fn events(c: &Connection) -> Vec<Ev> {
    let mut stmt = c
        .prepare(
            "SELECT id, at, actor_id, via, entity_type, entity_id, action, changes, batch_id FROM activity_event
             ORDER BY seq",
        )
        .unwrap();
    stmt.query_map([], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

fn bundle_db(path: &Path, into: &Path) -> PathBuf {
    let db = into.join("bundle.db");
    let m = backup::extract(path, &db).unwrap();
    assert_eq!(m.format, 1);
    db
}

#[test]
fn export_locks_and_import_brings_everything_with_its_history() {
    let ws = desktop();
    let r = export(&ws, Some("plan.example.com"));
    assert!(r.locked_now);
    assert_eq!(r.moved_to.as_deref(), Some("https://plan.example.com"));
    assert!(r.file_name.starts_with("crewline-move-") && r.path.starts_with(ws.dir.path().join("exports")));
    assert_eq!(std::fs::metadata(&r.path).unwrap().permissions().mode() & 0o777, 0o600);

    // The desktop copy is locked; reads still work.
    let lock = ws.svc.store().read(moves::lock_state).unwrap().unwrap();
    assert_eq!(lock.moved_to.as_deref(), Some("https://plan.example.com"));
    assert!(ws.svc.store().read(|c| query::task(c, "WEB-1")).is_ok());

    // The bundle: a manifest naming the move, the log, no receipts, the lock.
    let scratch = tempfile::tempdir().unwrap();
    let db = bundle_db(&r.path, scratch.path());
    let manifest: bundle::BundleManifest = {
        let mut tar = tar::Archive::new(std::fs::File::open(&r.path).unwrap());
        let mut e = tar.entries().unwrap().next().unwrap().unwrap();
        let mut s = String::new();
        std::io::Read::read_to_string(&mut e, &mut s).unwrap();
        serde_json::from_str(&s).unwrap()
    };
    assert_eq!(manifest.kind, "move");
    assert_eq!(manifest.workspace_name.as_deref(), Some("Northwind Studio"));
    assert!(manifest.stripped.contains(&"op_receipt".to_string()));
    let b = db::connect_untrusted(&db).unwrap();
    let receipts: i64 = b.query_row("SELECT count(*) FROM op_receipt", [], |r| r.get(0)).unwrap();
    let live_receipts: i64 =
        ws.svc.store().read(|c| Ok(c.query_row("SELECT count(*) FROM op_receipt", [], |r| r.get(0))?)).unwrap();
    assert_eq!((receipts, live_receipts), (0, 1));
    assert_eq!(moves::lock_state(&b).unwrap().unwrap().reason, "moved");
    assert!(db::integrity_ok(&b, false).unwrap());

    // Import into a fresh server's data folder.
    let (sd, slock) = server_dir();
    let rep = moves::import_desktop_as(&slock, &r.path, &moves::cli_actor()).unwrap();
    assert_eq!((rep.people, rep.projects, rep.tasks), (4, 1, 12));
    assert_eq!(rep.workspace_name, "Northwind Studio");
    assert_eq!(rep.owner_name.as_deref(), Some("Asha Rao"));
    assert_eq!(rep.people_without_sign_in.len(), 3);
    assert!(rep.source_moved, "a bundle carries the lock the move left on the desktop");

    let s = Connection::open(sd.path().join("crewline.db")).unwrap();
    let (mode, iid, lock): (String, String, Option<String>) = s
        .query_row("SELECT mode, instance_id, lock FROM instance", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    assert_eq!(mode, "server");
    assert_ne!(Some(iid), rep.source_instance_id, "a whole-workspace import is a new instance");
    assert_eq!(lock, None);
    migrate::check_schema(&s).unwrap();
    migrate::check_log_triggers(&s).unwrap();

    // Every content row arrives unchanged, with the same id.
    let d = Connection::open(ws.path()).unwrap();
    for t in CONTENT_TABLES {
        assert_eq!(rows(&s, t), rows(&d, t), "{t}");
    }
    // The whole log, in order, with its ids, times, authors and batches,
    // each marked imported in one import batch; then the import's own event.
    let theirs = events(&d);
    let ours = events(&s);
    assert_eq!(&ours[..theirs.len()], &theirs[..]);
    assert_eq!(ours.len(), theirs.len() + 1);
    let last = ours.last().unwrap();
    assert_eq!(
        (last.2.as_deref(), last.3.as_str(), last.4.as_str(), last.6.as_str()),
        (Some("server-admin"), "cli", "instance", "imported")
    );
    let (marked, batches, at_count): (i64, i64, i64) = s
        .query_row(
            "SELECT count(*), count(DISTINCT import_batch_id), count(DISTINCT imported_at) FROM activity_event WHERE imported_at IS NOT NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((marked as usize, batches, at_count), (theirs.len(), 1, 1));
    let batch: String =
        s.query_row("SELECT batch_id FROM activity_event ORDER BY seq DESC LIMIT 1", [], |r| r.get(0)).unwrap();
    assert_eq!(rep.import_batch_id, batch);
    // No receipts came along.
    let receipts: i64 = s.query_row("SELECT count(*) FROM op_receipt", [], |r| r.get(0)).unwrap();
    assert_eq!(receipts, 0);

    // History on the server reads as before, marked imported.
    let store = db::Store::open(&sd.path().join("crewline.db")).unwrap();
    let hist = store.read(|c| query::task_history(c, &query::task(c, "WEB-5")?.id)).unwrap();
    assert_eq!(hist.len(), 2);
    assert!(hist.iter().all(|e| e.imported_at.is_some()));
    assert_eq!(hist[0].actor_name.as_deref(), Some("Asha Rao"));

    // Each row's values are what its last logged change says.
    for t in CONTENT_TABLES {
        for (id, row) in rows(&s, t) {
            let mut seen: Map<String, Value> = Map::new();
            let mut stmt = s
                .prepare("SELECT changes FROM activity_event WHERE entity_id = ?1 AND entity_type IN (?2, 'user_access') ORDER BY seq")
                .unwrap();
            for ch in stmt.query_map(rusqlite::params![id, t], |r| r.get::<_, String>(0)).unwrap() {
                for c in serde_json::from_str::<Vec<Value>>(&ch.unwrap()).unwrap() {
                    seen.insert(c["field"].as_str().unwrap().into(), c["new"].clone());
                }
            }
            for (f, v) in &row {
                assert_eq!(seen.get(f).unwrap_or(&Value::Null), v, "{t} {id} {f}");
            }
        }
    }

    // A second import is refused once the server has a workspace.
    match moves::import_desktop(&slock, &r.path) {
        Err(Error::Refused(m)) => assert!(m.contains("already has a workspace"), "{m}"),
        other => panic!("{other:?}"),
    }
    // The server's file is never a desktop's: export refuses it there.
    let server_svc = crewline_core::service::Service::new(std::sync::Arc::new(store));
    assert!(matches!(
        bundle::export_bundle(&server_svc, &moves::cli_actor(), sd.path(), None, None),
        Err(Error::Refused(_))
    ));
}

#[test]
fn a_newer_or_hostile_file_is_refused_and_the_desktop_can_unlock() {
    let ws = desktop();
    let r = export(&ws, None);
    let scratch = tempfile::tempdir().unwrap();

    // A bundle from a newer Crewline.
    let db = bundle_db(&r.path, scratch.path());
    Connection::open(&db).unwrap().pragma_update(None, "user_version", migrate::LATEST + 1).unwrap();
    let (sd, slock) = server_dir();
    match moves::import_desktop(&slock, &db) {
        Err(Error::Refused(m)) => assert!(m.contains("newer Crewline"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(!sd.path().join("crewline.db").exists(), "a refused import leaves no file");

    // Extra objects in the schema.
    let db = bundle_db(&r.path, scratch.path());
    Connection::open(&db).unwrap().execute_batch("CREATE VIEW sneaky AS SELECT 1").unwrap();
    assert!(
        matches!(moves::import_desktop(&slock, &db), Err(Error::Refused(m)) if m.contains("unexpected view sneaky"))
    );

    // A dropped log trigger.
    let db = bundle_db(&r.path, scratch.path());
    Connection::open(&db).unwrap().execute_batch("DROP TRIGGER activity_event_no_update").unwrap();
    assert!(matches!(moves::import_desktop(&slock, &db), Err(Error::Refused(_))));

    // Two owners.
    let db = bundle_db(&r.path, scratch.path());
    Connection::open(&db).unwrap().execute_batch("UPDATE user SET role = 'owner'").unwrap();
    assert!(matches!(moves::import_desktop(&slock, &db), Err(Error::Refused(m)) if m.contains("owners")));
    assert!(!sd.path().join("crewline.db").exists(), "a refused import never makes the target");

    // A person who can sign in: a desktop file never has one.
    let db = bundle_db(&r.path, scratch.path());
    Connection::open(&db).unwrap().execute_batch("UPDATE user SET can_sign_in = 1 WHERE role <> 'owner'").unwrap();
    assert!(matches!(moves::import_desktop(&slock, &db), Err(Error::Refused(m)) if m.contains("sign-in accounts")));

    // An unknown event in the log (the triggers block edits, so add one).
    let db = bundle_db(&r.path, scratch.path());
    Connection::open(&db)
        .unwrap()
        .execute_batch(
            "INSERT INTO activity_event (id, workspace_id, at, via, entity_type, entity_id, action, changes)
             SELECT 'x', workspace_id, at, 'app', 'password', 'u', 'updated', '[]' FROM activity_event LIMIT 1",
        )
        .unwrap();
    assert!(matches!(moves::import_desktop(&slock, &db), Err(Error::Refused(m)) if m.contains("does not know")));

    // Not a database, and a server's own file.
    let junk = scratch.path().join("junk.tar");
    std::fs::write(&junk, b"hello, this is not a workspace").unwrap();
    assert!(matches!(moves::import_desktop(&slock, &junk), Err(Error::Refused(_))));
    let db = bundle_db(&r.path, scratch.path());
    Connection::open(&db).unwrap().execute_batch("UPDATE instance SET mode = 'server'").unwrap();
    assert!(matches!(moves::import_desktop(&slock, &db), Err(Error::Refused(m)) if m.contains("server workspace")));
    assert!(!sd.path().join("crewline.db").exists(), "no refused import leaves a file");

    // A desktop data folder is never an import target.
    let other = common::workspace();
    drop(other.svc);
    match moves::import_desktop(&other.lock, &r.path) {
        Err(Error::Refused(m)) => assert!(m.contains("kept on a desktop"), "{m}"),
        res => panic!("{res:?}"),
    }

    // An older desktop file in the target is refused before anything
    // touches it: no pre-upgrade snapshot, no upgrade.
    let (od, olock) = server_dir();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/schema1.db");
    std::fs::copy(&fixture, od.path().join("crewline.db")).unwrap();
    match moves::import_desktop(&olock, &r.path) {
        Err(Error::Refused(m)) => assert!(m.contains("kept on a desktop"), "{m}"),
        res => panic!("{res:?}"),
    }
    assert!(crewline_core::ops::list_snapshots(od.path()).is_empty(), "no snapshot of a refused target");
    let c = db::connect_untrusted(&od.path().join("crewline.db")).unwrap();
    assert_eq!(migrate::user_version(&c).unwrap(), 1, "the refused target keeps its schema");

    // The refused move leaves the desktop able to unlock and keep editing.
    ws.svc.command(&ws.owner, None, mv::unlock).unwrap();
    let t = ws.svc.store().read(|c| query::task(c, "WEB-1")).unwrap();
    ws.svc
        .command(&ws.owner, None, |w| task::update(w, &t.id, json!({"title": "Edited here"}).as_object().unwrap()))
        .unwrap();
}

#[test]
fn a_failed_write_takes_the_lock_off_and_a_second_export_keeps_it() {
    let ws = desktop();
    let blocked = ws.dir.path().join("not-a-folder");
    std::fs::write(&blocked, b"x").unwrap();
    let r = bundle::export_bundle(
        &ws.svc,
        &ws.owner,
        ws.dir.path(),
        Some(&blocked.join("out.tar")),
        Some("plan.example.com"),
    );
    assert!(r.is_err());
    assert_eq!(ws.svc.store().read(moves::lock_state).unwrap(), None, "the lock is taken off again");

    let first = export(&ws, Some("plan.example.com"));
    let head = ws.svc.store().read(query::head).unwrap();
    let second = export(&ws, Some("other.example.com"));
    assert!(first.locked_now && !second.locked_now);
    assert_eq!(second.moved_to.as_deref(), Some("https://plan.example.com"), "the first address stays");
    assert_eq!(ws.svc.store().read(query::head).unwrap(), head, "no new event");
    assert!(bundle::export_bundle(&ws.svc, &ws.owner, ws.dir.path(), None, Some("http://plan.example.com")).is_err());
}

#[test]
fn a_bad_address_is_refused_before_anything_locks() {
    let ws = desktop();
    let r = bundle::export_bundle(&ws.svc, &ws.owner, ws.dir.path(), None, Some("ftp://plan.example.com"));
    assert!(matches!(r, Err(Error::Invalid(_))));
    assert_eq!(ws.svc.store().read(moves::lock_state).unwrap(), None);
}

#[test]
fn a_desktop_database_file_and_a_staged_file_import_too() {
    let ws = desktop();
    let owner = ws.owner.clone();
    let path = ws.path();
    ws.svc.store().checkpoint_truncate().unwrap();
    let copy = ws.dir.path().join("copy.db");
    std::fs::copy(&path, &copy).unwrap();
    let (_sd, slock) = server_dir();
    let rep = moves::import_desktop(&slock, &copy).unwrap();
    assert_eq!(rep.tasks, 12);
    assert!(!rep.source_moved, "a bare database leaves the desktop unlocked, and the report says so");
    let _ = owner;

    // The live file, still open with its -wal beside it, is refused: a copy
    // of the main file alone would drop what the log still holds.
    let (sd3, slock3) = server_dir();
    assert!(PathBuf::from(format!("{}-wal", path.display())).exists());
    match moves::import_desktop(&slock3, &path) {
        Err(Error::Refused(m)) => assert!(m.contains("crewline.db-wal") && m.contains("Move to a server"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(!sd3.path().join("crewline.db").exists());

    // Staged while a server holds the folder, then taken by it.
    let (sd2, slock2) = server_dir();
    let staged = moves::stage_import(sd2.path(), &copy).unwrap();
    assert!(staged.exists());
    let rep = moves::take_staged_import(&slock2).unwrap().unwrap();
    assert_eq!(rep.people, 4);
    assert!(!staged.exists());
    assert!(moves::take_staged_import(&slock2).unwrap().is_none());
    // A bad file is never staged.
    let junk = ws.dir.path().join("junk");
    std::fs::write(&junk, b"junk").unwrap();
    assert!(moves::stage_import(sd2.path(), &junk).is_err());
    let _ = Actor { user_id: None, via: Via::System, agent: None };
}

/// The server's setup Step 1 calls `import_desktop` while the server's own
/// store is open on the same file. The import opens a second store on it;
/// the server's store then reads the imported workspace and writes on.
#[test]
fn the_server_imports_while_its_own_store_is_open() {
    let ws = desktop();
    let r = export(&ws, Some("plan.example.com"));
    let (_sd, slock) = server_dir();
    let running =
        crewline_core::service::Service::new(std::sync::Arc::new(bundle::open_server_target(&slock).unwrap()));
    assert!(running.store().read(query::workspace).unwrap().is_none());

    let rep = moves::import_desktop(&slock, &r.path).unwrap();
    assert_eq!(rep.tasks, 12);

    // The running server's own store sees it at once...
    let seen = running.store().read(query::workspace).unwrap().unwrap();
    assert_eq!(seen.name, "Northwind Studio");
    assert_eq!(running.store().read(moves::kept_on).unwrap(), "This server");
    // ...and its writer is not held up: the imported owner edits a task.
    let owner = Actor { user_id: rep.owner_id.clone(), via: Via::Web, agent: None };
    let t = running.store().read(|c| query::task(c, "WEB-2")).unwrap();
    running.command(&owner, None, |w| task::update(w, &t.id, json!({"progress": 10}).as_object().unwrap())).unwrap();
    let after = running.store().read(|c| query::task(c, "WEB-2")).unwrap();
    assert_eq!(after.id, t.id);
    let native: (Option<String>, Option<String>) = running
        .store()
        .read(|c| {
            Ok(c.query_row(
                "SELECT imported_at, import_batch_id FROM activity_event ORDER BY seq DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .unwrap();
    assert_eq!(native, (None, None), "events written after the import are native");

    // And a second import through the same open server is refused.
    match moves::import_desktop(&slock, &r.path) {
        Err(Error::Refused(m)) => assert!(m.contains("already has a workspace"), "{m}"),
        other => panic!("{other:?}"),
    }
}

/// `crewline import` against a running server stages the file; once the
/// server has a workspace (an owner, or an earlier import), staging is
/// refused at once instead of failing later where nobody sees it.
#[test]
fn staging_is_refused_once_the_server_has_a_workspace() {
    let ws = desktop();
    let r = export(&ws, None);
    let (sd, slock) = server_dir();
    moves::import_desktop(&slock, &r.path).unwrap();
    match moves::stage_import(sd.path(), &r.path) {
        Err(Error::Refused(m)) => assert!(m.contains("already has a workspace"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(!bundle::staged_path(sd.path()).exists(), "nothing is staged");

    // A server that logged only its own bookkeeping (no content) still takes an import.
    let (sd2, slock2) = server_dir();
    let store = bundle::open_server_target(&slock2).unwrap();
    store
        .write(|tx| {
            tx.execute(
                "INSERT INTO activity_event (id, workspace_id, at, via, entity_type, entity_id, action, changes)
                 VALUES ('e-1', '', '2026-12-18T00:00:00Z', 'cli', 'instance', 'x', 'updated', '[]')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    drop(store);
    let staged = moves::stage_import(sd2.path(), &r.path).unwrap();
    assert!(staged.exists());
    let rep = moves::take_staged_import(&slock2).unwrap().unwrap();
    assert_eq!(rep.projects, 1);
}
