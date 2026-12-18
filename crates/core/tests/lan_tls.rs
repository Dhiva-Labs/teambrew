//! The TLS manager and the pinned verifier (D16, section 10): issuance,
//! reissue, files, and the four verdicts (good chain, wrong CA, wrong host,
//! expired), plus name constraints and the fingerprint format.

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use chrono::{Duration, Utc};
use crewline_core::features::lan::pin::{CaPin, PinnedVerifier, ProbeVerifier};
use crewline_core::features::lan::tls::{CaOptions, TlsManager, pem_decode};
use rustls::client::danger::ServerCertVerifier;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};

fn opts() -> CaOptions {
    CaOptions { local_name: Some("asha-laptop.local".into()), name_constraints: true }
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn sn(s: &str) -> ServerName<'static> {
    ServerName::try_from(s.to_string()).unwrap()
}

/// Runs the pinned verifier the way rustls does during a handshake.
fn verify(
    v: &PinnedVerifier,
    leaf: &CertificateDer<'_>,
    rest: &[CertificateDer<'_>],
    host: &str,
) -> Result<(), rustls::Error> {
    v.verify_server_cert(leaf, rest, &sn(host), &[], UnixTime::now()).map(|_| ())
}

#[test]
fn issues_a_ca_and_leaf_with_private_files() {
    let d = tempfile::tempdir().unwrap();
    let m = TlsManager::create(d.path(), &opts()).unwrap();
    m.ensure_leaf(&names(&["192.168.1.20", "asha-laptop.local"])).unwrap();
    let lan = d.path().join("lan");
    assert_eq!(std::fs::metadata(&lan).unwrap().permissions().mode() & 0o777, 0o700);
    for f in ["ca.key.pem", "ca.cert.pem", "leaf.key.pem", "leaf.cert.pem", "tls.json"] {
        let mode = std::fs::metadata(lan.join(f)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{f}");
    }
    assert!(m.is_constrained());
    assert_eq!(m.permitted_dns().as_deref(), Some("asha-laptop.local"));
    assert_eq!(m.leaf_names(), names(&["192.168.1.20", "asha-laptop.local"]));
    // The CA PEM written to disk is what export-ca prints.
    assert_eq!(std::fs::read_to_string(lan.join("ca.cert.pem")).unwrap(), m.ca_pem());
    assert_eq!(m.chain().len(), 2);
}

#[test]
fn good_chain_passes_for_ip_and_local_name() {
    let d = tempfile::tempdir().unwrap();
    let m = TlsManager::create(d.path(), &opts()).unwrap();
    m.ensure_leaf(&names(&["192.168.1.20", "fd12:3456::20", "asha-laptop.local"])).unwrap();
    let v = PinnedVerifier::new(m.ca_pin());
    let chain = m.chain();
    for host in ["192.168.1.20", "fd12:3456::20", "asha-laptop.local"] {
        verify(&v, &chain[0], &chain[1..], host).unwrap_or_else(|e| panic!("{host}: {e}"));
    }
    assert_eq!(v.last_leaf().unwrap(), chain[0]);
}

#[test]
fn wrong_ca_is_refused() {
    let d1 = tempfile::tempdir().unwrap();
    let d2 = tempfile::tempdir().unwrap();
    let ours = TlsManager::create(d1.path(), &opts()).unwrap();
    let theirs = TlsManager::create(d2.path(), &opts()).unwrap();
    ours.ensure_leaf(&names(&["192.168.1.20"])).unwrap();
    theirs.ensure_leaf(&names(&["192.168.1.20"])).unwrap();
    let v = PinnedVerifier::new(ours.ca_pin());
    let chain = theirs.chain();
    assert!(verify(&v, &chain[0], &chain[1..], "192.168.1.20").is_err());
    // A root hash match alone is never enough: an attacker who sends our
    // (public) CA certificate beside a leaf from their own CA is refused.
    let mixed = vec![ours.ca_der().clone()];
    let err = verify(&v, &chain[0], &mixed, "192.168.1.20").unwrap_err();
    assert!(format!("{err:?}").contains("BadSignature") || format!("{err:?}").contains("UnknownIssuer"), "{err:?}");
    // And no CA in the chain at all.
    assert!(verify(&v, &chain[0], &[], "192.168.1.20").is_err());
}

#[test]
fn wrong_host_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let m = TlsManager::create(d.path(), &opts()).unwrap();
    m.ensure_leaf(&names(&["192.168.1.20", "asha-laptop.local"])).unwrap();
    let v = PinnedVerifier::new(m.ca_pin());
    let chain = m.chain();
    for host in ["192.168.1.21", "other.local", "10.0.0.1"] {
        let err = verify(&v, &chain[0], &chain[1..], host).unwrap_err();
        assert!(format!("{err:?}").contains("NotValidForName"), "{host}: {err:?}");
    }
}

#[test]
fn expired_and_not_yet_valid_leaves_are_refused() {
    let d = tempfile::tempdir().unwrap();
    let m = TlsManager::create(d.path(), &opts()).unwrap();
    let v = PinnedVerifier::new(m.ca_pin());
    let today = Utc::now().date_naive();
    let old =
        m.issue_leaf_dated(&names(&["192.168.1.20"]), today - Duration::days(400), today - Duration::days(2)).unwrap();
    let err = verify(&v, &old.cert, std::slice::from_ref(m.ca_der()), "192.168.1.20").unwrap_err();
    assert!(format!("{err:?}").contains("Expired"), "{err:?}");
    let future =
        m.issue_leaf_dated(&names(&["192.168.1.20"]), today + Duration::days(2), today + Duration::days(30)).unwrap();
    let err = verify(&v, &future.cert, std::slice::from_ref(m.ca_der()), "192.168.1.20").unwrap_err();
    assert!(format!("{err:?}").contains("NotValidYet"), "{err:?}");
}

#[test]
fn reissue_on_address_change_keeps_the_pin() {
    let d = tempfile::tempdir().unwrap();
    let m = TlsManager::create(d.path(), &opts()).unwrap();
    assert!(m.ensure_leaf(&names(&["192.168.1.20", "asha-laptop.local"])).unwrap());
    let pin = m.ca_pin();
    let first = m.leaf_der();
    // Same names: nothing to do.
    assert!(!m.ensure_leaf(&names(&["asha-laptop.local", "192.168.1.20"])).unwrap());
    assert_eq!(m.leaf_der(), first);
    // New address: a new leaf, the same CA.
    assert!(m.ensure_leaf(&names(&["192.168.1.57", "asha-laptop.local"])).unwrap());
    assert_ne!(m.leaf_der(), first);
    assert_eq!(m.ca_pin(), pin);
    let v = PinnedVerifier::new(pin);
    let chain = m.chain();
    verify(&v, &chain[0], &chain[1..], "192.168.1.57").unwrap();
    assert!(verify(&v, &chain[0], &chain[1..], "192.168.1.20").is_err());
}

fn pem(label: &str, der: &[u8]) -> String {
    let b64 = data_encoding::BASE64.encode(der);
    let lines: Vec<&str> = b64.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap()).collect();
    format!("-----BEGIN {label}-----\n{}\n-----END {label}-----\n", lines.join("\n"))
}

