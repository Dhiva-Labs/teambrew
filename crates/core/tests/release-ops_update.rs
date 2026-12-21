//! The update check (plan, 9.5 and 9.7): the signed file is verified with
//! the release key before anything in it is used; a bad signature, the wrong
//! key and a replayed older file are refused; it runs once a day and only
//! when switched on; no build trusts the development key. The release script
//! (scripts/release-checksums.sh) writes files this verifier accepts.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use ring::signature::{Ed25519KeyPair, KeyPair};
use teambrew_core::api::AppKind;
use teambrew_core::error::{Error, Result};
use teambrew_core::features::release_ops::jobs::{Hooks, Scheduler};
use teambrew_core::features::release_ops::release_key::{self, hex_decode, hex_encode};
use teambrew_core::features::release_ops::update::{self, CONTEXT, Channel, Fetcher, Policy, UpdateCheckJob, Verdict};

fn data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/release-dev")
}

fn read_hex32(name: &str) -> [u8; 32] {
    let s = std::fs::read_to_string(data_dir().join(name)).unwrap();
    hex_decode(s.trim()).unwrap().try_into().unwrap()
}

fn dev_pair() -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&read_hex32("release-dev.seed.hex")).unwrap()
}

fn dev_pub() -> [u8; 32] {
    read_hex32("release-dev.pub.hex")
}

fn payload(version: &str) -> String {
    payload_at(version, "2027-03-01T10:00:00Z")
}

/// A release file's payload, signed at `at`.
fn payload_at(version: &str, at: &str) -> String {
    format!(
        r#"{{"kind":"crewline-release","version":"{version}","published_at":"{at}","notes_url":"https://github.com/Dhiva-Labs/crewline/releases/tag/v{version}","security":false}}"#
    )
}

/// A release file signed as the release script signs it.
fn signed(pair: &Ed25519KeyPair, payload: &str) -> Vec<u8> {
    let mut msg = CONTEXT.to_vec();
    msg.extend_from_slice(payload.as_bytes());
    envelope(payload, &hex_encode(pair.sign(&msg).as_ref()))
}

fn envelope(payload: &str, sig_hex: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "payload": payload, "signature": sig_hex })).unwrap()
}

#[test]
fn the_dev_key_pair_is_one_pair() {
    assert_eq!(dev_pair().public_key().as_ref(), &dev_pub());
}

#[test]
fn no_build_trusts_the_dev_key() {
    // The dev key's private half is in the repository: it must never be the
    // embedded key, and a build without the real key never checks.
    if let Some(k) = release_key::public_key() {
        assert_ne!(k, dev_pub(), "release_key.rs holds the development key");
    }
    let keyless = Policy { channel: Channel::Release, key: None };
    assert!(keyless.unavailable().is_some());
    assert!(!keyless.enabled(Some(true), Some("on")));
    if release_key::RELEASE_PUBLIC_KEY_HEX.is_none() {
        assert!(Policy::from_build().unavailable().is_some());
    }
}

#[test]
fn a_good_signature_is_accepted() {
    let r = update::verify(&signed(&dev_pair(), &payload("1.4.2")), &dev_pub()).unwrap();
    assert_eq!(r.version, "1.4.2");
    assert_eq!(r.notes_url.as_deref(), Some("https://github.com/Dhiva-Labs/crewline/releases/tag/v1.4.2"));
    assert!(!r.security);
}

