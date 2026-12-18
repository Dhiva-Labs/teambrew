//! `crewline migrate --check` against the M0 fixture (plan, 9.5: "rehearses
//! an upgrade on a copy"), and `restore --pre-upgrade` made discoverable in
//! `doctor`.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use crewline_core::db::{self, migrate};
use crewline_core::features::release_ops::migrate_check::{self, Verdict};
use crewline_core::ops::doctor::{self, Level};
use crewline_core::ops::{DataLock, upgrade};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/schema1.db")
}

fn dir_with_fixture() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    crewline_core::config::prepare_data_dir(d.path()).unwrap();
    fs::copy(fixture(), d.path().join("crewline.db")).unwrap();
    d
}

/// Every path under `dir`, with each file's size and modification time.
fn listing(dir: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let e = e.unwrap();
            let m = e.metadata().unwrap();
            if m.is_dir() {
                stack.push(e.path());
            }
            out.push((e.path(), m.len(), m.modified().unwrap()));
        }
    }
    out.sort();
    out
}

#[test]
fn rehearses_the_m0_fixture_without_touching_it() {
    let d = dir_with_fixture();
    let file = d.path().join("crewline.db");
    let bytes = fs::read(&file).unwrap();
    let before = listing(d.path());

    let r = migrate_check::rehearse(d.path()).unwrap();
    assert_eq!(r.verdict, Verdict::Upgrade, "{:?}", r.advice);
    assert_eq!((r.from, r.to), (1, migrate::LATEST));
    assert_eq!(r.mode.as_deref(), Some("desktop"));
    assert_eq!(r.steps.len() as i64, migrate::LATEST - 1);
    assert_eq!(r.steps.first().map(|s| s.name), Some("labels"));
    assert!(r.steps.iter().any(|s| s.name == "release_ops" && !s.empty));
    assert!(r.steps.iter().any(|s| s.name == "reserved" && s.empty));
    assert_eq!(r.log_kept, Some(true));
    assert!(r.events > 0 && r.head_seq > 0);
    assert!(r.error.is_none());
    assert!(r.took_ms.is_some());
    assert!(r.advice.iter().any(|a| a.contains("came through unchanged")), "{:?}", r.advice);
    assert!(r.advice.iter().any(|a| a.contains("crewline restore --pre-upgrade")), "{:?}", r.advice);

    // The file, its folder and everything in it are exactly as they were:
    // no -wal or -shm, no snapshot, no scratch copy left behind.
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert_eq!(listing(d.path()), before);
    assert_eq!(migrate::user_version(&db::connect_untrusted(&file).unwrap()).unwrap(), 1);

    // The real upgrade does what the rehearsal said.
    let lock = DataLock::try_acquire(d.path()).unwrap();
    match upgrade::open_desktop(&lock).unwrap() {
        upgrade::Opened::Ready { upgraded, .. } => assert_eq!(upgraded, Some((1, migrate::LATEST))),
        _ => panic!("the fixture should open"),
    }
}

#[test]
fn a_newer_file_points_at_restore_pre_upgrade_and_doctor_says_so() {
    let d = dir_with_fixture();
    {
        let lock = DataLock::try_acquire(d.path()).unwrap();
        assert!(matches!(upgrade::open_desktop(&lock).unwrap(), upgrade::Opened::Ready { .. }));
    }
    // After the upgrade: nothing to do, and the way back is named.
    let r = migrate_check::rehearse(d.path()).unwrap();
    assert_eq!(r.verdict, Verdict::UpToDate, "{:?}", r.advice);
    assert_eq!(r.rollback.len(), 1);
    assert!(r.rollback[0].restorable);
    let checks = doctor::run(d.path());
    let rollback = checks.iter().find(|c| c.name == "rollback").expect("a rollback check");
    assert_eq!(rollback.level, Level::Ok);
    assert!(rollback.detail.contains("`crewline restore --pre-upgrade` restores pre-upgrade-s1-to-s"), "{rollback:?}");
    assert!(rollback.detail.contains("(schema 1,"), "{rollback:?}");

    // A newer Crewline moved the file on.
    let c = db::connect(&d.path().join("crewline.db")).unwrap();
    c.execute_batch("CREATE TABLE from_the_future (x); PRAGMA user_version = 99;").unwrap();
    drop(c);
    let r = migrate_check::rehearse(d.path()).unwrap();
    assert_eq!(r.verdict, Verdict::Newer);
    assert!(r.steps.is_empty());
    assert!(r.advice.iter().any(|a| a.contains("`crewline restore --pre-upgrade` goes back to")), "{:?}", r.advice);
    let checks = doctor::run(d.path());
    let rollback = checks.iter().find(|c| c.name == "rollback").unwrap();
    assert_eq!(rollback.level, Level::Fail, "the app can't open the file until it is restored");
    assert!(rollback.detail.contains("crewline restore --pre-upgrade"));
}

#[test]
fn a_running_workspace_is_up_to_date() {
    let ws = common::workspace();
    // The app has it open (its -wal is there); the rehearsal reads alongside.
    let r = migrate_check::rehearse(ws.dir.path()).unwrap();
    assert_eq!(r.verdict, Verdict::UpToDate, "{:?}", r.advice);
    assert!(r.advice[0].starts_with("Nothing to do"));
}

