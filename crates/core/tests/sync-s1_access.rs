//! S1, "Done looks like" 2, 3 and 5: revoking a device deletes its copy at
//! the next contact, making a member a guest deletes their copy, and a guest
//! never gets the switch. Plus the policy and access changes (plan, section 8
//! and D20).

#[path = "sync-s1_support/mod.rs"]
mod support;

use crewline_core::features::sync_s1::authority::{device, level};
use crewline_core::features::sync_s1::client::engine::SignInError;
use crewline_core::features::sync_s1::client::settings::{Choice, CopyState};
use crewline_core::features::sync_s1::protocol::{Level, NoCopy, PROTOCOL};
use serde_json::json;
use support::{Authority, Device};

fn synced(a: &Authority, email: &str, choice: Choice) -> Device {
    let mut d = Device::new(a, email.split('@').next().unwrap());
    let st = d.sign_in(email, choice).unwrap();
    assert_eq!(st.state, CopyState::Ready, "{st:?}");
    assert!(d.has_copy());
    d
}

#[test]
fn revoke_deletes_copy_at_next_contact() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    a.add_task(&web, "One");
    let mut d = synced(&a, "ravi@example.test", Choice::ReadEdit);
    let device_id = d.device_id();

    a.revoke_device(&device_id);
    // Offline, nothing reaches the laptop: it keeps what it had (advisory).
    d.offline(true);
    d.step();
    assert!(d.has_copy());
    assert!(d.token().is_some());

    // At the next contact the copy, its token and its archives go.
    d.offline(false);
    let st = d.step();
    assert!(!d.has_copy());
    assert!(d.token().is_none());
    assert_eq!(st.choice, Choice::Off);
    assert_eq!(st.state, CopyState::Off);
    assert!(st.message.unwrap().contains("revoked"));
    let row = a.device_row(&device_id);
    assert_eq!(row["revoked_reason"], json!("revoked"));
    assert!(row["revoked_at"].is_string());
}

#[test]
fn disable_user_revokes_every_device_and_wipes_at_contact() {
    let a = Authority::start();
    let ravi = a.add_person("Ravi", "ravi@example.test", "member");
    let mut d1 = synced(&a, "ravi@example.test", Choice::ReadOnly);
    let mut d2 = synced(&a, "ravi@example.test", Choice::ReadEdit);
    assert_ne!(d1.device_id(), d2.device_id());

    // The server slice's disable-user disables the person and revokes their
    // devices in one command.
    let id = ravi.clone();
    let n = a.run(move |w| {
        support::set_access(w, &id, "disabled", json!(true))?;
        device::revoke_for_user(w, &id, "disabled")
    });
    assert_eq!(n, 2);
    for d in [&mut d1, &mut d2] {
        d.step();
        assert!(!d.has_copy());
        assert_eq!(a.device_row(&d.worker.settings.device_id.clone().unwrap())["revoked_reason"], json!("disabled"));
    }
}

#[test]
fn turning_the_copy_off_revokes_this_device_and_deletes_the_copy() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let mut d = synced(&a, "ravi@example.test", Choice::ReadOnly);
    let device_id = d.device_id();
    let st = d.worker.turn_off();
    assert_eq!(st.choice, Choice::Off);
    assert!(!d.has_copy());
    assert!(d.token().is_none());
    assert_eq!(a.device_row(&device_id)["revoked_reason"], json!("signed_out"));
}

#[test]
fn member_made_guest_loses_copy() {
    let a = Authority::start();
    let ravi = a.add_person("Ravi", "ravi@example.test", "member");
    let mut d = synced(&a, "ravi@example.test", Choice::ReadEdit);
    let device_id = d.device_id();

    a.set_role(&ravi, "guest");
    let st = d.step();
    assert!(!d.has_copy(), "the copy is deleted at the next contact");
    assert!(d.token().is_none());
    assert_eq!(st.choice, Choice::Off);
    assert_eq!(st.why_not, Some(NoCopy::Guest));
    assert!(st.message.unwrap().contains("guest"));
    let row = a.device_row(&device_id);
    assert_eq!(row["revoked_reason"], json!("made_guest"));
    assert_eq!(row["revoked_by"], json!("system"));
}

