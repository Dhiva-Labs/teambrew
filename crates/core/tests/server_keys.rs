//! The admin panel's keys and ownership (routes_keys; docs/OFFICE-SERVER.md):
//! fresh password and authenticator code for every change, the admin key
//! after setup (an owner recovery link; a new one kills the old), handing
//! over ownership (the old owner becomes an admin, exactly one owner), the
//! owner can't be demoted or disabled, more than one admin, and the log.

mod server_util;

use axum::http::StatusCode;
use serde_json::json;
use server_util::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_admin_key_needs_the_password_and_kills_the_old_one() {
    let s = server();
    let owner = s.owner().await;
    let r = s.get("/api/admin/keys", Some(&owner)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["lan_box"], json!(false));
    assert_eq!(r.body["key_exchange"][0], json!("X25519MLKEM768"));

    assert_eq!(s.post("/api/admin/keys/admin-key", Some(&owner), json!({})).await.status, StatusCode::BAD_REQUEST);
    let r = s.post("/api/admin/keys/admin-key", Some(&owner), json!({ "password": "not my password at all" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    let first = s.post("/api/admin/keys/admin-key", Some(&owner), json!({ "password": PASSWORD })).await;
    assert_eq!(first.status, StatusCode::OK, "{:?}", first.body);
    let k1 = first.body["key"].as_str().unwrap().to_string();
    assert!(first.body["link"].as_str().unwrap().ends_with(&format!("/signin#reset={k1}")));
    let second = s.post("/api/admin/keys/admin-key", Some(&owner), json!({ "password": PASSWORD })).await;
    let k2 = second.body["key"].as_str().unwrap().to_string();
    assert_ne!(k1, k2);
    // The old one is gone at once; the new one works.
    let r = s.post("/api/auth/reset/check", None, json!({ "token": k1 })).await;
    assert_ne!(r.status, StatusCode::OK, "the old admin key still works");
    let r = s.post("/api/auth/reset/check", None, json!({ "token": k2 })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert!(s.get("/api/admin/keys", Some(&owner)).await.body["admin_key"]["recovery_until"].is_string());
    // Only its hash is stored, and the log never carries it.
    let db = s.db();
    let raw: i64 = db.query_row("SELECT count(*) FROM reset_link WHERE token_hash = ?1", [&k2], |r| r.get(0)).unwrap();
    assert_eq!(raw, 0);
    let logged: String = db
        .query_row("SELECT group_concat(changes, ' ') FROM activity_event", [], |r| r.get::<_, Option<String>>(0))
        .unwrap()
        .unwrap_or_default();
    assert!(!logged.contains(&k1) && !logged.contains(&k2));
    // Rotating the CA is only for an office LAN box.
    let r = s.post("/api/admin/keys/rotate-ca", Some(&owner), json!({ "password": PASSWORD })).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_factor_is_asked_too() {
    let s = server();
    let owner = s.owner().await;
    let setup = s.post("/api/auth/two-factor/setup", Some(&owner), json!({})).await;
    let secret = setup.body["secret"].as_str().unwrap().to_string();
    let r = s.post("/api/auth/two-factor/enable", Some(&owner), json!({ "code": totp_now(&secret) })).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = s.post("/api/admin/keys/admin-key", Some(&owner), json!({ "password": PASSWORD })).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = s.post("/api/admin/keys/admin-key", Some(&owner), json!({ "password": PASSWORD, "code": "000000" })).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // The code that enabled two-factor sign-in is used up: refused, then the next one works.
    let used = totp_now(&secret);
    let r = s.post("/api/admin/keys/admin-key", Some(&owner), json!({ "password": PASSWORD, "code": used })).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{:?}", r.body);
    while totp_now(&secret) == used {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    let code = totp_now(&secret);
    let r = s.post("/api/admin/keys/admin-key", Some(&owner), json!({ "password": PASSWORD, "code": code })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // The same code can't confirm a second change.
    let r = s.post("/api/admin/keys/admin-key", Some(&owner), json!({ "password": PASSWORD, "code": code })).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "a code was used twice");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ownership_moves_to_a_member_and_the_old_owner_stays_an_admin() {
    let s = server();
    let owner = s.owner().await;
    let ben = s.join(&owner, "ben@example.com", "member", json!([])).await;
    let cy = s.join(&owner, "cy@example.com", "admin", json!([])).await;
    let dee = s.join(&owner, "dee@example.com", "admin", json!([])).await;
    // More than one admin.
    assert_eq!(s.me(&cy).await["user"]["role"], json!("admin"));
    assert_eq!(s.me(&dee).await["user"]["role"], json!("admin"));
    let ben_id = s.me(&ben).await["user"]["id"].as_str().unwrap().to_string();
    let owner_id = s.me(&owner).await["user"]["id"].as_str().unwrap().to_string();

    // Only the owner hands it over, with the password.
    let r = s.post("/api/admin/transfer-owner", Some(&cy), json!({ "user_id": ben_id, "password": PASSWORD })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = s
        .post("/api/admin/transfer-owner", Some(&owner), json!({ "user_id": ben_id, "password": "wrong password!!" }))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // An admin can't demote or disable the owner.
    let r = s
        .call(
            axum::http::Method::PATCH,
            &format!("/api/admin/users/{owner_id}"),
            Some(&cy),
            Some(json!({ "role": "member" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = s.post(&format!("/api/admin/users/{owner_id}/disable"), Some(&cy), json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    let r = s.post("/api/admin/transfer-owner", Some(&owner), json!({ "user_id": ben_id, "password": PASSWORD })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(s.me(&ben).await["user"]["role"], json!("owner"));
    assert_eq!(s.me(&owner).await["user"]["role"], json!("admin"));
    let owners: i64 = s
        .db()
        .query_row("SELECT count(*) FROM user WHERE role = 'owner' AND deleted_at IS NULL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(owners, 1);
    // The new owner can't be demoted by the old one, now an admin.
    let r = s
        .call(
            axum::http::Method::PATCH,
            &format!("/api/admin/users/{ben_id}"),
            Some(&owner),
            Some(json!({ "role": "member" })),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // Logged as access changes.
    let n: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM activity_event WHERE entity_type = 'user_access' AND entity_id IN (?1, ?2)",
            [&ben_id, &owner_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(n >= 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_office_box_rotates_its_ca_and_instance_key_from_the_panel() {
    // SAFETY: set before any request; the route reads it to skip its restart.
    unsafe { std::env::set_var("TEAMBREW_NO_RESTART", "1") };
    let s = server();
    let owner = s.owner().await;
    let tls = teambrew_core::features::lan::tls::TlsManager::create(s.dir.path(), &Default::default()).unwrap();
    teambrew_core::features::lan::identity::InstanceKey::load_or_create(s.dir.path()).unwrap();
    s.db()
        .execute("INSERT INTO server_setting (key, value, updated_at) VALUES ('lan_box', 'true', '2026-01-01')", [])
        .unwrap();
    let before = tls.ca_pin().display();
    let r = s.get("/api/admin/keys", Some(&owner)).await;
    assert_eq!(r.body["ca"]["fingerprint"], json!(before));

    let r = s.post("/api/admin/keys/rotate-ca", Some(&owner), json!({ "password": PASSWORD })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["old_fingerprint"], json!(before));
    assert_ne!(r.body["fingerprint"], json!(before));
    let k1 = s.get("/api/admin/keys", Some(&owner)).await.body["instance_key"].clone();
    let r = s.post("/api/admin/keys/rotate-instance-key", Some(&owner), json!({ "password": PASSWORD })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_ne!(r.body["instance_key"], k1);
    let logged: i64 = s
        .db()
        .query_row(
            "SELECT count(*) FROM activity_event WHERE entity_type = 'instance' AND changes LIKE '%ca_fingerprint%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(logged, 1);
}
