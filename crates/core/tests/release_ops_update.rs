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
use crewline_core::error::{Error, Result};
use crewline_core::features::release_ops::jobs::{Hooks, Scheduler};
use crewline_core::features::release_ops::release_key::{self, hex_decode, hex_encode};
use crewline_core::features::release_ops::update::{self, CONTEXT, Channel, Fetcher, Policy, UpdateCheckJob, Verdict};
use ring::signature::{Ed25519KeyPair, KeyPair};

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
    format!(
        r#"{{"kind":"crewline-release","version":"{version}","published_at":"2027-03-01T10:00:00Z","notes_url":"https://github.com/Dhiva-Labs/crewline/releases/tag/v{version}","security":false}}"#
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
    let other = r#"{"kind":"crewline-something","version":"1.4.2"}"#;
    assert!(refused(&signed(&pair, other)).contains("not a \"crewline-release\""));
    let http = payload("1.4.2").replace("https://", "http://");
    assert!(refused(&signed(&pair, &http)).contains("not under https://github.com/Dhiva-Labs/crewline/"));
    let elsewhere = payload("1.4.2").replace("github.com/Dhiva-Labs", "evil.example/Dhiva-Labs");
    assert!(refused(&signed(&pair, &elsewhere)).contains("not under"));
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
    f.serve(signed(&pair, &payload("0.0.0")));
    let (v, _) = update::check_now(store, &p, &f, url, utc("2027-03-01T10:00:00Z")).unwrap();
    assert_eq!(v, Verdict::Older);
    assert!(store.read(|c| update::status(c, &p)).unwrap().update.is_none());

    // A newer one is.
    f.serve(signed(&pair, &payload("1.4.2")));
    let (v, r) = update::check_now(store, &p, &f, url, utc("2027-03-02T10:00:00Z")).unwrap();
    assert_eq!((v, r.version.as_str()), (Verdict::Available, "1.4.2"));

    // Then an older, genuinely signed file is played back: refused, and the
    // notice of 1.4.2 stays.
    f.serve(signed(&pair, &payload("1.3.0")));
    let e = update::check_now(store, &p, &f, url, utc("2027-03-03T10:00:00Z")).unwrap_err();
    assert!(e.to_string().contains("1.4.2 was already seen"), "{e}");
    let st = store.read(|c| update::status(c, &p)).unwrap();
    assert_eq!(st.update.map(|u| u.version).as_deref(), Some("1.4.2"));
    assert!(st.last_error.unwrap().contains("already seen"));

    // A tampered file changes nothing either.
    f.serve(envelope(&payload("2.0.0"), &"00".repeat(64)));
    assert!(update::check_now(store, &p, &f, url, utc("2027-03-04T10:00:00Z")).is_err());
    let st = store.read(|c| update::status(c, &p)).unwrap();
    assert_eq!(st.update.map(|u| u.version).as_deref(), Some("1.4.2"));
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
    std::fs::write(rel.join("crewline_1.2.3_amd64.deb"), b"a package").unwrap();
    std::fs::write(rel.join("crewline-x86_64-linux"), b"a binary").unwrap();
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
    assert!(text.contains("  crewline_1.2.3_amd64.deb"));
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