#[test]
fn policy_not_allowed_wipes_every_copy() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    a.add_person("Mei", "mei@example.test", "admin");
    let mut d1 = synced(&a, "ravi@example.test", Choice::ReadEdit);
    let mut d2 = synced(&a, "mei@example.test", Choice::ReadOnly);
    let mut d3 = synced(&a, &a.owner_email.clone(), Choice::ReadOnly);

    a.set_policy(json!({ "offline_copies": "not_allowed" }));
    for d in [&mut d1, &mut d2, &mut d3] {
        let st = d.step();
        assert!(!d.has_copy());
        assert_eq!(st.why_not, Some(NoCopy::Policy));
        assert_eq!(a.device_row(&d.worker.settings.device_id.clone().unwrap())["revoked_reason"], json!("policy"));
    }
}

#[test]
fn read_only_policy_caps_the_level() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let mut d = synced(&a, "ravi@example.test", Choice::ReadEdit);
    assert_eq!(d.worker.settings.level, Some(Level::ReadEdit));
    a.set_policy(json!({ "offline_copies": "read_only" }));
    let st = d.step();
    assert_eq!(st.state, CopyState::Ready);
    assert_eq!(st.level, Some(Level::ReadOnly), "the copy stays, read-only");
    assert!(d.has_copy());
    assert_eq!(d.copy().1.level, Level::ReadOnly);
}

#[test]
fn access_change_rebuilds_without_archive() {
    let a = Authority::start();
    let ravi = a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    a.add_task(&web, "One");
    let mut d = synced(&a, "ravi@example.test", Choice::ReadOnly);
    let before = d.copy().1;

    a.add_member(&web, &ravi, "editor");
    let av = a.read(|c| level::access_version(c, &ravi));
    assert!(av > before.access_version);
    let st = d.step();
    assert_eq!(st.state, CopyState::Ready);
    let after = d.copy().1;
    assert_eq!(after.access_version, av, "rebuilt from a snapshot at the new access_version");
    assert!(after.built_at >= before.built_at);
    assert!(d.archives().is_empty(), "a rebuild archives nothing");
    assert!(st.lost.is_none());
    assert_eq!(d.copy_count("SELECT count(*) FROM membership"), 1);
}

#[test]
fn guest_never_gets_the_switch() {
    let a = Authority::start();
    let guest = a.add_person("Client", "client@example.test", "guest");
    let mut d = Device::new(&a, "client");
    match d.sign_in("client@example.test", Choice::ReadOnly) {
        Err(SignInError::Refused(b)) => {
            assert_eq!(b.code, "copy_not_allowed");
            assert_eq!(b.extra["reason"], json!("guest"));
            assert_eq!(b.error, "Guests can't keep offline copies.");
        }
        other => panic!("a guest's sign-in is refused: {other:?}"),
    }
    assert!(!d.has_copy());
    assert!(d.token().is_none());
    let s = d.settings_on_disk();
    assert_eq!(s.choice, Choice::Off);
    assert_eq!(s.why_not, Some(NoCopy::Guest), "the switch is greyed out with the reason");
    assert_eq!(a.read(|c| Ok(c.query_row("SELECT count(*) FROM device", [], |r| r.get::<_, i64>(0))?)), 0);

    // A guest's device row planted by hand still gets nothing.
    let token = device::new_token();
    let hash = device::sha256_hex(&token);
    let now = crewline_core::clock::now();
    a.raw(
        "INSERT INTO device (id, user_id, name, token_hash, epoch_counter, epoch_nonce, app_version, sync_protocol,
           offline_level, created_at, signed_in_at, last_seen_at) VALUES (?1, ?2, 'x', ?3, 0, '', '1', 1, 'read_only', ?4, ?4, ?4)",
        &[&crewline_core::clock::new_id(), &guest, &hash, &now],
    );
    let p = PROTOCOL.to_string();
    for (method, path, body) in [("GET", "/api/sync/v1/snapshot", None), ("POST", "/api/sync/v1/pull", Some("{}"))] {
        let mut b = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .header("crewline-sync-protocol", &p);
        if body.is_some() {
            b = b.header("content-type", "application/json");
        }
        let req = b.body(axum::body::Body::from(body.unwrap_or_default().to_string())).unwrap();
        let (status, body) = d.transport.raw(req);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if path.ends_with("snapshot") {
            // The first call finds a guest: 403, and the row is revoked.
            assert_eq!(status, 403, "{path}: {v}");
            assert_eq!(v["code"], json!("copy_not_allowed"));
            assert_eq!(v["reason"], json!("guest"));
        } else {
            // Every later call finds the row revoked (SYNC.md, 6.1's order).
            assert_eq!(status, 401, "{path}: {v}");
            assert_eq!(v["code"], json!("revoked"));
            assert_eq!(v["reason"], json!("made_guest"));
        }
    }
}

