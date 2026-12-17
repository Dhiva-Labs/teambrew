//! Devices and device tokens (plan, section 8; SYNC.md, 6.1, 6.6, 6.10, 7.1
//! and 8): sign-in, the token's storage, expiry, files and the keyring.

#[path = "sync-s1_support/mod.rs"]
mod support;

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use crewline_core::features::sync_s1::authority::device;
use crewline_core::features::sync_s1::client::engine::SignInError;
use crewline_core::features::sync_s1::client::keyring::{
    self, FileStore, KeyringStore, SecretStore, SessionStore, TokenStorage,
};
use crewline_core::features::sync_s1::client::settings::{Choice, CopyState};
use crewline_core::features::sync_s1::client::{self, replica};
use serde_json::json;
use support::{Authority, Device};

fn person() -> (Authority, String) {
    let a = Authority::start();
    let ravi = a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    a.add_task(&web, "One");
    (a, ravi)
}

#[test]
fn only_token_hash_is_stored_and_events_never_hold_it() {
    let (a, ravi) = person();
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadEdit).unwrap();
    let token = d.token().unwrap();
    assert!(device::token_shape_ok(&token));
    let row = a.device_row(&d.device_id());
    assert_eq!(row["token_hash"], json!(device::sha256_hex(&token)));
    assert_eq!(row["user_id"], json!(ravi));
    assert_eq!(row["offline_level"], json!("read_edit"));
    assert_eq!(row["name"], json!("Test laptop"));
    let log: String = a.read(|c| {
        Ok(c.query_row(
            "SELECT group_concat(changes, ' ') FROM activity_event WHERE entity_type = 'device'",
            [],
            |r| r.get(0),
        )?)
    });
    assert!(!log.contains(&token) && !log.contains(&device::sha256_hex(&token)), "{log}");
    assert!(log.contains("offline_level"));
    // The token never reaches a file on this computer with a session store.
    let s = std::fs::read_to_string(d.paths().settings()).unwrap();
    assert!(!s.contains(&token));
}

#[test]
fn re_sign_in_keeps_device_row() {
    let (a, _) = person();
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let id = d.device_id();
    let first = d.token().unwrap();
    // After 31 idle days the token is expired; the copy and the row stay.
    let old = (chrono::Utc::now() - chrono::Duration::days(31)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    a.raw("UPDATE device SET last_seen_at = ?1 WHERE id = ?2", &[&old, &id]);
    let st = d.step();
    assert_eq!(st.state, CopyState::SigninNeeded);
    assert_eq!(st.message.as_deref(), Some("Sign in to refresh this offline copy."));
    assert!(d.has_copy(), "an expired token keeps the copy");

    let st = d.sign_in("ravi@example.test", Choice::ReadEdit).unwrap();
    assert_eq!(st.state, CopyState::Ready);
    assert_eq!(d.device_id(), id, "the same device row carries on");
    assert_ne!(d.token().unwrap(), first);
    let n: i64 = a.read(|c| Ok(c.query_row("SELECT count(*) FROM device", [], |r| r.get(0))?));
    assert_eq!(n, 1);
    assert_eq!(a.device_row(&id)["offline_level"], json!("read_edit"));
}

#[test]
fn wrong_password_and_unknown_email_answer_alike() {
    let (a, _) = person();
    let mut d = Device::new(&a, "ravi");
    let try_with = |d: &mut Device, email: &str, password: &str| {
        let r = d.worker.sign_in(&client::engine::SignInForm {
            email: email.into(),
            password: password.into(),
            code: None,
            device_name: "Laptop".into(),
            choice: Choice::ReadOnly,
            token_storage: TokenStorage::Session,
        });
        match r {
            Err(SignInError::Refused(b)) => (b.code, b.error),
            other => panic!("refused: {other:?}"),
        }
    };
    let wrong = try_with(&mut d, "ravi@example.test", "nope");
    let unknown = try_with(&mut d, "nobody@example.test", "nope");
    assert_eq!(wrong, unknown);
    assert_eq!(wrong.0, "bad_credentials");
    assert!(!d.has_copy());
}

#[test]
fn files_are_0600_and_folders_0700() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::new(dir.path()));
    let mut d = Device::with_secrets(&a, "ravi", store);
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let p = d.paths();
    for f in [p.settings(), p.replica()] {
        assert_eq!(mode(&f), 0o600, "{}", f.display());
    }
    for f in [p.sync_dir(), p.replicas_dir(), p.archive_dir()] {
        assert_eq!(mode(&f), 0o700, "{}", f.display());
    }
    let token_file = client::Paths::new(dir.path(), &p.instance_id).unwrap().token_file();
    assert_eq!(mode(&token_file), 0o600);
    assert_eq!(std::fs::read_to_string(token_file).unwrap(), d.token().unwrap());
}

#[test]
fn session_store_forgets_on_restart_and_the_copy_stays_readable() {
    let (a, _) = person();
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    // "Sign in each time Crewline opens": a restart starts a new store.
    let restarted = client::engine::TeamWorker::open(
        d.dir.path(),
        &d.worker.settings.instance_id,
        d.transport.clone(),
        Arc::new(SessionStore::default()),
    )
    .unwrap();
    d.worker = restarted;
    let st = d.step();
    assert_eq!(st.state, CopyState::SigninNeeded);
    assert!(st.as_of.is_some());
    assert_eq!(d.copy_count("SELECT count(*) FROM task"), 1);
}

