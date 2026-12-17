//! The instance key and what it signs (D17): the hello with its binding,
//! the moved-to notice, the separation of the two contexts, and the proof
//! a host accepts before it fences itself.

use std::os::unix::fs::PermissionsExt;

use crewline_core::features::lan::identity::{
    Binding, Epoch, EpochOrder, HELLO_CONTEXT, HelloCheck, IdentityError, InstanceKey, MOVED_TO_CONTEXT, MovedToNotice,
    ProofOutcome, SignedHello, b64, check_proof, new_nonce, verify_hello, verify_moved_to,
};

const ID: &str = "0193f9a0-7b2c-7def-8abc-0123456789ab";

fn epoch(counter: u64, nonce: &str) -> Epoch {
    Epoch { counter, nonce: nonce.into() }
}

fn lan(leaf: [u8; 32]) -> Binding {
    Binding { public_url: None, leaf_key_sha256: Some(leaf) }
}

#[test]
fn a_fresh_hello_verifies_with_its_leaf_binding() {
    let k = InstanceKey::generate().unwrap();
    let n = new_nonce();
    let leaf = [7u8; 32];
    let h = k.sign_hello(ID, &epoch(3, "aa"), &n, &lan(leaf));
    let pk = k.public_key();
    let v = verify_hello(
        &h,
        &HelloCheck {
            nonce: Some(&n),
            seen_leaf_sha256: Some(&leaf),
            expected_key: Some(&pk),
            expected_instance_id: Some(ID),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(v.epoch, epoch(3, "aa"));
    assert_eq!(v.public_key, pk);
    // It survives JSON.
    let back: SignedHello = serde_json::from_str(&serde_json::to_string(&h).unwrap()).unwrap();
    assert_eq!(back, h);
}

#[test]
fn every_tampered_field_fails() {
    let k = InstanceKey::generate().unwrap();
    let n = new_nonce();
    let leaf = [7u8; 32];
    let h = k.sign_hello(ID, &epoch(3, "aa"), &n, &lan(leaf));
    let check = HelloCheck { nonce: Some(&n), seen_leaf_sha256: Some(&leaf), ..Default::default() };

    let mut e = h.clone();
    e.epoch.counter = 4;
    assert_eq!(verify_hello(&e, &check), Err(IdentityError::BadSignature));
    let mut e = h.clone();
    e.instance_id = "0193f9a0-0000-7def-8abc-0123456789ab".into();
    assert_eq!(verify_hello(&e, &check), Err(IdentityError::BadSignature));
    let mut e = h.clone();
    e.leaf_key_sha256 = Some(b64(&[8u8; 32]));
    assert_eq!(verify_hello(&e, &check), Err(IdentityError::BadSignature));
    // Another key signing the same content is not this instance.
    let other = InstanceKey::generate().unwrap();
    let forged = other.sign_hello(ID, &epoch(3, "aa"), &n, &lan(leaf));
    let pk = k.public_key();
    assert_eq!(
        verify_hello(&forged, &HelloCheck { expected_key: Some(&pk), ..check.clone() }),
        Err(IdentityError::KeyMismatch)
    );
    // Swapping in our public key does not make the forged signature ours.
    let mut swapped = forged.clone();
    swapped.public_key = b64(&pk);
    assert_eq!(verify_hello(&swapped, &check), Err(IdentityError::BadSignature));
}

#[test]
fn the_binding_and_nonce_are_checked() {
    let k = InstanceKey::generate().unwrap();
    let n = new_nonce();
    let h = k.sign_hello(ID, &epoch(1, "aa"), &n, &lan([7u8; 32]));
    // A valid signature relayed through another TLS leaf is refused.
    let other_leaf = [9u8; 32];
    assert_eq!(
        verify_hello(&h, &HelloCheck { nonce: Some(&n), seen_leaf_sha256: Some(&other_leaf), ..Default::default() }),
        Err(IdentityError::BindingMismatch)
    );
    // An old answer replayed to a new request.
    let n2 = new_nonce();
    assert_eq!(
        verify_hello(&h, &HelloCheck { nonce: Some(&n2), seen_leaf_sha256: Some(&[7u8; 32]), ..Default::default() }),
        Err(IdentityError::StaleNonce)
    );
    // No binding to check at all.
    assert_eq!(
        verify_hello(&h, &HelloCheck { nonce: Some(&n), ..Default::default() }),
        Err(IdentityError::BindingMissing)
    );
    // A hello with no leaf binding, checked on a LAN.
    let bare = k.sign_hello(ID, &epoch(1, "aa"), &n, &Binding::default());
    assert_eq!(
        verify_hello(&bare, &HelloCheck { nonce: Some(&n), seen_leaf_sha256: Some(&[7u8; 32]), ..Default::default() }),
        Err(IdentityError::BindingMissing)
    );
    // public_url binding on a server.
    let srv = k.sign_hello(
        ID,
        &epoch(1, "aa"),
        &n,
        &Binding { public_url: Some("https://team.example.org".into()), leaf_key_sha256: None },
    );
    verify_hello(
        &srv,
        &HelloCheck { nonce: Some(&n), connected_url: Some("https://TEAM.example.org:443/"), ..Default::default() },
    )
    .unwrap();
    assert_eq!(
        verify_hello(
            &srv,
            &HelloCheck { nonce: Some(&n), connected_url: Some("https://evil.example.net"), ..Default::default() }
        ),
        Err(IdentityError::BindingMismatch)
    );
    // A LAN box binds both: the leaf it showed and its public_url.
    let leaf = [7u8; 32];
    let lanbox = k.sign_hello(
        ID,
        &epoch(1, "aa"),
        &n,
        &Binding { public_url: Some("https://192.168.1.20:47300".into()), leaf_key_sha256: Some(leaf) },
    );
    let both = |url| HelloCheck {
        nonce: Some(&n),
        seen_leaf_sha256: Some(&leaf),
        connected_url: Some(url),
        ..Default::default()
    };
    verify_hello(&lanbox, &both("https://192.168.1.20:47300/")).unwrap();
    assert_eq!(verify_hello(&lanbox, &both("https://192.168.1.99:47300")), Err(IdentityError::BindingMismatch));
    // A desktop host has no public_url: its leaf is the whole binding.
    let host = k.sign_hello(ID, &epoch(1, "aa"), &n, &lan(leaf));
    verify_hello(&host, &both("https://192.168.1.20:47300")).unwrap();
}

#[test]
fn a_hello_never_passes_as_a_moved_to_notice_or_back() {
    let k = InstanceKey::generate().unwrap();
    let pk = k.public_key();
    let n = new_nonce();
    let h = k.sign_hello(ID, &epoch(2, "bb"), &n, &lan([7u8; 32]));
    // The hello's signature, dressed as a notice.
    let as_notice = MovedToNotice {
        context: MOVED_TO_CONTEXT.into(),
        instance_id: h.instance_id.clone(),
        epoch: h.epoch.clone(),
        new_address: "https://team.example.org".into(),
        public_key: h.public_key.clone(),
        signature: h.signature.clone(),
    };
    assert_eq!(verify_moved_to(&as_notice, &pk, ID), Err(IdentityError::BadSignature));
    // With the hello's own context string, it is refused by name.
    let mut labelled = as_notice.clone();
    labelled.context = HELLO_CONTEXT.into();
    assert_eq!(verify_moved_to(&labelled, &pk, ID), Err(IdentityError::WrongContext("moved-to notice")));

    // A genuine notice verifies, and never as a hello.
    let notice = k.sign_moved_to(ID, &epoch(2, "bb"), "https://team.example.org");
    verify_moved_to(&notice, &pk, ID).unwrap();
    let as_hello = SignedHello {
        context: HELLO_CONTEXT.into(),
        instance_id: notice.instance_id.clone(),
        epoch: notice.epoch.clone(),
        nonce: b64(&n),
        public_url: Some(notice.new_address.clone()),
        leaf_key_sha256: None,
        public_key: notice.public_key.clone(),
        signature: notice.signature.clone(),
    };
    let check = HelloCheck { nonce: Some(&n), connected_url: Some("https://team.example.org"), ..Default::default() };
    assert_eq!(verify_hello(&as_hello, &check), Err(IdentityError::BadSignature));
    let mut relabelled = as_hello.clone();
    relabelled.context = MOVED_TO_CONTEXT.into();
    assert_eq!(verify_hello(&relabelled, &check), Err(IdentityError::WrongContext("hello")));
    // And not as a fencing proof either.
    assert!(matches!(check_proof(&pk, ID, &epoch(1, "aa"), &as_hello), ProofOutcome::Invalid(_)));
    // A notice for another key or instance.
    assert_eq!(verify_moved_to(&notice, &[0u8; 32], ID), Err(IdentityError::KeyMismatch));
    assert_eq!(verify_moved_to(&notice, &pk, "another"), Err(IdentityError::InstanceMismatch));
}

#[test]
fn a_host_fences_itself_only_on_a_verified_newer_hello() {
    let k = InstanceKey::generate().unwrap();
    let pk = k.public_key();
    let mine = epoch(4, "aa");
    let proof = |e: Epoch| k.sign_hello(ID, &e, &new_nonce(), &lan([1u8; 32]));
    assert!(matches!(check_proof(&pk, ID, &mine, &proof(epoch(5, "cc"))), ProofOutcome::Superseded(_)));
    assert_eq!(check_proof(&pk, ID, &mine, &proof(epoch(4, "aa"))), ProofOutcome::NotNewer);
    assert_eq!(check_proof(&pk, ID, &mine, &proof(epoch(3, "zz"))), ProofOutcome::NotNewer);
    assert_eq!(check_proof(&pk, ID, &mine, &proof(epoch(4, "dd"))), ProofOutcome::TwoClaims);
    // A forged proof from a LAN device without the key.
    let other = InstanceKey::generate().unwrap();
    let forged = other.sign_hello(ID, &epoch(99, "ee"), &new_nonce(), &lan([1u8; 32]));
    assert_eq!(check_proof(&pk, ID, &mine, &forged), ProofOutcome::Invalid(IdentityError::KeyMismatch));
    let mut claimed = forged.clone();
    claimed.public_key = b64(&pk);
    assert_eq!(check_proof(&pk, ID, &mine, &claimed), ProofOutcome::Invalid(IdentityError::BadSignature));
    // Our key, another instance.
    let elsewhere = k.sign_hello("another-instance", &epoch(9, "ff"), &new_nonce(), &lan([1u8; 32]));
    assert_eq!(check_proof(&pk, ID, &mine, &elsewhere), ProofOutcome::Invalid(IdentityError::InstanceMismatch));
}

#[test]
fn epochs_compare_by_counter_then_random_part() {
    assert_eq!(epoch(2, "a").compare(&epoch(1, "z")), EpochOrder::Higher);
    assert_eq!(epoch(1, "a").compare(&epoch(2, "a")), EpochOrder::Lower);
    assert_eq!(epoch(2, "a").compare(&epoch(2, "a")), EpochOrder::Same);
    assert_eq!(epoch(2, "a").compare(&epoch(2, "b")), EpochOrder::TwoClaims);
    assert_ne!(Epoch::random_nonce(), Epoch::random_nonce());
}

#[test]
fn the_key_is_stored_private_and_rotates() {
    let d = tempfile::tempdir().unwrap();
    let k = InstanceKey::load_or_create(d.path()).unwrap();
    let path = d.path().join("lan/instance.key.pem");
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(InstanceKey::load_or_create(d.path()).unwrap().public_key(), k.public_key());
    let r = InstanceKey::rotate(d.path()).unwrap();
    assert_ne!(r.public_key(), k.public_key());
    assert_eq!(InstanceKey::load(d.path()).unwrap().public_key(), r.public_key());
}
