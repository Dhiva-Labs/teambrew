//! S1, "Done looks like" 4: restoring the host makes every copy archive
//! itself and rebuild, and offer "Export what the server lost" (plan, 2.8,
//! 9.6, D17 and D19; SYNC.md, 9.1 to 9.3).

#[path = "sync-s1_support/mod.rs"]
mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crewline_core::features::sync_s1::client::archive;
use crewline_core::features::sync_s1::client::settings::{Choice, CopyState};
use crewline_core::features::sync_s1::client::transport::{InProcess, Request, Response, Transport, Unreachable};
use crewline_core::features::sync_s1::protocol::{Epoch, Hello, ResetWhy};
use serde_json::json;
use support::{Authority, Device};

fn epoch(counter: i64, nonce: &str) -> Epoch {
    Epoch { counter, nonce: nonce.into() }
}

#[test]
fn restore_archives_rebuilds_and_offers_lost_export() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    a.set_epoch(&epoch(1, "aaaa"));
    let web = a.add_project("WEB", "Website");
    let t1 = a.add_task(&web, "Kept task");
    let mut d1 = Device::new(&a, "ravi");
    d1.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let mut d2 = Device::new(&a, "asha");
    d2.sign_in(&a.owner_email.clone(), Choice::ReadEdit).unwrap();

    // The nightly backup, then a day of work the backup never saw.
    let backup = a.backup("nightly.db");
    a.update_task(&t1, json!({ "title": "Renamed after the backup" }));
    let lost_task = a.add_task(&web, "Made after the backup");
    for d in [&mut d1, &mut d2] {
        assert_eq!(d.step().state, CopyState::Ready);
        assert_eq!(d.copy_count("SELECT count(*) FROM task"), 2);
    }

    // The host is restored from the backup: the epoch goes up (D17).
    a.restore(&backup, Some(epoch(2, "bbbb")));
    a.add_task(&web, "Made after the restore");

    for (d, email) in [(&mut d1, "ravi@example.test".to_string()), (&mut d2, a.owner_email.clone())] {
        // The device token is bound to the old epoch: sign in again (D19).
        let st = d.step();
        assert_eq!(st.state, CopyState::SigninNeeded, "{st:?}");
        assert!(d.has_copy(), "the copy is not deleted by a restore");
        assert_eq!(d.worker.settings.max_epoch, Some(epoch(2, "bbbb")));

        let st = d.sign_in(&email, Choice::ReadOnly).unwrap();
        assert_eq!(st.state, CopyState::Ready, "{st:?}");
        // The old copy was archived, and a new one built at the new epoch.
        let archives = d.archives();
        assert_eq!(archives.len(), 1);
        let name = archives[0].file_name().unwrap().to_string_lossy().to_string();
        assert!(name.contains("-e1-"), "{name}");
        let (_, meta) = d.copy();
        assert_eq!(meta.epoch, epoch(2, "bbbb"));
        assert_eq!(d.copy_count("SELECT count(*) FROM task"), 2, "kept task and the one made after the restore");
        let s = d.settings_on_disk();
        assert_eq!(s.archives.len(), 1);
        assert_eq!(s.archives[0].why, ResetWhy::Epoch);
        assert_eq!(s.archives[0].epoch, epoch(1, "aaaa"));

        // "Export what the server lost" lists exactly the two changes made
        // after the backup.
        let lost = s.lost.clone().expect("the lost export is offered");
        assert_eq!(lost.events, 2, "{lost:?}");
        assert!(st.message.unwrap().contains("restored from an earlier copy"));
        let report = archive::export_lost(&archives[0], &d.paths().replica(), "Northwind").unwrap();
        let titles: Vec<String> = report
            .events
            .iter()
            .flat_map(|e| {
                e.changes.as_array().unwrap().iter().filter(|c| c["field"] == "title").map(|c| c["new"].to_string())
            })
            .collect();
        assert_eq!(titles.len(), 2, "{titles:?}");
        assert!(titles.iter().any(|t| t.contains("Renamed after the backup")));
        assert!(titles.iter().any(|t| t.contains("Made after the backup")));
        let lost_row = report.rows.iter().find(|r| r.id == lost_task).expect("the lost task's row");
        assert!(lost_row.now.is_none(), "missing now");
        let renamed = report.rows.iter().find(|r| r.id == t1).expect("the renamed task's row");
        assert_eq!(renamed.now.as_ref().unwrap()["title"], json!("Kept task"));
        assert_eq!(renamed.key.as_deref(), Some("WEB-1"));

        let out = tempfile::tempdir().unwrap();
        let folder = d.worker.export_lost(None, out.path()).unwrap();
        for f in ["events.json", "events.csv", "rows.json", "rows.csv", "README.txt"] {
            assert!(folder.join(f).exists(), "{f}");
        }
        let readme = std::fs::read_to_string(folder.join("README.txt")).unwrap();
        assert!(readme.contains("Nothing was sent back to Northwind"));
        let csv = std::fs::read_to_string(folder.join("events.csv")).unwrap();
        assert!(csv.contains("Made after the backup"));
    }
}

