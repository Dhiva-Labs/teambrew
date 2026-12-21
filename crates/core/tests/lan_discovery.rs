//! Discovery's logic (L2): TXT records, sightings, and duplicate-host
//! detection, where only a verified higher epoch stops sharing; plus the
//! join helpers (invite links, QR codes, the typed-address check) and the
//! instance's LAN columns.

use std::collections::HashMap;
use std::net::IpAddr;

use teambrew_core::db::migrate;
use teambrew_core::features::lan::discovery::{
    Advert, DuplicateOutcome, Sighting, classify, judge_duplicate, short_id,
};
use teambrew_core::features::lan::identity::{Binding, Epoch, InstanceKey, new_nonce};
use teambrew_core::features::lan::join::{InviteLink, address_url, confirm_typed_fingerprint, qr_svg};
use teambrew_core::features::lan::net::ApprovedNetwork;
use teambrew_core::features::lan::pin::CaPin;
use teambrew_core::features::lan::service::{self, PausedBy, Sharing};

const ID: &str = "0193f9a0-7b2c-7def-8abc-0123456789ab";

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn advert(id: &str, addrs: &[&str], port: u16) -> Advert {
    Advert {
        short_id: short_id(id),
        ca_hex16: "0123456789abcdef".into(),
        version: 1,
        name: None,
        host: "asha-laptop.local.".into(),
        port,
        addresses: addrs.iter().map(|a| ip(a)).collect(),
    }
}

#[test]
fn txt_records_round_trip_and_bad_ones_are_dropped() {
    let a = Advert { name: Some("Web team".into()), ..advert(ID, &["192.168.1.20"], 47300) };
    let txt: HashMap<String, String> = a.txt().into_iter().collect();
    assert_eq!(txt.len(), 4);
    let back = Advert::from_txt(&txt, &a.host, a.port, a.addresses.clone()).unwrap();
    assert_eq!(back, a);
    // Without the name unless allowed.
    assert_eq!(advert(ID, &[], 1).txt().len(), 3);
    let mut bad = txt.clone();
    bad.insert("ca".into(), "not-hex".into());
    assert!(Advert::from_txt(&bad, "h", 1, vec![]).is_none());
    let mut missing = txt.clone();
    missing.remove("id");
    assert!(Advert::from_txt(&missing, "h", 1, vec![]).is_none());
    assert_eq!(short_id(ID).len(), 12);
    assert_ne!(short_id(ID), short_id("0193f9a0-7b2c-7def-8abc-0123456789ac"));
    assert!(a.instance_name().starts_with(&format!("teambrew-{}-asha-laptop", short_id(ID))));
}

#[test]
fn sightings_are_classified() {
    let own = [ip("192.168.1.20")];
    assert_eq!(classify(&short_id(ID), &own, 47300, &advert("another", &["192.168.1.30"], 47300)), Sighting::OtherTeam);
    assert_eq!(classify(&short_id(ID), &own, 47300, &advert(ID, &["192.168.1.20"], 47300)), Sighting::Ourselves);
    assert_eq!(
        classify(&short_id(ID), &own, 47300, &advert(ID, &["192.168.1.44"], 47300)),
        Sighting::SameInstanceElsewhere { addresses: vec![ip("192.168.1.44")], port: 47300 }
    );
    // Our address, another port: another process (a restore beside us).
    assert!(matches!(
        classify(&short_id(ID), &own, 47300, &advert(ID, &["192.168.1.20"], 47301)),
        Sighting::SameInstanceElsewhere { .. }
    ));
}

#[test]
fn only_a_verified_higher_epoch_stops_sharing() {
    let k = InstanceKey::generate().unwrap();
    let pk = k.public_key();
    let mine = Epoch { counter: 4, nonce: "aa".into() };
    let at = "192.168.1.44:47300";
    let hello = |key: &InstanceKey, c: u64, n: &str| {
        key.sign_hello(
            ID,
            &Epoch { counter: c, nonce: n.into() },
            &new_nonce(),
            &Binding { public_url: None, leaf_key_sha256: Some([3; 32]) },
        )
    };
    let newer = hello(&k, 5, "bb");
    assert_eq!(judge_duplicate(&pk, ID, &mine, at, Ok(newer.clone())), DuplicateOutcome::StopSharing { proof: newer });
    assert_eq!(
        judge_duplicate(&pk, ID, &mine, at, Ok(hello(&k, 4, "cc"))),
        DuplicateOutcome::TwoClaims { address: at.into() }
    );
    assert_eq!(
        judge_duplicate(&pk, ID, &mine, at, Ok(hello(&k, 3, "dd"))),
        DuplicateOutcome::OlderCopy { address: at.into() }
    );
    // Our very own epoch from another address is no stale copy: the data
    // folder was copied or the machine cloned, and both run. Each would call
    // the other the older one and neither would stop, so it is a conflict.
    assert_eq!(
        judge_duplicate(&pk, ID, &mine, at, Ok(hello(&k, 4, "aa"))),
        DuplicateOutcome::TwoClaims { address: at.into() }
    );
    // A LAN device without the key claims a huge epoch: only a warning.
    let other = InstanceKey::generate().unwrap();
    assert!(matches!(
        judge_duplicate(&pk, ID, &mine, at, Ok(hello(&other, 1000, "ee"))),
        DuplicateOutcome::Warn { .. }
    ));
    // No answer, or no TLS with our pin: only a warning.
    assert!(matches!(
        judge_duplicate(&pk, ID, &mine, at, Err("connection refused".into())),
        DuplicateOutcome::Warn { ref reason, .. } if reason == "connection refused"
    ));
}