#[test]
fn keyring_store_works_on_the_mock_store_and_probes() {
    let mock = keyring_core::mock::Store::new().unwrap();
    let store = KeyringStore::new(mock);
    keyring::probe(&store).unwrap();
    store.set("0193f1c2-0000-7000-8000-000000000001", "crwd_x").unwrap();
    assert_eq!(store.get("0193f1c2-0000-7000-8000-000000000001").unwrap().as_deref(), Some("crwd_x"));
    store.delete("0193f1c2-0000-7000-8000-000000000001").unwrap();
    assert_eq!(store.get("0193f1c2-0000-7000-8000-000000000001").unwrap(), None);
    store.delete("0193f1c2-0000-7000-8000-000000000001").unwrap();
}

/// A keyring that can't keep anything: the form then asks the two
/// no-keyring questions (session or file).
struct Broken;

impl SecretStore for Broken {
    fn get(&self, _: &str) -> crewline_core::Result<Option<String>> {
        Ok(None)
    }
    fn set(&self, _: &str, _: &str) -> crewline_core::Result<()> {
        Err(crewline_core::Error::Refused("no keyring".into()))
    }
    fn delete(&self, _: &str) -> crewline_core::Result<()> {
        Ok(())
    }
}

#[test]
fn probe_failure_offers_two_choices() {
    assert!(keyring::probe(&Broken).is_err());
    // This build has no platform keyring store unless the feature is on:
    // `store_for(Keyring)` fails, and the two choices remain.
    if !cfg!(feature = "keyring-secret-service") {
        assert!(keyring::store_for(std::path::Path::new("/nonexistent"), TokenStorage::Keyring).is_err());
    }
    let dir = tempfile::tempdir().unwrap();
    for choice in [TokenStorage::Session, TokenStorage::File] {
        let s = keyring::store_for(dir.path(), choice).unwrap();
        keyring::probe(s.as_ref()).unwrap();
    }
}

#[test]
fn restore_and_import_refuse_replicas_and_backups_never_hold_them() {
    let (a, _) = person();
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let r = d.paths().replica();
    assert!(crewline_core::ops::restore::check_hostile(&r, "desktop").is_err());
    // The device folder's own workspace backup holds only crewline.db.
    let store = match crewline_core::ops::upgrade::open_desktop(&d.lock).unwrap() {
        crewline_core::ops::upgrade::Opened::Ready { store, .. } => store,
        _ => panic!("opens"),
    };
    drop(store);
    let out = crewline_core::ops::backup::backup(d.dir.path(), None).unwrap();
    // The archive holds exactly its manifest and crewline.db: extract
    // refuses any other entry.
    let x = tempfile::tempdir().unwrap();
    crewline_core::ops::backup::extract(&out.path, &x.path().join("crewline.db")).unwrap();
    let mut t = tar::Archive::new(std::fs::File::open(&out.path).unwrap());
    let names: Vec<String> =
        t.entries().unwrap().map(|e| e.unwrap().path().unwrap().to_string_lossy().to_string()).collect();
    assert_eq!(names, ["manifest.json", "crewline.db"]);
    assert!(replica::open_read(&r).is_ok());
}

#[test]
fn a_sync_folder_keeps_no_copy() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("Dropbox").join("crewline");
    crewline_core::config::prepare_data_dir(&dir).unwrap();
    let mut w = client::engine::TeamWorker::open(
        &dir,
        &a.instance_id(),
        a.transport("ravi.example.test"),
        Arc::new(SessionStore::default()),
    )
    .unwrap();
    let r = w.sign_in(&client::engine::SignInForm {
        email: "ravi@example.test".into(),
        password: support::PASSWORD.into(),
        code: None,
        device_name: "Laptop".into(),
        choice: Choice::ReadOnly,
        token_storage: TokenStorage::Session,
    });
    assert!(matches!(r, Err(SignInError::Local(ref e)) if e.to_string().contains("Dropbox")), "{r:?}");
}

#[test]
fn tidy_removes_half_built_copies() {
    let (a, _) = person();
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let p = d.paths();
    std::fs::write(p.building(), b"half").unwrap();
    std::fs::write(p.replicas_dir().join("gone.db-wal"), b"x").unwrap();
    let n = client::tidy(d.dir.path()).unwrap();
    assert_eq!(n, 2);
    assert!(!p.building().exists());
    assert!(p.replica().exists());
}

/// The keyring spike (S1): the real Secret Service store, run only by hand
/// inside a private D-Bus session with a throwaway keyring, never against
/// the person's own keyring:
///
/// ```text
/// export RUSTUP_HOME=~/.rustup CARGO_HOME=~/.cargo
/// HOME=$(mktemp -d) XDG_RUNTIME_DIR=$(mktemp -d) dbus-run-session -- sh -c \
///   'printf spike | gnome-keyring-daemon --unlock --replace --components=secrets >/dev/null; sleep 2;
///    CREWLINE_KEYRING_SPIKE=1 cargo test -p crewline-core --features keyring-secret-service \
///      --test sync-s1_device -- --ignored keyring_spike'
/// ```
#[test]
#[ignore = "needs a private Secret Service; see the doc comment"]
fn keyring_spike_secret_service_round_trip() {
    if std::env::var_os("CREWLINE_KEYRING_SPIKE").is_none() {
        return;
    }
    let store = KeyringStore::platform().expect("this build has the Secret Service store");
    keyring::probe(&store).expect("set, get and delete through the Secret Service");
    let id = "0193f1c2-0000-7000-8000-00000000beef";
    store.set(id, "crwd_spike").unwrap();
    assert_eq!(store.get(id).unwrap().as_deref(), Some("crwd_spike"));
    store.delete(id).unwrap();
    assert_eq!(store.get(id).unwrap(), None);
}