#[test]
fn power_cut_rollback_in_same_epoch_resets() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    a.add_task(&web, "One");
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();

    // Rolled back past the copy's cursor: past_head.
    let snap = a.backup("before.db");
    a.add_task(&web, "Two");
    d.step();
    a.restore(&snap, None);
    let st = d.step();
    assert_eq!(st.state, CopyState::Ready, "{st:?}");
    assert_eq!(d.archives().len(), 1);
    assert_eq!(d.worker.settings.archives[0].why, ResetWhy::PastHead);
    assert_eq!(d.copy_count("SELECT count(*) FROM task"), 1);
    assert_eq!(st.lost.unwrap().events, 1);

    // Rolled back, then written past the old cursor: the event at the
    // cursor has another id.
    let snap = a.backup("before2.db");
    a.add_task(&web, "Three");
    d.step();
    a.restore(&snap, None);
    a.add_task(&web, "Four");
    a.add_task(&web, "Five");
    let st = d.step();
    assert_eq!(st.state, CopyState::Ready, "{st:?}");
    assert_eq!(d.worker.settings.archives.last().unwrap().why, ResetWhy::EventMismatch);
    assert_eq!(d.copy_count("SELECT count(*) FROM task WHERE title IN ('Four', 'Five')"), 2);
    assert_eq!(d.copy_count("SELECT count(*) FROM task WHERE title = 'Three'"), 0);
}

#[test]
fn lower_epoch_is_refused() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    a.set_epoch(&epoch(3, "cccc"));
    let web = a.add_project("WEB", "Website");
    a.add_task(&web, "One");
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();

    a.set_epoch(&epoch(2, "dddd"));
    let st = d.step();
    assert_eq!(st.state, CopyState::Stopped);
    assert_eq!(st.message.as_deref(), Some("This address is answering with an older copy of Northwind."));
    assert!(d.has_copy(), "the copy stays readable");
    assert_eq!(d.copy().1.epoch, epoch(3, "cccc"));

    a.set_epoch(&epoch(3, "eeee"));
    let st = d.step();
    assert_eq!(st.message.as_deref(), Some("Two computers claim Northwind; the owner picks one."));
    assert!(d.archives().is_empty());
}

/// Fails the next snapshot download, as a dropped connection would.
struct FailSnapshotOnce {
    inner: Arc<InProcess>,
    armed: AtomicBool,
}

impl Transport for FailSnapshotOnce {
    fn hello(&self) -> Result<Hello, Unreachable> {
        self.inner.hello()
    }

    fn send(&self, req: Request) -> Result<Response, Unreachable> {
        if req.path == "/api/sync/v1/snapshot" && self.armed.swap(false, Ordering::SeqCst) {
            return Err(Unreachable("the connection dropped".into()));
        }
        self.inner.send(req)
    }

    fn kept_on(&self) -> String {
        self.inner.kept_on()
    }
}