#[test]
fn invite_links_round_trip() {
    let pin = CaPin([0xab; 32]);
    let link = InviteLink {
        host: "192.168.1.20".into(),
        port: 47300,
        token: "tok_ABC-123".into(),
        ca: pin,
        instance_id: ID.into(),
        alt: vec!["10.0.0.5".into(), "fd00::5".into()],
        local_name: Some("asha-laptop.local".into()),
    };
    let url = link.to_url();
    assert!(url.starts_with("https://192.168.1.20:47300/invite#t=tok_ABC-123&ca="), "{url}");
    assert!(url.contains("&alt=10.0.0.5,fd00%3A%3A5&n=asha-laptop.local"), "{url}");
    assert_eq!(InviteLink::parse(&url).unwrap(), link);
    assert_eq!(link.candidates(), vec!["192.168.1.20", "10.0.0.5", "fd00::5", "asha-laptop.local"]);
    // IPv6 main address.
    let v6 = InviteLink { host: "fd00::20".into(), alt: vec![], local_name: None, ..link.clone() };
    assert!(v6.to_url().starts_with("https://[fd00::20]:47300/invite#"));
    assert_eq!(InviteLink::parse(&v6.to_url()).unwrap(), v6);
    // Refused: plain http, no fragment, no CA, a short CA.
    assert!(InviteLink::parse(&url.replace("https://", "http://")).is_err());
    assert!(InviteLink::parse("https://192.168.1.20:47300/invite").is_err());
    assert!(InviteLink::parse(&format!("https://192.168.1.20:47300/invite#t=x&id={ID}")).is_err());
    assert!(InviteLink::parse(&format!("https://192.168.1.20:47300/invite#t=x&ca=AAAA&id={ID}")).is_err());
    assert_eq!(address_url("fd00::20", 47300), "https://[fd00::20]:47300/");
}

#[test]
fn qr_codes_are_svg() {
    let svg = qr_svg("https://192.168.1.20:47300/invite#t=abc").unwrap();
    assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 "));
    assert!(svg.contains("<path d=\"M4,4h1v1h-1z"), "the finder pattern starts at the quiet zone");
    assert!(svg.ends_with("</svg>"));
    assert!(qr_svg(&"x".repeat(5000)).is_err());
}

#[test]
fn typed_address_fingerprints_must_match() {
    let pin = CaPin([0x5a; 32]);
    let shown = pin.display();
    assert_eq!(confirm_typed_fingerprint(pin, Some(&shown.to_lowercase()), false).unwrap(), pin);
    let wrong = CaPin([0x5b; 32]).display();
    let err = confirm_typed_fingerprint(pin, Some(&wrong), true).unwrap_err().to_string();
    assert!(err.contains("does not match") && err.contains(&shown), "{err}");
    assert!(confirm_typed_fingerprint(pin, None, false).is_err());
    assert_eq!(confirm_typed_fingerprint(pin, None, true).unwrap(), pin);
}

#[test]
fn the_instance_lan_columns() {
    let mut c = rusqlite::Connection::open_in_memory().unwrap();
    migrate::apply(&mut c, migrate::LATEST).unwrap();
    migrate::check_schema(&c).unwrap();
    c.execute(
        "INSERT INTO instance (id, mode, instance_id, created_at, created_by_version) VALUES (1, 'server', ?1, 'now', 'test')",
        [ID],
    )
    .unwrap();
    let l = service::load(&c).unwrap();
    assert_eq!((l.sharing, l.paused_by, l.approved_networks.len(), l.port), (Sharing::Off, None, 0, None));
    assert!(!l.share.allow_cgnat && !l.advertise_name);
    service::set_sharing(&c, Sharing::Paused, Some(PausedBy::Owner)).unwrap();
    assert_eq!(service::load(&c).unwrap().paused_by, Some(PausedBy::Owner));
    assert!(service::set_sharing(&c, Sharing::Paused, None).is_err());
    service::set_sharing(&c, Sharing::On, Some(PausedBy::Owner)).unwrap();
    assert_eq!(service::load(&c).unwrap().paused_by, None);
    let net = ApprovedNetwork {
        gateway_ip: "192.168.1.1".parse().unwrap(),
        gateway_mac: "02:11:22:33:44:55".into(),
        label: None,
        approved_at: None,
    };
    service::approve_network(&c, &net).unwrap();
    let nets = service::approve_network(
        &c,
        &ApprovedNetwork { gateway_mac: "02:11:22:33:44:55".to_uppercase(), ..net.clone() },
    )
    .unwrap();
    assert_eq!(nets.len(), 1);
    assert!(nets[0].approved_at.is_some());
    assert_eq!(service::saw_epoch(&c, 7).unwrap(), 7);
    assert_eq!(service::saw_epoch(&c, 3).unwrap(), 7);
    service::set_port(&c, 47300).unwrap();
    service::seal(&c, 42).unwrap();
    service::seal(&c, 99).unwrap();
    let l = service::load(&c).unwrap();
    assert_eq!((l.port, l.sealed_seq), (Some(47300), Some(42)));
    service::record_proof(&c, "{}").unwrap();
    let l = service::load(&c).unwrap();
    assert_eq!((l.sharing, l.lock_proof.as_deref()), (Sharing::Off, Some("{}")));
}