#[test]
fn copy_level_for_each_role_policy_and_state() {
    let a = Authority::start();
    let admin = a.add_person("Mei", "mei@example.test", "admin");
    let member = a.add_person("Ravi", "ravi@example.test", "member");
    let guest = a.add_person("Client", "client@example.test", "guest");
    let gone = a.add_person("Old", "old@example.test", "member");
    a.set_disabled(&gone, true);
    let nosign = a.add_person("Kiosk", "kiosk@example.test", "member");
    let id = nosign.clone();
    a.run(move |w| support::set_access(w, &id, "can_sign_in", json!(false)));
    let owner = a.owner_id.clone();

    let check = |policy: &str, want: [Result<Level, NoCopy>; 6]| {
        a.set_policy(json!({ "offline_copies": policy }));
        let got: Vec<_> = [&owner, &admin, &member, &guest, &gone, &nosign]
            .iter()
            .map(|u| a.read(|c| level::copy_level(c, u)))
            .collect();
        assert_eq!(got, want.to_vec(), "policy {policy}");
    };
    use Level::*;
    use NoCopy::*;
    check("members_choose", [Ok(ReadEdit), Ok(ReadEdit), Ok(ReadEdit), Err(Guest), Err(Disabled), Err(NoSignIn)]);
    check("read_only", [Ok(ReadOnly), Ok(ReadOnly), Ok(ReadOnly), Err(Guest), Err(Disabled), Err(NoSignIn)]);
    check("not_allowed", [Err(Policy), Err(Policy), Err(Policy), Err(Guest), Err(Disabled), Err(NoSignIn)]);
}