/// A reset whose download fails keeps the confirmed copy readable, and the
/// next turn still archives it and offers "Export what the server lost"
/// (SYNC.md, 9.2).
#[test]
fn a_reset_whose_snapshot_fails_keeps_the_copy_and_still_offers_the_lost_export() {
    use crewline_core::features::sync_s1::client::engine::TeamWorker;
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    a.set_epoch(&epoch(1, "aaaa"));
    let web = a.add_project("WEB", "Website");
    let t = a.add_task(&web, "Kept task");
    let mut d = Device::new(&a, "ravi");
    let flaky = Arc::new(FailSnapshotOnce { inner: d.transport.clone(), armed: AtomicBool::new(false) });
    d.worker = TeamWorker::open(d.dir.path(), &a.instance_id(), flaky.clone(), d.secrets.clone()).unwrap();
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let backup = a.backup("nightly.db");
    a.update_task(&t, json!({ "title": "Renamed after the backup" }));
    assert_eq!(d.step().state, CopyState::Ready);
    a.restore(&backup, Some(epoch(2, "bbbb")));
    assert_eq!(d.step().state, CopyState::SigninNeeded);

    // The sign-in's pull answers reset, and the new copy's download fails.
    flaky.armed.store(true, Ordering::SeqCst);
    let st = d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    assert_ne!(st.state, CopyState::Ready, "{st:?}");
    assert!(d.has_copy(), "the confirmed copy is still in place");
    let (_, meta) = d.copy();
    assert_eq!(meta.epoch, epoch(1, "aaaa"), "and still readable, as it was");
    assert_eq!(d.copy_count("SELECT count(*) FROM task WHERE title = 'Renamed after the backup'"), 1);
    assert!(d.archives().is_empty(), "nothing was archived yet");
    assert!(d.settings_on_disk().archives.is_empty());

    // The next turn resets for real: archive, rebuild, compare.
    let st = d.step();
    assert_eq!(st.state, CopyState::Ready, "{st:?}");
    assert_eq!(d.copy().1.epoch, epoch(2, "bbbb"));
    assert_eq!(d.archives().len(), 1);
    let s = d.settings_on_disk();
    assert_eq!(s.archives.len(), 1);
    assert!(d.archives()[0].ends_with(&s.archives[0].file), "the archive on disk is the one on record");
    assert!(!s.archives[0].compare_pending);
    let lost = st.lost.expect("Export what the server lost is offered");
    assert_eq!(lost.events, 1, "{lost:?}");
    assert!(st.message.unwrap().contains("restored from an earlier copy"));
}

/// A reset cut short after its archive was saved, before the new copy went
/// in (a crash), still offers the lost export once the copy is rebuilt.
#[test]
fn a_reset_cut_short_after_its_archive_compares_at_the_rebuild() {
    use crewline_core::features::sync_s1::client::engine::TeamWorker;
    use crewline_core::features::sync_s1::client::settings::ArchiveEntry;
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    a.set_epoch(&epoch(1, "aaaa"));
    let web = a.add_project("WEB", "Website");
    a.add_task(&web, "Kept task");
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let backup = a.backup("nightly.db");
    a.add_task(&web, "Made after the backup");
    assert_eq!(d.step().state, CopyState::Ready);
    a.restore(&backup, Some(epoch(2, "bbbb")));
    assert_eq!(d.step().state, CopyState::SigninNeeded);

    // What reset() leaves on disk if the app stops right after saving the
    // archive: the archive on record, no confirmed copy.
    let (file, old) = archive::archive_copy(&d.paths()).unwrap().expect("a copy to archive");
    let mut s = d.settings_on_disk();
    s.archives.push(ArchiveEntry {
        file,
        epoch: old,
        archived_at: crewline_core::clock::now(),
        why: ResetWhy::Epoch,
        compare_pending: true,
    });
    s.pending_reset = None;
    s.save(&d.paths()).unwrap();
    assert!(!d.has_copy());
    d.worker = TeamWorker::open(d.dir.path(), &a.instance_id(), d.transport.clone(), d.secrets.clone()).unwrap();

    let st = d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    assert_eq!(st.state, CopyState::Ready, "{st:?}");
    assert_eq!(d.copy().1.epoch, epoch(2, "bbbb"));
    let lost = st.lost.expect("Export what the server lost is offered after the rebuild");
    assert_eq!(lost.events, 1, "{lost:?}");
    assert!(!d.settings_on_disk().archives[0].compare_pending);
}