#[test]
fn a_leaf_that_tls_json_does_not_describe_is_made_again_on_open() {
    let d = tempfile::tempdir().unwrap();
    let lan = d.path().join("lan");
    let m = TlsManager::create(d.path(), &opts()).unwrap();
    m.ensure_leaf(&names(&["192.168.1.20"])).unwrap();
    let first = m.leaf_der();
    // A tls.json from before it named its leaf still keeps that leaf.
    let meta = lan.join("tls.json");
    let mut j: serde_json::Value = serde_json::from_slice(&std::fs::read(&meta).unwrap()).unwrap();
    assert!(j.as_object_mut().unwrap().remove("leaf_sha256").is_some());
    std::fs::write(&meta, serde_json::to_vec_pretty(&j).unwrap()).unwrap();
    assert_eq!(TlsManager::open(d.path()).unwrap().leaf_der(), first);
    m.ensure_leaf(&names(&["192.168.1.21"])).unwrap();
    m.ensure_leaf(&names(&["192.168.1.20"])).unwrap();
    let current = m.leaf_der();
    // A reissue for a new address that stopped after the key and the
    // certificate, before tls.json: a sound pair for 192.168.1.57 on disk,
    // while tls.json still describes the leaf for 192.168.1.20.
    let today = Utc::now().date_naive();
    let moved =
        m.issue_leaf_dated(&names(&["192.168.1.57"]), today - Duration::days(1), today + Duration::days(397)).unwrap();
    std::fs::write(lan.join("leaf.key.pem"), pem("PRIVATE KEY", &moved.key_pkcs8)).unwrap();
    std::fs::write(lan.join("leaf.cert.pem"), pem("CERTIFICATE", &moved.cert)).unwrap();
    drop(m);
    // Back on the old address, ensure_leaf trusts tls.json, so the leaf
    // served must be one tls.json describes.
    let m = TlsManager::open(d.path()).unwrap();
    m.ensure_leaf(&names(&["192.168.1.20"])).unwrap();
    assert_ne!(m.leaf_der(), moved.cert);
    assert_ne!(m.leaf_der(), current);
    let chain = m.chain();
    verify(&PinnedVerifier::new(m.ca_pin()), &chain[0], &chain[1..], "192.168.1.20").unwrap();
    assert_eq!(m.leaf_names(), names(&["192.168.1.20"]));
}