/// A copy kept through `expired` or `epoch_changed` goes when the sign-in
/// that follows answers `copy_not_allowed` (SYNC.md, 6.2 and 9.4): handled
/// as `revoked`, and the old device row is revoked on the authority too.
#[test]
fn a_refused_re_sign_in_deletes_the_copy_kept_through_expiry_or_a_restore() {
    use crewline_core::features::sync_s1::protocol::Epoch;
    use support::View;

    fn refused_and_wiped(a: &Authority, d: &mut Device, email: &str, device_id: &str, reason: &str, revoked: &str) {
        match d.sign_in(email, Choice::ReadOnly) {
            Err(SignInError::Refused(b)) => {
                assert_eq!(b.code, "copy_not_allowed");
                assert_eq!(b.extra["reason"], json!(reason));
            }
            other => panic!("the sign-in is refused: {other:?}"),
        }
        assert!(!d.has_copy(), "the copy is deleted");
        assert!(d.token().is_none());
        assert!(d.archives().is_empty());
        let s = d.settings_on_disk();
        assert_eq!(s.choice, Choice::Off);
        assert_eq!(s.state, CopyState::Off);
        assert!(s.archives.is_empty());
        let row = a.device_row(device_id);
        assert!(row["revoked_at"].is_string(), "the old row is revoked: {row:?}");
        assert_eq!(row["revoked_reason"], json!(revoked));
        assert_eq!(row["revoked_by"], json!("system"));
    }
    let age = |a: &Authority, device_id: &str| {
        let old = (chrono::Utc::now() - chrono::Duration::days(31)).to_rfc3339();
        a.raw("UPDATE device SET last_seen_at = ?1 WHERE id = ?2", &[&old, &device_id]);
    };

    // 1. Unused for 31 days, then made a guest: `expired` keeps the copy,
    // and the sign-in after it deletes it.
    let a = Authority::start();
    let ravi = a.add_person("Ravi", "ravi@example.test", "member");
    let web = a.add_project("WEB", "Website");
    a.add_task(&web, "One");
    let mut d = synced(&a, "ravi@example.test", Choice::ReadEdit);
    let device_id = d.device_id();
    let view = View::open(&mut d);
    assert_eq!(view.get("/api/projects").status, 200);
    age(&a, &device_id);
    a.set_role(&ravi, "guest");
    let st = d.step();
    assert_eq!(st.state, CopyState::SigninNeeded, "{st:?}");
    assert!(d.has_copy(), "expired keeps the copy");
    refused_and_wiped(&a, &mut d, "ravi@example.test", &device_id, "guest", "made_guest");
    assert_ne!(view.get("/api/projects").status, 200, "the copy view no longer serves it");
    let s = d.settings_on_disk();
    assert_eq!(s.why_not, Some(NoCopy::Guest));
    assert!(s.message.unwrap().contains("guest"));

    // 2. A restore, then made a guest: `epoch_changed` keeps the copy.
    let a = Authority::start();
    let ravi = a.add_person("Ravi", "ravi@example.test", "member");
    a.set_epoch(&Epoch { counter: 1, nonce: "aaaa".into() });
    let web = a.add_project("WEB", "Website");
    a.add_task(&web, "One");
    let mut d = synced(&a, "ravi@example.test", Choice::ReadOnly);
    let device_id = d.device_id();
    let backup = a.backup("nightly.db");
    a.restore(&backup, Some(Epoch { counter: 2, nonce: "bbbb".into() }));
    a.set_role(&ravi, "guest");
    let st = d.step();
    assert_eq!(st.state, CopyState::SigninNeeded, "{st:?}");
    assert!(d.has_copy(), "a restore keeps the copy");
    refused_and_wiped(&a, &mut d, "ravi@example.test", &device_id, "guest", "made_guest");

    // 3. Unused for 31 days, then copies turned off for the workspace.
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    let mut d = synced(&a, "ravi@example.test", Choice::ReadOnly);
    let device_id = d.device_id();
    age(&a, &device_id);
    a.set_policy(json!({ "offline_copies": "not_allowed" }));
    assert_eq!(d.step().state, CopyState::SigninNeeded);
    assert!(d.has_copy());
    refused_and_wiped(&a, &mut d, "ravi@example.test", &device_id, "policy", "policy");
    assert_eq!(d.settings_on_disk().why_not, Some(NoCopy::Policy));
}

/// A guest's refused sign-in on a computer that keeps a member's copy is
/// about the guest, not the copy: the member's copy, token, choice and
/// device row stay as they were.
#[test]
fn another_persons_refused_sign_in_leaves_the_copy_alone() {
    let a = Authority::start();
    a.add_person("Ravi", "ravi@example.test", "member");
    a.add_person("Client", "client@example.test", "guest");
    let web = a.add_project("WEB", "Website");
    a.add_task(&web, "One");
    let mut d = synced(&a, "ravi@example.test", Choice::ReadEdit);
    let device_id = d.device_id();
    match d.sign_in("client@example.test", Choice::ReadOnly) {
        Err(SignInError::Refused(b)) => assert_eq!(b.code, "copy_not_allowed"),
        other => panic!("the guest's sign-in is refused: {other:?}"),
    }
    assert!(d.has_copy());
    assert!(d.token().is_some());
    let s = d.settings_on_disk();
    assert_eq!(s.choice, Choice::ReadEdit);
    assert_eq!(s.why_not, None);
    assert!(a.device_row(&device_id)["revoked_at"].is_null());
    assert_eq!(d.step().state, CopyState::Ready);
}
