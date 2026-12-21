//! The office LAN box's admin key through the setup routes
//! (docs/OFFICE-SERVER.md): check-key, Step 1 with the key, single use,
//! a regenerated key killing the old one, expiry, a wrong key, and two
//! claims racing for the one owner.

mod server_util;

use axum::http::{Method, StatusCode};
use chrono::{Duration, Utc};
use serde_json::json;
use server_util::{Opts, PASSWORD, server};
use teambrew_core::features::server::{serve, setup_key};

fn owner(token: &str, email: &str) -> serde_json::Value {
    json!({ "token": token, "name": "Asha Rao", "email": email, "password": PASSWORD })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_admin_key_opens_setup_once() {
    let s = server();
    let k = setup_key::issue(s.dir.path()).unwrap();
    assert!(serve::read_setup_token(s.dir.path()).is_none(), "the plain setup token is retired");
    let o = Opts::default();

    let r = s
        .send(Method::POST, "/api/server/setup/check-key", Some(json!({ "token": "wrong-key-wrong-key-wrong" })), &o)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.error().contains("not right"), "{}", r.error());

    let r = s.send(Method::POST, "/api/server/setup/check-key", Some(json!({ "token": k.key })), &o).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.error());

    let r = s
        .send(Method::POST, "/api/server/setup/owner", Some(owner("wrong-key-wrong-key-wrong", "m@example.com")), &o)
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);

    let r = s.send(Method::POST, "/api/server/setup/owner", Some(owner(&k.key, "asha@example.com")), &o).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.error());
    assert!(r.cookie().is_some(), "the owner is signed in");
    assert!(!s.dir.path().join(setup_key::FILE).exists(), "the key is used up");

    let r = s.send(Method::POST, "/api/server/setup/check-key", Some(json!({ "token": k.key })), &o).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.error().contains("already used"), "{}", r.error());
    let r = s.send(Method::POST, "/api/server/setup/owner", Some(owner(&k.key, "eve@example.com")), &o).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_key_kills_the_old_one_and_an_expired_key_says_so() {
    let s = server();
    let o = Opts::default();
    let old = setup_key::issue(s.dir.path()).unwrap();
    let new = setup_key::issue(s.dir.path()).unwrap();
    let r = s.send(Method::POST, "/api/server/setup/owner", Some(owner(&old.key, "a@example.com")), &o).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.error().contains("not right"), "{}", r.error());

    let stale = setup_key::issue_at(s.dir.path(), Utc::now() - Duration::days(setup_key::TTL_DAYS + 1)).unwrap();
    let r = s.send(Method::POST, "/api/server/setup/check-key", Some(json!({ "token": stale.key })), &o).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.error().contains("expired"), "{}", r.error());
    let r = s.send(Method::POST, "/api/server/setup/owner", Some(owner(&new.key, "a@example.com")), &o).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "the stale key replaced the newer one");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_claims_race_and_exactly_one_owner_wins() {
    let s = std::sync::Arc::new(server());
    let k = setup_key::issue(s.dir.path()).unwrap();
    let mut tasks = Vec::new();
    for i in 0..2 {
        let (s, key) = (s.clone(), k.key.clone());
        tasks.push(tokio::spawn(async move {
            let o = Opts { peer: Some(format!("192.168.0.{}:5000", 10 + i).parse().unwrap()), ..Opts::default() };
            s.send(Method::POST, "/api/server/setup/owner", Some(owner(&key, &format!("p{i}@example.com"))), &o)
                .await
                .status
        }));
    }
    let mut ok = 0;
    for t in tasks {
        if t.await.unwrap() == StatusCode::OK {
            ok += 1;
        }
    }
    assert_eq!(ok, 1, "exactly one claim becomes the owner");
    let owners: i64 = rusqlite::Connection::open(s.dir.path().join("crewline.db"))
        .unwrap()
        .query_row("SELECT count(*) FROM user WHERE role = 'owner' AND deleted_at IS NULL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(owners, 1);
}