#[test]
fn a_bad_signature_is_refused() {
    let pair = dev_pair();
    let good = signed(&pair, &payload("1.4.2"));
    let env: serde_json::Value = serde_json::from_slice(&good).unwrap();
    let sig = env["signature"].as_str().unwrap().to_string();
    let refused = |bytes: &[u8]| match update::verify(bytes, &dev_pub()) {
        Err(Error::Refused(m)) => m,
        other => panic!("expected a refusal, got {other:?}"),
    };

    // The payload changed after signing.
    let m = refused(&envelope(&payload("9.9.9"), &sig));
    assert!(m.contains("signature does not match"), "{m}");
    // One bit of the signature flipped.
    let mut bad = hex_decode(&sig).unwrap();
    bad[10] ^= 1;
    assert!(refused(&envelope(&payload("1.4.2"), &hex_encode(&bad))).contains("does not match"));
    // Not a signature at all.
    assert!(refused(&envelope(&payload("1.4.2"), "abcd")).contains("64 bytes"));
    assert!(refused(&envelope(&payload("1.4.2"), &"zz".repeat(64))).contains("64 bytes"));
    // Not the file at all.
    assert!(refused(b"<html>404</html>").contains("not readable"));
    assert!(refused(&vec![b' '; 70 * 1024]).contains("too big"));
    // Signed without the context line, as SHA256SUMS.sig is: refused, so the
    // checksum signature can never pass for a release file.
    let raw = pair.sign(payload("1.4.2").as_bytes());
    assert!(refused(&envelope(&payload("1.4.2"), &hex_encode(raw.as_ref()))).contains("does not match"));
    // Signed, but not a release, or with a link that is not https.
    let other = r#"{"kind":"teambrew-something","version":"1.4.2"}"#;
    assert!(refused(&signed(&pair, other)).contains("not a \"crewline-release\""));
    let http = payload("1.4.2").replace("https://", "http://");
    assert!(refused(&signed(&pair, &http)).contains("not under https://github.com/Dhiva-Labs/crewline/"));
    let elsewhere = payload("1.4.2").replace("github.com/Dhiva-Labs", "evil.example/Dhiva-Labs");
    assert!(refused(&signed(&pair, &elsewhere)).contains("not under"));
    // Under the repository, but out of its releases: an issue anyone can
    // write, or dot segments a browser resolves to another repository.
    for link in [
        "https://github.com/Dhiva-Labs/crewline/issues/7",
        "https://github.com/Dhiva-Labs/crewline/../../attacker/fix/releases",
        "https://github.com/Dhiva-Labs/crewline/releases/../../../attacker/fix",
        "https://github.com/Dhiva-Labs/crewline/releases/%2e%2e/x",
    ] {
        let p = payload("1.4.2").replace("https://github.com/Dhiva-Labs/crewline/releases/tag/v1.4.2", link);
        assert!(refused(&signed(&pair, &p)).contains("not under"), "{link}");
    }
    let badtime = payload_at("1.4.2", "yesterday");
    assert!(refused(&signed(&pair, &badtime)).contains("not an ISO 8601 time"));
    let nover = r#"{"kind":"crewline-release","version":"latest"}"#;
    assert!(update::verify(&signed(&pair, nover), &dev_pub()).is_err());
}

#[test]
fn the_wrong_key_is_refused() {
    let stranger = Ed25519KeyPair::from_seed_unchecked(&[9u8; 32]).unwrap();
    let file = signed(&stranger, &payload("1.4.2"));
    assert!(update::verify(&file, &dev_pub()).is_err());
    // And the stranger's file passes only with the stranger's key.
    let k: [u8; 32] = stranger.public_key().as_ref().try_into().unwrap();
    assert!(update::verify(&file, &k).is_ok());
}

/// Serves queued files and counts requests.
#[derive(Default)]
struct FakeFetcher {
    files: Mutex<Vec<Result<Vec<u8>>>>,
    urls: Mutex<Vec<String>>,
}

impl Fetcher for FakeFetcher {
    fn get(&self, url: &str) -> Result<Vec<u8>> {
        self.urls.lock().unwrap().push(url.to_string());
        let mut f = self.files.lock().unwrap();
        if f.is_empty() { Err(Error::Refused("no file queued".into())) } else { f.remove(0) }
    }
}

impl FakeFetcher {
    fn serve(&self, bytes: Vec<u8>) {
        self.files.lock().unwrap().push(Ok(bytes));
    }
    fn requests(&self) -> usize {
        self.urls.lock().unwrap().len()
    }
}

