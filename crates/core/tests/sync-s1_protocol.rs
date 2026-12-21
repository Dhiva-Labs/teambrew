//! Protocol versions N and N-1 (plan, 9.5; SYNC.md, 6.4): an authority
//! serves its protocol and the one before, a device uses the highest both
//! speak, and a device outside the range keeps its copy readable and stops
//! syncing with "update needed".

#[path = "sync-s1_support/mod.rs"]
mod support;

use serde_json::{Value, json};
use support::{Authority, Device};
use teambrew_core::features::sync_s1::authority;
use teambrew_core::features::sync_s1::client::settings::{Choice, CopyState};
use teambrew_core::features::sync_s1::protocol::{PROTOCOL, ProtocolRange};

fn raw(d: &Device, path: &str, protocol: Option<&str>, token: &str) -> (u16, Value) {
    let mut b =
        axum::http::Request::builder().method("GET").uri(path).header("authorization", format!("Bearer {token}"));
    if let Some(p) = protocol {
        b = b.header("crewline-sync-protocol", p);
    }
    let (status, body) = d.transport.raw(b.body(axum::body::Body::empty()).unwrap());
    let first = body.split(|b| *b == b'\n').next().unwrap_or_default();
    (status, serde_json::from_slice(first).unwrap_or(Value::Null))
}

#[test]
fn this_build_serves_n_and_n_minus_1() {
    let r = ProtocolRange::served();
    assert_eq!(r.max, PROTOCOL);
    assert_eq!(r.min, PROTOCOL.saturating_sub(1).max(1));
}

#[test]
fn previous_protocol_is_served() {
    // An authority one protocol ahead (S2 ships 2) still serves an S1 device
    // its read-only copy, over protocol 1.
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    let t = a.add_task(&web, "One");
    authority::settings(&a.app).set_protocols(ProtocolRange { min: PROTOCOL, max: PROTOCOL + 1 });
    let mut d = Device::new(&a, "ravi");
    let st = d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    assert_eq!(st.state, CopyState::Ready, "{st:?}");
    assert_eq!(d.copy().1.protocol, PROTOCOL);
    a.update_task(&t, json!({ "title": "Two" }));
    assert_eq!(d.step().state, CopyState::Ready);
    assert_eq!(d.copy_count("SELECT count(*) FROM task WHERE title = 'Two'"), 1);
}

#[test]
fn outside_range_is_426_and_copy_stays_readable() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    a.add_task(&web, "One");
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let token = d.token().unwrap();

    // The authority moved two protocols ahead: this device is too old.
    let ahead = ProtocolRange { min: PROTOCOL + 1, max: PROTOCOL + 2 };
    authority::settings(&a.app).set_protocols(ahead);
    let (status, body) = raw(&d, "/api/sync/v1/snapshot", Some(&PROTOCOL.to_string()), &token);
    assert_eq!(status, 426);
    assert_eq!(body["code"], json!("update_needed"));
    assert_eq!(body["protocols"], json!({ "min": PROTOCOL + 1, "max": PROTOCOL + 2 }));
    assert!(body["app_version"].is_string());
    let st = d.step();
    assert_eq!(st.state, CopyState::UpdateNeeded);
    assert_eq!(st.message.as_deref(), Some("Update this app to keep the offline copy current."));
    assert!(d.has_copy());
    assert_eq!(d.copy_count("SELECT count(*) FROM task"), 1, "the copy stays readable");

    // An authority behind this device: ask its owner to update.
    authority::settings(&a.app).set_protocols(ProtocolRange { min: 0, max: 0 });
    let st = d.step();
    assert_eq!(st.state, CopyState::UpdateNeeded);
    assert!(st.message.unwrap().starts_with("Ask the owner to update Teambrew on"));

    // Back in range, syncing resumes.
    authority::settings(&a.app).set_protocols(ProtocolRange::served());
    assert_eq!(d.step().state, CopyState::Ready);
}

#[test]
fn a_call_without_the_protocol_header_is_invalid() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let mut d = Device::new(&a, "ravi");
    d.sign_in("ravi@example.test", Choice::ReadOnly).unwrap();
    let (status, body) = raw(&d, "/api/sync/v1/snapshot", None, &d.token().unwrap());
    assert_eq!(status, 400);
    assert_eq!(body["code"], json!("invalid"));
    let (status, body) = raw(&d, "/api/sync/v1/snapshot", Some("one"), &d.token().unwrap());
    assert_eq!(status, 400, "{body}");
}

#[test]
fn every_spec_example_body_parses() {
    use teambrew_core::features::sync_s1::protocol::*;
    let _: Hello = serde_json::from_value(json!({
        "instance_id": "0193f1c2-0000-7000-8000-000000000001", "epoch": {"counter": 3, "nonce": "b5c1e2f04a9d"},
        "public_url": "https://team.example.com", "moved_to": null, "app_version": "1.0.0",
        "sync_protocols": {"min": 1, "max": 2}
    }))
    .unwrap();
    let _: SignInRequest = serde_json::from_value(json!({
        "email": "ravi@example.com", "password": "x", "code": "123456", "device_id": "0193f2aa-0000-7000-8000-000000000001",
        "name": "Ravi's ThinkPad", "app_version": "1.0.0", "offline_level": "read_edit"
    }))
    .unwrap();
    let _: SignInResponse = serde_json::from_value(json!({
        "device_id": "d", "token": "crwd_x", "user": {"id": "u", "name": "Ravi", "role": "member"},
        "level": "read_edit", "instance_id": "i", "epoch": {"counter": 3, "nonce": "n"}, "access_version": 7,
        "expires_after_idle_days": 30
    }))
    .unwrap();
    let _: PullRequest = serde_json::from_value(json!({
        "cursor": {"instance_id": "i", "epoch": {"counter": 3, "nonce": "n"}, "seq": 1234, "event_id": "e"},
        "after": {"seq": 1234, "event_id": "e"}, "access_version": 7
    }))
    .unwrap();
    let r: PullResponse = serde_json::from_value(json!({"kind": "rebuild", "access_version": 8})).unwrap();
    assert_eq!(r, PullResponse::Rebuild { access_version: 8 });
    let h: SnapshotLine = serde_json::from_value(json!({
        "type": "header", "protocol": 1, "instance_id": "i", "workspace_id": "w", "epoch": {"counter": 3, "nonce": "n"},
        "user_id": "u", "access_version": 7, "level": "read_edit", "head_seq": 9000, "head_event_id": "e",
        "at": "2026-12-18T10:42:00.123Z", "tables": {"task": ["id"]}
    }))
    .unwrap();
    assert!(matches!(h, SnapshotLine::Header(_)));
    let p: PokeHead =
        serde_json::from_value(json!({"epoch": {"counter": 3, "nonce": "b5c1e2f04a9d"}, "seq": 9001, "event_id": "x"}))
            .unwrap();
    assert_eq!(p.seq, 9001);
}