#[test]
fn a_leaf_issued_after_reload_verifies_against_the_ca_exported_before() {
    let d = tempfile::tempdir().unwrap();
    let exported = {
        let m = TlsManager::create(d.path(), &opts()).unwrap();
        m.ensure_leaf(&names(&["192.168.1.20"])).unwrap();
        CertificateDer::from(pem_decode("CERTIFICATE", &m.ca_pem()).unwrap())
    };
    let m = TlsManager::open(d.path()).unwrap();
    assert_eq!(m.leaf_names(), names(&["192.168.1.20"]));
    assert!(m.ensure_leaf(&names(&["192.168.1.33"])).unwrap());
    let pin = CaPin::of_cert(&exported).unwrap();
    assert_eq!(pin, m.ca_pin());
    // The stored CA copy, with the server sending only its leaf.
    let v = PinnedVerifier::with_stored_ca(pin, exported).unwrap();
    verify(&v, &m.leaf_der(), &[], "192.168.1.33").unwrap();
}

#[test]
fn rotate_ca_breaks_old_pins() {
    let d = tempfile::tempdir().unwrap();
    let m = TlsManager::create(d.path(), &opts()).unwrap();
    let old = m.ca_pin();
    let m2 = TlsManager::create(d.path(), &opts()).unwrap();
    m2.ensure_leaf(&names(&["192.168.1.20"])).unwrap();
    assert_ne!(m2.ca_pin(), old);
    let v = PinnedVerifier::new(old);
    let chain = m2.chain();
    assert!(verify(&v, &chain[0], &chain[1..], "192.168.1.20").is_err());
}

#[test]
fn name_constraints_refuse_public_names_and_the_control_passes() {
    let d = tempfile::tempdir().unwrap();
    let constrained = TlsManager::create(d.path(), &opts()).unwrap();
    let v = PinnedVerifier::new(constrained.ca_pin());
    let today = Utc::now().date_naive();
    let ca = std::slice::from_ref(constrained.ca_der());
    for host in ["example.com", "8.8.8.8", "other-host.local", "169.254.1.1", "127.0.0.1"] {
        let leaf = constrained
            .issue_leaf_dated(&names(&[host]), today - Duration::days(1), today + Duration::days(30))
            .unwrap();
        let err = verify(&v, &leaf.cert, ca, host).unwrap_err();
        assert!(format!("{err:?}").contains("NameConstraintViolation"), "{host}: {err:?}");
    }
    // The control: the same names from an unconstrained CA pass.
    let d2 = tempfile::tempdir().unwrap();
    let open = TlsManager::create(d2.path(), &CaOptions { local_name: None, name_constraints: false }).unwrap();
    let v2 = PinnedVerifier::new(open.ca_pin());
    for host in ["example.com", "8.8.8.8"] {
        let leaf =
            open.issue_leaf_dated(&names(&[host]), today - Duration::days(1), today + Duration::days(30)).unwrap();
        verify(&v2, &leaf.cert, std::slice::from_ref(open.ca_der()), host).unwrap_or_else(|e| panic!("{host}: {e}"));
    }
    // ensure_leaf never puts a name the CA cannot sign into the leaf.
    assert_eq!(
        constrained.allowed_names(&names(&[
            "192.168.1.20",
            "8.8.8.8",
            "fe80::1",
            "asha-laptop.local",
            "x.example.com"
        ])),
        names(&["192.168.1.20", "asha-laptop.local"])
    );
}