fn utc(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

fn dev_policy() -> Policy {
    Policy { channel: Channel::Release, key: Some(dev_pub()) }
}

#[test]
fn a_downgrade_or_a_replayed_older_file_is_refused() {
    let ws = common::workspace();
    let store = ws.svc.store();
    let pair = dev_pair();
    let f = FakeFetcher::default();
    let url = "https://example.test/crewline-release.json";
    let p = dev_policy();

    // This build is 0.0.1. A release older than it is never offered.
    f.serve(signed(&pair, &payload_at("0.0.0", "2027-02-01T10:00:00Z")));
    let (v, _) = update::check_now(store, &p, &f, url, utc("2027-03-01T10:00:00Z")).unwrap();
    assert_eq!(v, Verdict::Older);
    assert!(store.read(|c| update::status(c, &p)).unwrap().update.is_none());

    // A newer one is.
    f.serve(signed(&pair, &payload_at("1.4.2", "2027-03-02T09:00:00Z")));
    let (v, r) = update::check_now(store, &p, &f, url, utc("2027-03-02T10:00:00Z")).unwrap();
    assert_eq!((v, r.version.as_str()), (Verdict::Available, "1.4.2"));

    // Then an older, genuinely signed file is played back: refused, and the
    // notice of 1.4.2 stays.
    f.serve(signed(&pair, &payload_at("1.3.0", "2027-02-15T10:00:00Z")));
    let e = update::check_now(store, &p, &f, url, utc("2027-03-03T10:00:00Z")).unwrap_err();
    assert!(e.to_string().contains("the file for 1.4.2, signed 2027-03-02T09:00:00.000Z was already seen"), "{e}");
    let st = store.read(|c| update::status(c, &p)).unwrap();
    assert_eq!(st.update.map(|u| u.version).as_deref(), Some("1.4.2"));
    assert!(st.last_error.unwrap().contains("already seen"));
    // So is an old file of a higher version: the signing time decides.
    f.serve(signed(&pair, &payload_at("9.0.0", "2027-02-20T10:00:00Z")));
    assert!(update::check_now(store, &p, &f, url, utc("2027-03-03T11:00:00Z")).is_err());

    // A tampered file changes nothing either.
    f.serve(envelope(&payload("2.0.0"), &"00".repeat(64)));
    assert!(update::check_now(store, &p, &f, url, utc("2027-03-04T10:00:00Z")).is_err());
    let st = store.read(|c| update::status(c, &p)).unwrap();
    assert_eq!(st.update.map(|u| u.version).as_deref(), Some("1.4.2"));
}

#[test]
fn a_withdrawn_release_gives_way_to_a_lower_one_signed_later() {
    let ws = common::workspace();
    let store = ws.svc.store();
    let pair = dev_pair();
    let f = FakeFetcher::default();
    let url = "https://example.test/crewline-release.json";
    let p = dev_policy();

    f.serve(signed(&pair, &payload_at("1.4.0", "2027-03-01T10:00:00Z")));
    update::check_now(store, &p, &f, url, utc("2027-03-01T12:00:00Z")).unwrap();
    // 1.4.0 is withdrawn; 1.3.3, a security fix, is now GitHub's latest.
    let fix = payload_at("1.3.3", "2027-03-04T10:00:00Z").replace(r#""security":false"#, r#""security":true"#);
    f.serve(signed(&pair, &fix));
    let (v, r) = update::check_now(store, &p, &f, url, utc("2027-03-04T12:00:00Z")).unwrap();
    assert_eq!((v, r.version.as_str(), r.security), (Verdict::Available, "1.3.3", true));
    let st = store.read(|c| update::status(c, &p)).unwrap();
    assert_eq!(st.update.map(|u| u.version).as_deref(), Some("1.3.3"));
    assert!(st.last_error.is_none());
    // And 1.4.0's file played back now is the older one.
    f.serve(signed(&pair, &payload_at("1.4.0", "2027-03-01T10:00:00Z")));
    assert!(update::check_now(store, &p, &f, url, utc("2027-03-05T12:00:00Z")).is_err());
}

#[test]
fn a_file_dated_in_the_future_holds_nothing_back_for_long() {
    let ws = common::workspace();
    let store = ws.svc.store();
    let pair = dev_pair();
    let f = FakeFetcher::default();
    let url = "https://example.test/crewline-release.json";
    let p = dev_policy();

    // A forged file (a leaked key), dated far ahead, with a high version.
    f.serve(signed(&pair, &payload_at("999.0.0", "2099-01-01T00:00:00Z")));
    update::check_now(store, &p, &f, url, utc("2027-03-01T12:00:00Z")).unwrap();
    // The real latest release, signed before the check, is held back...
    f.serve(signed(&pair, &payload_at("1.4.0", "2027-02-27T10:00:00Z")));
    assert!(update::check_now(store, &p, &f, url, utc("2027-03-02T12:00:00Z")).is_err());
    // ...but the forged time counts only a day past its check, so the next
    // release is shown, not refused until 999.0.0 or 2099.
    f.serve(signed(&pair, &payload_at("1.4.1", "2027-03-03T10:00:00Z")));
    let (v, r) = update::check_now(store, &p, &f, url, utc("2027-03-03T12:00:00Z")).unwrap();
    assert_eq!((v, r.version.as_str()), (Verdict::Available, "1.4.1"));

    // A build with a new release key forgets what the old key's files said.
    let stranger = Ed25519KeyPair::from_seed_unchecked(&[5u8; 32]).unwrap();
    let new_key: [u8; 32] = stranger.public_key().as_ref().try_into().unwrap();
    let rotated = Policy { channel: Channel::Release, key: Some(new_key) };
    f.serve(signed(&stranger, &payload_at("1.3.0", "2027-01-01T10:00:00Z")));
    let (v, _) = update::check_now(store, &rotated, &f, url, utc("2027-03-04T12:00:00Z")).unwrap();
    assert_eq!(v, Verdict::Available);
}

#[test]
fn a_file_that_keeps_failing_backs_off_to_one_request_a_day() {
    let ws = common::workspace();
    let store = ws.svc.store();
    let f = Arc::new(FakeFetcher::default());
    let job = UpdateCheckJob { policy: dev_policy(), fetcher: f.clone(), url: "https://example.test/r.json".into() };
    let s = Scheduler::new(Hooks::default()).with(job);
    let t0 = utc("2027-03-01T10:00:00Z");
    // Nothing is queued: every request fails, as a missing file (404) would.
    let mut t = t0;
    let end = t0 + Duration::hours(90);
    while t < end {
        s.tick(store, ws.dir.path(), t);
        t += Duration::minutes(5);
    }
    // At 0, 3, 9 (3+6), 21 (9+12), 45, 69 hours: six, not one every 3 hours.
    assert_eq!(f.requests(), 6);
    let st = store.read(|c| update::status(c, &dev_policy())).unwrap();
    assert!(st.last_error.is_some());
    // One good answer, and it is once a day again.
    f.serve(signed(&dev_pair(), &payload_at("1.4.2", "2027-03-05T09:00:00Z")));
    s.tick(store, ws.dir.path(), t0 + Duration::hours(93));
    assert_eq!(f.requests(), 7);
    s.tick(store, ws.dir.path(), t0 + Duration::hours(96));
    assert_eq!(f.requests(), 7);
    s.tick(store, ws.dir.path(), t0 + Duration::hours(117));
    assert_eq!(f.requests(), 8);
}

/// A workspace file before setup: what the desktop's first-launch screen
/// sees.
fn before_setup() -> (tempfile::TempDir, teambrew_core::db::Store) {
    let d = tempfile::tempdir().unwrap();
    teambrew_core::config::prepare_data_dir(d.path()).unwrap();
    let lock = teambrew_core::ops::DataLock::try_acquire(d.path()).unwrap();
    let store = match teambrew_core::ops::upgrade::open_desktop(&lock).unwrap() {
        teambrew_core::ops::upgrade::Opened::Ready { store, .. } => store,
        _ => panic!("a new file opens"),
    };
    (d, store)
}

#[test]
fn the_first_launch_note_can_switch_the_check_before_setup() {
    let p = dev_policy();
    let t0 = utc("2027-03-01T10:00:00Z");
    let (_d, store) = before_setup();
    // The desktop window, before there is an owner: it may.
    let st = update::switch_for(&store, &p, AppKind::Desktop, None, false, t0).unwrap();
    assert!(!st.enabled);
    let st = update::switch_for(&store, &p, AppKind::Desktop, None, true, t0).unwrap();
    assert!(st.enabled);
    // A team server needs someone signed in.
    let e = update::switch_for(&store, &p, AppKind::Server, None, false, t0).unwrap_err();
    assert!(e.to_string().contains("Sign in"), "{e}");

    // After setup: the owner may; nobody else, and no one unnamed.
    let ws = common::workspace();
    let owner = ws.owner.user_id.clone().unwrap();
    let store = ws.svc.store();
    assert!(!update::switch_for(store, &p, AppKind::Desktop, Some(&owner), false, t0).unwrap().enabled);
    assert!(update::switch_for(store, &p, AppKind::Server, Some(&owner), true, t0).unwrap().enabled);
    assert!(update::switch_for(store, &p, AppKind::Desktop, None, false, t0).is_err());
    assert!(update::switch_for(store, &p, AppKind::Server, Some("someone-else"), false, t0).is_err());
    assert!(store.read(|c| update::status(c, &p)).unwrap().enabled, "the refused switches changed nothing");
}

#[test]
fn no_request_before_the_workspace_is_set_up() {
    let (d, store) = before_setup();
    let f = Arc::new(FakeFetcher::default());
    let job = UpdateCheckJob { policy: dev_policy(), fetcher: f.clone(), url: "https://example.test/r.json".into() };
    let s = Scheduler::new(Hooks::default()).with(job);
    let r = s.tick(&store, d.path(), utc("2027-03-01T10:00:00Z")).remove(0);
    assert_eq!(r.note.as_deref(), Some("the workspace is not set up yet"), "{r:?}");
    assert_eq!(f.requests(), 0);
}

#[test]
fn the_job_checks_once_a_day_and_only_when_switched_on() {
    let ws = common::workspace();
    let store = ws.svc.store();
    let pair = dev_pair();
    let f = Arc::new(FakeFetcher::default());
    let job = UpdateCheckJob { policy: dev_policy(), fetcher: f.clone(), url: "https://example.test/r.json".into() };
    let s = Scheduler::new(Hooks::default()).with(job);
    let t0 = utc("2027-03-01T10:00:00Z");
    let run = |t: DateTime<Utc>| s.tick(store, ws.dir.path(), t).remove(0);

    f.serve(signed(&pair, &payload("1.4.2")));
    let r = run(t0);
    assert_eq!((r.done, r.error.as_deref()), (1, None), "{r:?}");
    assert_eq!(f.requests(), 1);
    assert_eq!(f.urls.lock().unwrap()[0], "https://example.test/r.json");
    run(t0 + Duration::hours(1));
    run(t0 + Duration::hours(23));
    assert_eq!(f.requests(), 1, "one request a day");
    f.serve(signed(&pair, &payload("1.4.2")));
    run(t0 + Duration::hours(24));
    assert_eq!(f.requests(), 2);

    // A failed request is tried again a few hours later, not every tick.
    let r = run(t0 + Duration::hours(48));
    assert!(r.error.is_some());
    assert_eq!(f.requests(), 3);
    run(t0 + Duration::hours(49));
    assert_eq!(f.requests(), 3);
    f.serve(signed(&pair, &payload("1.5.0")));
    run(t0 + Duration::hours(51));
    assert_eq!(f.requests(), 4);

    // Switched off: no request at all.
    update::set_enabled(store, &dev_policy(), false, t0).unwrap();
    run(t0 + Duration::hours(100));
    assert_eq!(f.requests(), 4);
    let st = store.read(|c| update::status(c, &dev_policy())).unwrap();
    assert!(!st.enabled);
    assert_eq!(st.update.map(|u| u.version).as_deref(), Some("1.5.0"));

    // The snap and the Store never check, whatever the switch says.
    for channel in [Channel::Snap, Channel::Store] {
        let p = Policy { channel, key: Some(dev_pub()) };
        assert!(update::set_enabled(store, &p, true, t0).is_err());
        let job = UpdateCheckJob { policy: p, fetcher: f.clone(), url: "https://example.test/r.json".into() };
        let s = Scheduler::new(Hooks::default()).with(job);
        s.tick(store, ws.dir.path(), t0 + Duration::hours(200));
    }
    assert_eq!(f.requests(), 4);
}

fn have(cmd: &str) -> bool {
    Command::new("sh").arg("-c").arg(format!("command -v {cmd}")).output().is_ok_and(|o| o.status.success())
}

#[test]
fn the_release_script_signs_what_the_app_verifies() {
    if !have("openssl") || !have("sha256sum") {
        eprintln!("skipped: openssl or sha256sum is not installed");
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let t = tempfile::tempdir().unwrap();
    let rel = t.path().join("release");
    std::fs::create_dir(&rel).unwrap();
    std::fs::write(rel.join("teambrew_1.2.3_amd64.deb"), b"a package").unwrap();
    std::fs::write(rel.join("teambrew-x86_64-linux"), b"a binary").unwrap();
    let out = Command::new("bash")
        .arg(root.join("scripts/release-checksums.sh"))
        .arg(&rel)
        .args(["--key"])
        .arg(data_dir().join("release-dev.key"))
        .args(["--version", "1.2.3", "--security"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));

    // The update check's file.
    let r = update::verify(&std::fs::read(rel.join("crewline-release.json")).unwrap(), &dev_pub()).unwrap();
    assert_eq!(r.version, "1.2.3");
    assert!(r.security);
    assert!(update::verify(&std::fs::read(rel.join("crewline-release.json")).unwrap(), &[3u8; 32]).is_err());

    // SHA256SUMS and its raw signature.
    let sums = std::fs::read(rel.join("SHA256SUMS")).unwrap();
    let text = String::from_utf8(sums.clone()).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");
    assert!(text.contains("  teambrew_1.2.3_amd64.deb"));
    let sig = std::fs::read(rel.join("SHA256SUMS.sig")).unwrap();
    assert_eq!(sig.len(), 64);
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, dev_pub()).verify(&sums, &sig).unwrap();

    // Checksums only, as CI runs it: no key, no signed files.
    let ci = t.path().join("ci");
    std::fs::create_dir(&ci).unwrap();
    std::fs::write(ci.join("a.deb"), b"x").unwrap();
    let out = Command::new("bash").arg(root.join("scripts/release-checksums.sh")).arg(&ci).output().unwrap();
    assert!(out.status.success());
    assert!(ci.join("SHA256SUMS").exists());
    assert!(!ci.join("SHA256SUMS.sig").exists() && !ci.join("crewline-release.json").exists());

    // A notes link out of the project's releases is refused before
    // anything is signed.
    for link in [
        "https://github.com/Dhiva-Labs/crewline/../../evil/x/releases",
        "https://github.com/Dhiva-Labs/crewline/issues/1",
        "https://github.com/Dhiva-Labs/crewline/releases/tag/v1?x=1",
    ] {
        let out = Command::new("bash")
            .arg(root.join("scripts/release-checksums.sh"))
            .arg(&ci)
            .arg("--key")
            .arg(data_dir().join("release-dev.key"))
            .args(["--version", "1.2.3", "--notes-url", link])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{link}");
        assert!(!ci.join("crewline-release.json").exists());
    }

    // A version the payload can't carry safely is refused.
    let out = Command::new("bash")
        .arg(root.join("scripts/release-checksums.sh"))
        .arg(&ci)
        .arg("--key")
        .arg(data_dir().join("release-dev.key"))
        .args(["--version", "1.2.3\",\"security\":true"])
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn the_dev_pem_holds_the_same_key() {
    if !have("openssl") {
        eprintln!("skipped: openssl is not installed");
        return;
    }
    let out = Command::new("openssl")
        .args(["pkey", "-pubout", "-outform", "DER", "-in"])
        .arg(data_dir().join("release-dev.key"))
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(&out.stdout[out.stdout.len() - 32..], &dev_pub());
}