#[test]
fn a_file_the_upgrade_would_refuse_fails_the_rehearsal() {
    let d = dir_with_fixture();
    let file = d.path().join("crewline.db");
    rusqlite::Connection::open(&file).unwrap().execute_batch("CREATE VIEW sneaky AS SELECT 1").unwrap();
    let bytes = fs::read(&file).unwrap();
    let r = migrate_check::rehearse(d.path()).unwrap();
    assert_eq!(r.verdict, Verdict::Fails);
    assert!(r.error.as_deref().unwrap_or("").contains("unexpected view sneaky"), "{:?}", r.error);
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert!(!fs::read_dir(d.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".migrate")));
}

#[test]
fn no_workspace_is_an_error() {
    let d = tempfile::tempdir().unwrap();
    assert!(migrate_check::rehearse(d.path()).is_err());
}

/// Plan 9.5: "CI keeps a database from every release and upgrades each one."
/// Every fixture in tests/fixtures (one per release, from the first public
/// one on) is rehearsed and then upgraded for real.
#[test]
fn every_release_fixture_rehearses_and_upgrades() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
    let mut seen = 0;
    for e in fs::read_dir(&folder).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_none_or(|x| x != "db") {
            continue;
        }
        seen += 1;
        let d = tempfile::tempdir().unwrap();
        crewline_core::config::prepare_data_dir(d.path()).unwrap();
        fs::copy(&p, d.path().join("crewline.db")).unwrap();
        let r = migrate_check::rehearse(d.path()).unwrap();
        assert!(
            matches!(r.verdict, Verdict::Upgrade | Verdict::UpToDate),
            "{}: {:?} {:?}",
            p.display(),
            r.verdict,
            r.error
        );
        assert_ne!(r.log_kept, Some(false), "{}", p.display());
        let lock = DataLock::try_acquire(d.path()).unwrap();
        assert!(matches!(upgrade::open_desktop(&lock).unwrap(), upgrade::Opened::Ready { .. }), "{}", p.display());
    }
    assert!(seen >= 1);
}

/// Plan 9.5: the real upgrade refuses without room for its snapshot, so the
/// rehearsal must not say it will go through, and must not fill the disk
/// with a copy first.
#[test]
fn no_room_for_the_snapshot_fails_the_check_and_copies_nothing() {
    let d = dir_with_fixture();
    let before = listing(d.path());
    let r = migrate_check::rehearse_with(d.path(), Some(1024)).unwrap();
    assert_eq!(r.verdict, Verdict::NoSpace, "{:?}", r.advice);
    assert!(!r.verdict.goes_through(), "migrate --check exits 1");
    assert!(!r.enough_space);
    assert!(r.took_ms.is_none() && r.log_kept.is_none(), "nothing was rehearsed");
    assert!(!r.steps.is_empty(), "it still names the steps");
    assert!(r.advice.iter().any(|a| a.contains("would refuse to upgrade")), "{:?}", r.advice);
    assert!(!r.advice.iter().any(|a| a.starts_with("The next start upgrades")), "{:?}", r.advice);
    assert_eq!(listing(d.path()), before, "no scratch copy was made");

    // With room (or when the free space can't be read), it rehearses.
    for free in [Some(u64::MAX), None] {
        let r = migrate_check::rehearse_with(d.path(), free).unwrap();
        assert_eq!(r.verdict, Verdict::Upgrade, "{:?}", r.advice);
        assert!(r.verdict.goes_through());
    }
    for v in [Verdict::Fails, Verdict::Newer, Verdict::NoSpace] {
        assert!(!v.goes_through());
    }
    assert!(Verdict::UpToDate.goes_through());
}

#[test]
fn an_interrupted_rehearsal_leaves_nothing_for_long() {
    let d = dir_with_fixture();
    let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    // A run stopped with Ctrl-C, long ago, left its full copy.
    let old = d.path().join(".migrate-check-20200913T122640000Z");
    fs::create_dir(&old).unwrap();
    fs::copy(fixture(), old.join("crewline.db")).unwrap();
    fs::OpenOptions::new().write(true).open(old.join("crewline.db")).unwrap().set_modified(long_ago).unwrap();
    fs::File::open(&old).unwrap().set_modified(long_ago).unwrap();
    // One running right now (another terminal) is left alone.
    let busy = d.path().join(".migrate-check-29991231T000000000Z");
    fs::create_dir(&busy).unwrap();
    fs::write(busy.join("crewline.db"), b"being written").unwrap();

    let r = migrate_check::rehearse(d.path()).unwrap();
    assert_eq!(r.verdict, Verdict::Upgrade, "{:?}", r.advice);
    assert!(!old.exists(), "the old copy was removed");
    assert!(busy.exists());
    let scratch: Vec<_> = fs::read_dir(d.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with(".migrate-check-"))
        .collect();
    assert_eq!(scratch, vec![".migrate-check-29991231T000000000Z".to_string()], "and this run left nothing");
}