#[test]
fn a_ca_without_a_local_name_signs_no_dns_name() {
    let d = tempfile::tempdir().unwrap();
    let m = TlsManager::create(d.path(), &CaOptions { local_name: None, name_constraints: true }).unwrap();
    assert_eq!(m.permitted_dns().as_deref(), Some("crewline.invalid"));
    let v = PinnedVerifier::new(m.ca_pin());
    let today = Utc::now().date_naive();
    let leaf =
        m.issue_leaf_dated(&names(&["printer.local"]), today - Duration::days(1), today + Duration::days(9)).unwrap();
    assert!(verify(&v, &leaf.cert, std::slice::from_ref(m.ca_der()), "printer.local").is_err());
}

#[test]
fn the_fingerprint_matches_openssl_on_the_fixture() {
    // tests/lan_fixtures/ca.pem was made by openssl; ca.spki.sha256 is
    // `openssl x509 -pubkey -noout | openssl pkey -pubin -outform der | sha256`.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/lan_fixtures");
    let pem = std::fs::read_to_string(dir.join("ca.pem")).unwrap();
    let want = std::fs::read_to_string(dir.join("ca.spki.sha256")).unwrap().trim().to_string();
    let pin = CaPin::of_cert(&CertificateDer::from(pem_decode("CERTIFICATE", &pem).unwrap())).unwrap();
    assert_eq!(pin.to_hex(), want);
    assert_eq!(pin.hex16(), want[..16]);
    assert_eq!(CaPin::from_b64url(&pin.to_b64url()).unwrap(), pin);
    let shown = pin.display();
    assert_eq!(shown.len(), 19);
    assert_eq!(shown.split('-').count(), 4);
    assert!(pin.display_matches(&shown.to_lowercase().replace('-', " ")));
    assert!(!pin.display_matches(&shown[..14]));
    // The manager's own pin is the same hash, taken from the key.
    let d = tempfile::tempdir().unwrap();
    let m = TlsManager::create(d.path(), &opts()).unwrap();
    assert_eq!(CaPin::of_cert(m.ca_der()).unwrap(), m.ca_pin());
}

#[test]
fn the_probe_finds_the_presented_ca_only_when_it_signs_the_leaf() {
    let d = tempfile::tempdir().unwrap();
    let m = TlsManager::create(d.path(), &opts()).unwrap();
    m.ensure_leaf(&names(&["192.168.1.20"])).unwrap();
    let p = Arc::new(ProbeVerifier::default());
    let chain = m.chain();
    p.verify_server_cert(&chain[0], &chain[1..], &sn("192.168.1.20"), &[], UnixTime::now()).unwrap();
    assert_eq!(p.found().unwrap().0, m.ca_pin());
    let p2 = ProbeVerifier::default();
    assert!(p2.verify_server_cert(&chain[0], &chain[1..], &sn("192.168.1.99"), &[], UnixTime::now()).is_err());
    assert!(p2.found().is_none());
}

