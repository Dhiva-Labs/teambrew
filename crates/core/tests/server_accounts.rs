//! Accounts on a team server (plan, sections 8 and 10): sign-in and the
//! limiter, sessions stored only as hashes, two-factor with recovery codes,
//! invites, reset links, disabling, and the guard's Host, Origin and CSRF
//! checks.

mod server_util;

use axum::http::{Method, StatusCode};
use serde_json::json;
use server_util::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sign_in_sessions_and_sign_out() {
    let s = server();
    let owner = s.owner().await;
    let r = s.signin("asha@example.com", "wrong password here").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(r.error(), "That email and password don't match.");
    let r = s.signin("nobody@example.com", PASSWORD).await;
    assert_eq!(r.error(), "That email and password don't match.");
    let r = s.signin("ASHA@example.com", PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["two_factor_required"], json!(false));
    let set = r.headers.get("set-cookie").unwrap().to_str().unwrap().to_string();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Strict") && set.contains("Path=/"), "{set}");
    let laptop = r.cookie().unwrap();
    // Two devices, two sessions; the database holds only hashes.
    let mine = s.get("/api/auth/sessions", Some(&laptop)).await;
    assert_eq!(mine.body.as_array().unwrap().len(), 2);
    let raw: Vec<String> = {
        let c = s.db();
        let mut st = c.prepare("SELECT token_hash FROM session").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    for t in [&owner, &laptop] {
        assert!(!raw.contains(t));
        assert!(raw.contains(&crewline_core::features::server::crypto::sha256_hex(t)));
    }
    // /api/state names the signed-in person.
    let st = s.get("/api/state", Some(&laptop)).await;
    assert_eq!(st.body["me"]["name"], json!("Asha Rao"));
    let r = s.post("/api/auth/signout", Some(&laptop), json!({})).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(s.get("/api/state", Some(&laptop)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.get("/api/state", Some(&owner)).await.status, StatusCode::OK);
    assert_eq!(s.get("/api/state", None).await.status, StatusCode::UNAUTHORIZED);
    // Sign out everywhere.
    let r = s.post("/api/auth/signout-everywhere", Some(&owner), json!({})).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(s.get("/api/state", Some(&owner)).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_limiter_stops_guessing() {
    let s = server();
    s.owner().await;
    let mut last = StatusCode::OK;
    for _ in 0..12 {
        last = s.signin("asha@example.com", "not the password!").await.status;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    // Even the right password waits now.
    let r = s.signin("asha@example.com", PASSWORD).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r.error().starts_with("Too many attempts"), "{}", r.error());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_link_checks_have_a_global_budget() {
    use crewline_core::features::server::limiter::{LINKS_GLOBAL, LINKS_PER_ADDRESS};
    let s = server();
    s.owner().await;
    let check = |peer: String| {
        let o = Opts { peer: Some(peer.parse().unwrap()), ..Default::default() };
        let s = &s;
        async move { s.send(Method::POST, "/api/auth/invite/check", Some(json!({ "token": "guess" })), &o).await.status }
    };
    // Many addresses, each under its own limit, guessing together.
    let per = LINKS_PER_ADDRESS - 1;
    let addresses = LINKS_GLOBAL.div_ceil(per);
    for a in 0..addresses {
        for _ in 0..per {
            let st = check(format!("10.9.{}.{}:4000", a / 200, a % 200 + 1)).await;
            assert!(st == StatusCode::NOT_FOUND || st == StatusCode::TOO_MANY_REQUESTS, "{st}");
        }
    }
    // A fresh address now waits too.
    assert_eq!(check("10.10.0.1:4000".into()).await, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_factor_with_recovery_codes() {
    let s = server();
    let owner = s.owner().await;
    assert_eq!(s.me(&owner).await["two_factor_prompt"], json!(true));
    let setup = s.post("/api/auth/two-factor/setup", Some(&owner), json!({})).await;
    assert_eq!(setup.status, StatusCode::OK);
    let secret = setup.body["secret"].as_str().unwrap().to_string();
    assert!(setup.body["uri"].as_str().unwrap().starts_with("otpauth://totp/"));
    let r = s.post("/api/auth/two-factor/enable", Some(&owner), json!({ "code": "000000" })).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = s.post("/api/auth/two-factor/enable", Some(&owner), json!({ "code": totp_now(&secret) })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let codes: Vec<String> =
        r.body["recovery_codes"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().into()).collect();
    assert_eq!(codes.len(), 10);
    assert_eq!(s.me(&owner).await["two_factor_prompt"], json!(false));
    // The secret is stored encrypted, never as given.
    let stored: String = s.db().query_row("SELECT totp_secret FROM credential", [], |r| r.get(0)).unwrap();
    assert!(stored.starts_with("v1:") && !stored.contains(&secret));

    // Sign in: the password gives a session waiting for the code.
    let r = s.signin("asha@example.com", PASSWORD).await;
    assert_eq!(r.body["two_factor_required"], json!(true));
    let pending = r.cookie().unwrap();
    assert_eq!(s.get("/api/state", Some(&pending)).await.status, StatusCode::UNAUTHORIZED);
    let r = s.post("/api/auth/two-factor", Some(&pending), json!({ "code": "123456" })).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // The code just used to enable is spent; wait-free check with a recovery code.
    let r = s.post("/api/auth/two-factor", Some(&pending), json!({ "code": codes[0].to_uppercase() })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(s.get("/api/state", Some(&pending)).await.status, StatusCode::OK);
    // A recovery code works once.
    let again = s.signin("asha@example.com", PASSWORD).await.cookie().unwrap();
    let r = s.post("/api/auth/two-factor", Some(&again), json!({ "code": codes[0] })).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = s.post("/api/auth/two-factor", Some(&again), json!({ "code": codes[1] })).await;
    assert_eq!(r.status, StatusCode::OK);
    // Turning it off needs the password.
    let r = s.post("/api/auth/two-factor/disable", Some(&owner), json!({ "password": "wrong wrong wrong" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = s.post("/api/auth/two-factor/disable", Some(&owner), json!({ "password": PASSWORD })).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(s.signin("asha@example.com", PASSWORD).await.body["two_factor_required"], json!(false));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_invite_works_once_and_not_after_it_expires_or_is_revoked() {
    let s = server();
    let owner = s.owner().await;
    let token = s.invite(&owner, json!({ "role": "member", "email": "ben@example.com" })).await;
    let r = s.post("/api/auth/invite/check", None, json!({ "token": token })).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["role"], json!("member"));
    assert_eq!(r.body["email"], json!("ben@example.com"));
    let accept = json!({ "token": token, "name": "Ben", "email": "ben@example.com", "password": PASSWORD });
    let r = s.post("/api/auth/invite/accept", None, accept.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let ben = r.cookie().unwrap();
    assert_eq!(s.me(&ben).await["user"]["role"], json!("member"));
    // Used: refused, and nobody new was made.
    let r = s
        .post(
            "/api/auth/invite/accept",
            None,
            json!({ "token": token, "name": "Eve", "email": "eve@example.com", "password": PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.error().contains("already used"), "{}", r.error());
    assert_eq!(s.post("/api/auth/invite/check", None, json!({ "token": token })).await.status, StatusCode::GONE);

    // Expired.
    let t2 = s.invite(&owner, json!({ "role": "member" })).await;
    s.db().execute("UPDATE invite SET expires_at = '2000-01-01T00:00:00.000Z' WHERE used_at IS NULL", []).unwrap();
    let r = s
        .post(
            "/api/auth/invite/accept",
            None,
            json!({ "token": t2, "name": "Cy", "email": "cy@example.com", "password": PASSWORD }),
        )
        .await;
    assert!(r.error().contains("expired"), "{}", r.error());

    // Revoked.
    let r = s.post("/api/admin/invites", Some(&owner), json!({ "role": "guest" })).await;
    let id = r.body["invite"]["id"].as_str().unwrap().to_string();
    let t3 = r.body["link"].as_str().unwrap().split("#invite=").nth(1).unwrap().to_string();
    assert_eq!(
        s.post(&format!("/api/admin/invites/{id}/revoke"), Some(&owner), json!({})).await.status,
        StatusCode::OK
    );
    let r = s
        .post(
            "/api/auth/invite/accept",
            None,
            json!({ "token": t3, "name": "Di", "email": "di@example.com", "password": PASSWORD }),
        )
        .await;
    assert!(r.error().contains("withdrawn"), "{}", r.error());
    // A wrong token is just not found.
    let r = s.post("/api/auth/invite/check", None, json!({ "token": "x".repeat(43) })).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_invite_can_claim_a_person_without_sign_in() {
    let s = server();
    let owner = s.owner().await;
    // A person without sign-in, as the team slice or an import makes them.
    let ws: String = s.db().query_row("SELECT id FROM workspace", [], |r| r.get(0)).unwrap();
    s.db()
        .execute(
            "INSERT INTO user (id, workspace_id, name, colour, role, can_sign_in, created_at, updated_at)
             VALUES ('p-1', ?1, 'Priya', '#CFE0D8', 'member', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
            [ws],
        )
        .unwrap();
    let token = s.invite(&owner, json!({ "role": "member", "claims_user_id": "p-1" })).await;
    let r = s.post("/api/auth/invite/check", None, json!({ "token": token })).await;
    assert_eq!(r.body["claims"], json!("Priya"));
    let r = s
        .post(
            "/api/auth/invite/accept",
            None,
            json!({ "token": token, "name": "Priya N", "email": "priya@example.com", "password": PASSWORD }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.body["user_id"], json!("p-1"));
    let (n, can): (i64, i64) = s
        .db()
        .query_row("SELECT count(*), max(can_sign_in) FROM user WHERE name LIKE 'Priya%'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((n, can), (1, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reset_link_works_once() {
    let s = server();
    let owner = s.owner().await;
    let ben = s.join(&owner, "ben@example.com", "member", json!([])).await;
    let ben_id = s.me(&ben).await["user"]["id"].as_str().unwrap().to_string();
    let r = s.post(&format!("/api/admin/users/{ben_id}/reset-link"), Some(&owner), json!({})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let token = r.body["link"].as_str().unwrap().split("#reset=").nth(1).unwrap().to_string();
    let r = s.post("/api/auth/reset/check", None, json!({ "token": token })).await;
    assert_eq!(r.body["email"], json!("ben@example.com"));
    let r = s.post("/api/auth/reset/accept", None, json!({ "token": token, "password": "a brand new password" })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // Old sessions ended; the old password is gone; the new one works.
    assert_eq!(s.get("/api/state", Some(&ben)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.signin("ben@example.com", PASSWORD).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(s.signin("ben@example.com", "a brand new password").await.status, StatusCode::OK);
    let r = s.post("/api/auth/reset/accept", None, json!({ "token": token, "password": "yet another password" })).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert!(r.error().contains("already used"));
    // Nobody makes a reset link for the owner from the web.
    let owner_id = s.me(&owner).await["user"]["id"].as_str().unwrap().to_string();
    let admin = s.join(&owner, "ada@example.com", "admin", json!([])).await;
    let r = s.post(&format!("/api/admin/users/{owner_id}/reset-link"), Some(&admin), json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disabled_member_is_out_at_once_and_back_when_enabled() {
    let s = server();
    let owner = s.owner().await;
    let ben = s.join(&owner, "ben@example.com", "member", json!([])).await;
    let id = s.me(&ben).await["user"]["id"].as_str().unwrap().to_string();
    assert_eq!(s.get("/api/projects", Some(&ben)).await.status, StatusCode::OK);
    let r = s.post(&format!("/api/admin/users/{id}/disable"), Some(&owner), json!({})).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["sessions_ended"], json!(1));
    assert_eq!(s.get("/api/projects", Some(&ben)).await.status, StatusCode::UNAUTHORIZED);
    let r = s.signin("ben@example.com", PASSWORD).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.error().contains("disabled"));
    let r = s.post(&format!("/api/admin/users/{id}/enable"), Some(&owner), json!({})).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = s.signin("ben@example.com", PASSWORD).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(s.get("/api/projects", Some(&r.cookie().unwrap())).await.status, StatusCode::OK);
    // A disable from the shell (another process) takes effect at once too:
    // sessions are checked against the database on every request.
    let fresh = s.signin("ben@example.com", PASSWORD).await.cookie().unwrap();
    s.db().execute("UPDATE user SET disabled = 1 WHERE id = ?1", [&id]).unwrap();
    assert_eq!(s.get("/api/projects", Some(&fresh)).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_guard_checks_host_origin_and_the_desktop_secret() {
    let s = server();
    let owner = s.owner().await;
    let o = |cookie: Option<&str>| Opts { cookie: cookie.map(str::to_string), ..Default::default() };
    // DNS rebinding: another Host is refused.
    let r = s
        .send(Method::GET, "/api/state", None, &Opts { host: Some("evil.example:47101".into()), ..o(Some(&owner)) })
        .await;
    assert_eq!(r.status, StatusCode::MISDIRECTED_REQUEST);
    // CSRF: a write with the cookie and no Origin, or another Origin.
    let body = Some(json!({ "name": "X", "key": "XX" }));
    let r = s.send(Method::POST, "/api/projects", body.clone(), &Opts { origin: Some(None), ..o(Some(&owner)) }).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.error(), "Missing Origin.");
    let r = s
        .send(
            Method::POST,
            "/api/projects",
            body.clone(),
            &Opts { origin: Some(Some("https://evil.example".into())), ..o(Some(&owner)) },
        )
        .await;
    assert_eq!(r.error(), "Wrong Origin.");
    let r = s
        .send(
            Method::POST,
            "/api/projects",
            body.clone(),
            &Opts { headers: vec![("sec-fetch-site".into(), "cross-site".into())], ..o(Some(&owner)) },
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // A link followed from another site (an invite in webmail) is a
    // cross-site GET navigation: the page opens. Anything else cross-site,
    // a fetch of the API or a form posted with the navigation, is refused.
    let cross = |mode: &str| Opts {
        headers: vec![("sec-fetch-site".into(), "cross-site".into()), ("sec-fetch-mode".into(), mode.into())],
        ..o(None)
    };
    let r = s.send(Method::GET, "/signin", None, &cross("navigate")).await;
    assert_ne!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = s.send(Method::GET, "/api/server/status", None, &cross("navigate")).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = s.send(Method::GET, "/api/server/status", None, &cross("cors")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = s.send(Method::GET, "/signin", None, &cross("no-cors")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = s.send(Method::POST, "/api/auth/signout", Some(json!({})), &cross("navigate")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // The desktop's launch secret is never accepted here.
    let r = s
        .send(
            Method::GET,
            "/api/state",
            None,
            &Opts { headers: vec![("x-crewline-launch".into(), "0".repeat(64))], ..o(Some(&owner)) },
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Security headers on every answer.
    let r = s.get("/api/state", Some(&owner)).await;
    for h in ["content-security-policy", "x-frame-options", "x-content-type-options", "referrer-policy"] {
        assert!(r.headers.contains_key(h), "{h}");
    }
    assert_eq!(r.headers.get("cache-control").unwrap(), "no-store");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forwarded_addresses_count_only_from_trusted_proxies() {
    use crewline_core::features::server::config::{Input, ServerConfig};
    let cfg = ServerConfig::from_input(&Input {
        public_url: Some("https://plan.example.com"),
        bind: None,
        trusted_proxies: Some("172.30.157.10"),
        allow_insecure_http: false,
        backup_hour: None,
    })
    .unwrap();
    let s = server_with(cfg);
    let token = s.setup_token();
    let via = |peer: &str, xff: &str| Opts {
        peer: Some(format!("{peer}:4000").parse().unwrap()),
        headers: vec![("x-forwarded-for".into(), xff.into())],
        ..Default::default()
    };
    let body = json!({ "token": token, "name": "Asha", "email": "asha@example.com", "password": PASSWORD });
    let r = s.send(Method::POST, "/api/server/setup/owner", Some(body), &via("172.30.157.10", "198.51.100.7")).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let set = r.headers.get("set-cookie").unwrap().to_str().unwrap();
    assert!(set.starts_with("__Host-crewline=") && set.contains("Secure"), "{set}");
    assert_eq!(r.headers.get("strict-transport-security").unwrap(), "max-age=31536000");
    let ip: String = s.db().query_row("SELECT ip FROM session", [], |r| r.get(0)).unwrap();
    assert_eq!(ip, "198.51.100.7");
    // From anyone else, the header is ignored.
    let r = s
        .send(
            Method::POST,
            "/api/auth/signin",
            Some(json!({ "email": "asha@example.com", "password": PASSWORD })),
            &via("203.0.113.5", "1.2.3.4"),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let ips: Vec<String> = {
        let c = s.db();
        let mut st = c.prepare("SELECT ip FROM session ORDER BY created_at").unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
    };
    assert_eq!(ips[1], "203.0.113.5");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admins_change_members_but_only_the_owner_changes_admins() {
    let s = server();
    let owner = s.owner().await;
    let admin = s.join(&owner, "ada@example.com", "admin", json!([])).await;
    let ben = s.join(&owner, "ben@example.com", "member", json!([])).await;
    let ben_id = s.me(&ben).await["user"]["id"].as_str().unwrap().to_string();
    let admin_id = s.me(&admin).await["user"]["id"].as_str().unwrap().to_string();
    let r = s
        .call(Method::PATCH, &format!("/api/admin/users/{ben_id}"), Some(&admin), Some(json!({ "role": "guest" })))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = s
        .call(Method::PATCH, &format!("/api/admin/users/{ben_id}"), Some(&admin), Some(json!({ "role": "admin" })))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = s.post(&format!("/api/admin/users/{admin_id}/disable"), Some(&admin), json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = s
        .call(Method::PATCH, &format!("/api/admin/users/{admin_id}"), Some(&owner), Some(json!({ "role": "member" })))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    // Members don't reach the admin pages at all.
    assert_eq!(s.get("/api/admin/users", Some(&ben)).await.status, StatusCode::FORBIDDEN);
    let list = s.get("/api/admin/users", Some(&owner)).await;
    assert_eq!(list.body.as_array().unwrap().len(), 3);
    assert!(list.body.to_string().find("password").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_alone_never_swaps_the_authenticator() {
    let s = server();
    let owner = s.owner().await;
    let setup = s.post("/api/auth/two-factor/setup", Some(&owner), json!({})).await;
    let secret = setup.body["secret"].as_str().unwrap().to_string();
    let r = s.post("/api/auth/two-factor/enable", Some(&owner), json!({ "code": totp_now(&secret) })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let before: String = s.db().query_row("SELECT totp_secret FROM credential", [], |r| r.get(0)).unwrap();
    // Someone holding only the session tries to enrol their own authenticator.
    let again = s.post("/api/auth/two-factor/setup", Some(&owner), json!({})).await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{:?}", again.body);
    let r = s.post("/api/auth/two-factor/enable", Some(&owner), json!({ "code": totp_now(&secret) })).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{:?}", r.body);
    // Turning it off takes the password.
    let r = s.post("/api/auth/two-factor/disable", Some(&owner), json!({ "password": "not the password!!" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let after: String = s.db().query_row("SELECT totp_secret FROM credential", [], |r| r.get(0)).unwrap();
    assert_eq!(before, after);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admins_cannot_raise_anyone_to_admin_or_owner() {
    let s = server();
    let owner = s.owner().await;
    let admin = s.join(&owner, "ada@example.com", "admin", json!([])).await;
    let ben = s.join(&owner, "ben@example.com", "member", json!([])).await;
    let ben_id = s.me(&ben).await["user"]["id"].as_str().unwrap().to_string();
    // No admin invites from an admin, made or reissued.
    let r = s.post("/api/admin/invites", Some(&admin), json!({ "role": "admin" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let r = s.post("/api/admin/invites", Some(&owner), json!({ "role": "admin", "email": "cy@example.com" })).await;
    let invite_id = r.body["invite"]["id"].as_str().unwrap().to_string();
    let r = s.post(&format!("/api/admin/invites/{invite_id}/reissue"), Some(&admin), json!({})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{:?}", r.body);
    let revoked: Option<String> =
        s.db().query_row("SELECT revoked_at FROM invite WHERE id = ?1", [&invite_id], |r| r.get(0)).unwrap();
    assert_eq!(revoked, None, "a refused reissue leaves the old link working");
    // No invite ever makes an owner, and no PATCH does either.
    let r = s.post("/api/admin/invites", Some(&owner), json!({ "role": "owner" })).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    for (who, role) in [(&admin, "admin"), (&admin, "owner"), (&owner, "owner")] {
        let r = s
            .call(Method::PATCH, &format!("/api/admin/users/{ben_id}"), Some(who), Some(json!({ "role": role })))
            .await;
        assert!(r.status.is_client_error(), "{role}: {:?}", r.body);
    }
    let role: String = s.db().query_row("SELECT role FROM user WHERE id = ?1", [&ben_id], |r| r.get(0)).unwrap();
    assert_eq!(role, "member");
    let owners: i64 = s.db().query_row("SELECT count(*) FROM user WHERE role = 'owner'", [], |r| r.get(0)).unwrap();
    assert_eq!(owners, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_invite_never_claims_an_account_that_signs_in() {
    let s = server();
    let owner = s.owner().await;
    let ws: String = s.db().query_row("SELECT id FROM workspace", [], |r| r.get(0)).unwrap();
    for (id, disabled) in [("p-1", 0), ("p-2", 1)] {
        s.db()
            .execute(
                "INSERT INTO user (id, workspace_id, name, colour, role, can_sign_in, disabled, created_at, updated_at)
                 VALUES (?1, ?2, 'Priya', '#CFE0D8', 'member', 0, ?3, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
                rusqlite::params![id, ws, disabled],
            )
            .unwrap();
    }
    let owner_id = s.me(&owner).await["user"]["id"].as_str().unwrap().to_string();
    let ben = s.join(&owner, "ben@example.com", "member", json!([])).await;
    let ben_id = s.me(&ben).await["user"]["id"].as_str().unwrap().to_string();
    // Refused when the invite is made: the owner, someone who signs in, a
    // disabled person.
    for claim in [&owner_id, &ben_id, &"p-2".to_string()] {
        let r = s.post("/api/admin/invites", Some(&owner), json!({ "role": "member", "claims_user_id": claim })).await;
        assert!(r.status.is_client_error(), "{claim}: {:?}", r.body);
    }
    // Two invites for the same person: the first makes the account, the
    // second can't take it over.
    let first = s.invite(&owner, json!({ "role": "member", "claims_user_id": "p-1" })).await;
    let second = s.invite(&owner, json!({ "role": "member", "claims_user_id": "p-1" })).await;
    let accept = |token: String, email: &str, pw: &str| {
        json!({ "token": token, "name": "Priya", "email": email, "password": pw })
    };
    let r = s.post("/api/auth/invite/accept", None, accept(first, "priya@example.com", PASSWORD)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let r = s
        .post("/api/auth/invite/accept", None, accept(second, "mallory@example.com", "mallory's own password"))
        .await;
    assert!(r.status.is_client_error(), "{:?}", r.body);
    assert_eq!(s.signin("priya@example.com", PASSWORD).await.status, StatusCode::OK);
    assert_eq!(s.signin("mallory@example.com", "mallory's own password").await.status, StatusCode::UNAUTHORIZED);
}

/// Sends `n` copies of a request at once and answers their statuses.
async fn at_once<F, Fut>(n: usize, send: F) -> Vec<StatusCode>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Reply>,
{
    futures_util::future::join_all((0..n).map(|_| send())).await.into_iter().map(|r| r.status).collect()
}

fn count(all: &[StatusCode], want: StatusCode) -> usize {
    all.iter().filter(|s| **s == want).count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guesses_sent_at_once_are_counted_before_they_are_checked() {
    use crewline_core::features::server::limiter::{PER_ACCOUNT, PER_ADDRESS};
    let s = server();
    let owner = s.owner().await;
    s.join(&owner, "ben@example.com", "member", json!([])).await;
    let from = |ip: &str| Opts { peer: Some(format!("{ip}:4000").parse().unwrap()), ..Default::default() };
    // Forty wrong passwords for one account, all at once: only the limit's
    // worth are checked; the rest wait.
    let (srv, o) = (&s, &from("10.1.0.1"));
    let body = json!({ "email": "ben@example.com", "password": "not the password!" });
    let all = at_once(40, move || srv.send(Method::POST, "/api/auth/signin", Some(body.clone()), o)).await;
    assert_eq!(count(&all, StatusCode::UNAUTHORIZED), PER_ACCOUNT, "{all:?}");
    assert_eq!(count(&all, StatusCode::TOO_MANY_REQUESTS), 40 - PER_ACCOUNT, "{all:?}");
    // Good sign-ins from one address are taken back, so an office behind
    // one address never runs out.
    let office = from("10.2.0.1");
    for i in 0..=PER_ADDRESS {
        let body = json!({ "email": "asha@example.com", "password": PASSWORD });
        let r = s.send(Method::POST, "/api/auth/signin", Some(body), &office).await;
        assert_eq!(r.status, StatusCode::OK, "sign-in {i}: {:?}", r.body);
    }
}

/// The owner with two-factor on: their recovery codes and a sign-in waiting
/// for a code.
async fn two_factor_owner(s: &Srv) -> (Vec<String>, String) {
    let owner = s.owner().await;
    let setup = s.post("/api/auth/two-factor/setup", Some(&owner), json!({})).await;
    let secret = setup.body["secret"].as_str().unwrap().to_string();
    let r = s.post("/api/auth/two-factor/enable", Some(&owner), json!({ "code": totp_now(&secret) })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let codes = r.body["recovery_codes"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().into()).collect();
    let pending = s.signin("asha@example.com", PASSWORD).await.cookie().unwrap();
    (codes, pending)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn second_factor_codes_sent_at_once_are_counted_too() {
    use crewline_core::features::server::limiter::PER_ACCOUNT;
    let s = server();
    let (_codes, pending) = two_factor_owner(&s).await;
    let (srv, pending) = (&s, pending.as_str());
    let all = at_once(40, move || srv.post("/api/auth/two-factor", Some(pending), json!({ "code": "12345" }))).await;
    assert_eq!(count(&all, StatusCode::UNAUTHORIZED), PER_ACCOUNT, "{all:?}");
    assert_eq!(count(&all, StatusCode::TOO_MANY_REQUESTS), 40 - PER_ACCOUNT, "{all:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovery_codes_work_when_the_secrets_file_was_lost() {
    use crewline_core::features::server::{runtime, secrets};
    let s = server();
    let (codes, pending) = two_factor_owner(&s).await;
    // The secrets file is gone (or a restore came without one): a new one
    // can't open the authenticator secret.
    let fresh = tempfile::tempdir().unwrap();
    let rt = runtime(&s.app).unwrap();
    *rt.secrets.write().unwrap() = secrets::load_or_create(fresh.path()).unwrap();
    let r = s.post("/api/auth/two-factor", Some(&pending), json!({ "code": "123456" })).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{:?}", r.body);
    assert!(r.error().contains("recovery codes"), "{}", r.error());
    // A recovery code needs no key.
    let r = s.post("/api/auth/two-factor", Some(&pending), json!({ "code": codes[0] })).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(s.get("/api/state", Some(&pending)).await.status, StatusCode::OK);
}