#[test]
fn chains_through_an_intermediate_to_the_pin() {
    // Fixed certificates made with openssl (desktop/test/fixtures/lan): a
    // CA, an intermediate (CA:TRUE, pathlen 0) and a leaf it signed, as
    // Caddy's internal CA serves them.
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../desktop/test/fixtures/lan");
    let der = |f: &str| {
        CertificateDer::from(pem_decode("CERTIFICATE", &std::fs::read_to_string(dir.join(f)).unwrap()).unwrap())
    };
    let (ca, inter, leaf) = (der("ca.pem"), der("inter.pem"), der("leaf-via-inter.pem"));
    let pin = CaPin::from_b64url(std::fs::read_to_string(dir.join("ca.pin")).unwrap().trim()).unwrap();
    assert_eq!(CaPin::of_cert(&ca).unwrap(), pin);
    let v = PinnedVerifier::new(pin);
    verify(&v, &leaf, &[inter.clone(), ca.clone()], "192.168.1.20").unwrap();
    verify(&v, &leaf, &[ca.clone(), inter.clone()], "asha-laptop.local").unwrap();
    // Without the intermediate the leaf cannot reach the CA.
    assert!(verify(&v, &leaf, std::slice::from_ref(&ca), "192.168.1.20").is_err());
    // With the CA stored at join time, the server may send only the
    // intermediate.
    let stored = PinnedVerifier::with_stored_ca(pin, ca.clone()).unwrap();
    verify(&stored, &leaf, std::slice::from_ref(&inter), "192.168.1.20").unwrap();
    // A pin on the intermediate's key is accepted too: whichever key the pin
    // names becomes the only trust anchor (lan-pin.js agrees). Invites carry
    // the root's pin, so this only matters for a hand-made pin.
    let inter_pin = PinnedVerifier::new(CaPin::of_cert(&inter).unwrap());
    verify(&inter_pin, &leaf, &[inter.clone(), ca.clone()], "192.168.1.20").unwrap();
    // A pin on the leaf's own key anchors nothing.
    let leaf_pin = PinnedVerifier::new(CaPin::of_cert(&leaf).unwrap());
    assert!(verify(&leaf_pin, &leaf, &[inter, ca], "192.168.1.20").is_err());
}

#[test]
fn the_probe_shows_the_root_through_an_intermediate_and_refuses_a_chain_without_it() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../desktop/test/fixtures/lan");
    let der = |f: &str| {
        CertificateDer::from(pem_decode("CERTIFICATE", &std::fs::read_to_string(dir.join(f)).unwrap()).unwrap())
    };
    let (ca, inter, leaf) = (der("ca.pem"), der("inter.pem"), der("leaf-via-inter.pem"));
    let root = CaPin::from_b64url(std::fs::read_to_string(dir.join("ca.pin")).unwrap().trim()).unwrap();
    let probe = |chain: &[CertificateDer<'static>], host: &str| {
        let p = ProbeVerifier::default();
        let r = p.verify_server_cert(&leaf, chain, &sn(host), &[], UnixTime::now()).map(|_| ());
        (r, p.found().map(|(pin, _)| pin), p.intermediate_only())
    };
    // The root, in either order: never the intermediate, whose key Caddy
    // replaces about weekly.
    for chain in [[inter.clone(), ca.clone()], [ca.clone(), inter.clone()]] {
        let (r, found, only) = probe(&chain, "192.168.1.20");
        r.unwrap();
        assert_eq!(found, Some(root));
        assert_ne!(found, Some(CaPin::of_cert(&inter).unwrap()));
        assert!(!only);
    }
    // Caddy's internal CA usually sends only the intermediate: there is no
    // root fingerprint to compare, so nothing is found and the reason is kept.
    let (r, found, only) = probe(std::slice::from_ref(&inter), "192.168.1.20");
    assert!(r.is_err());
    assert_eq!(found, None);
    assert!(only);
    // The full chain for the wrong host: refused, and not called a missing root.
    let (r, found, only) = probe(&[inter.clone(), ca.clone()], "192.168.1.99");
    assert!(r.is_err());
    assert_eq!(found, None);
    assert!(!only);
    // The intermediate alone for the wrong host is a broken chain, too.
    assert!(!probe(std::slice::from_ref(&inter), "192.168.1.99").2);
    // Nothing that issued the leaf.
    let (r, found, only) = probe(std::slice::from_ref(&der("other-ca.pem")), "192.168.1.20");
    assert!(r.is_err() && found.is_none() && !only);
}
