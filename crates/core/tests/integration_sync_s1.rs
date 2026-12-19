//! End-to-end integration tests for S1 offline copies (`feat/int-sync-s1`):
//! - Device sign-in with real ServerCredentials (Argon2 + 2FA) & strict token isolation
//! - Devices list (own vs admin scope) & revoke + auto-revoke on disable / make-guest
//! - Offline-copies policy & courtesy lock
//! - `GET /api/sync/v1/whoami` (http API token accepted; device/stdio token rejected)
//! - Full `TeamWorker` over real loopback HTTP `HttpsTransport`: snapshot, pull,
//!   read-only copy view (`GET` ok with `crewline-offline-copy-as-of`, `POST` 409),
//!   wipe on device revocation
//! - One-time import link (`import-link` -> `import-upload` -> `import-status` -> reuse 409)

mod server_util;

use std::net::Ipv4Addr;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use crewline_core::features::moves::teams::Team;
use crewline_core::features::server::config::ServerConfig;
use crewline_core::features::sync_s1::client::engine::{SignInForm, TeamWorker};
use crewline_core::features::sync_s1::client::keyring::{self, TokenStorage};
use crewline_core::features::sync_s1::client::settings::{Choice, CopyState};
use crewline_core::features::sync_s1::client::view;
use crewline_core::features::sync_s1::protocol::PROTOCOL_HEADER;
use crewline_core::features::sync_s1::wiring::HttpsTransport;
use crewline_core::ops::DataLock;
use serde_json::{Value, json};
use server_util::{Opts, PASSWORD, server, server_with};
use tower::ServiceExt;

fn free_low_port(start: u16) -> u16 {
    (start..start + 500)
        .find(|&p| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, p)).is_ok())
        .expect("free loopback port < 32768")
}

#[tokio::test]
async fn s1_device_auth_devices_policy_whoami_and_import_link() {
    let srv = server();
    let owner = srv.owner().await;
    let pid = srv.project(&owner, "ALP").await;
    let member = srv.join(&owner, "mira@example.com", "member", json!([])).await;
    let member_id = srv.me(&member).await["user"]["id"].as_str().unwrap().to_string();

    // Wrong password on device sign-in is rejected.
    let bad = srv
        .send(
            Method::POST,
            "/api/sync/v1/device/sign-in",
            Some(json!({
                "email": "mira@example.com",
                "password": "wrong password 123",
                "name": "Mira laptop",
                "app_version": "0.1.0",
                "offline_level": "read_only"
            })),
            &Opts { headers: vec![(PROTOCOL_HEADER.into(), "1".into())], ..Default::default() },
        )
        .await;
    assert_eq!(bad.status, StatusCode::UNAUTHORIZED, "{:?}", bad.body);

    // Valid device sign-in issues a `crwd_` device token.
    let ok = srv
        .send(
            Method::POST,
            "/api/sync/v1/device/sign-in",
            Some(json!({
                "email": "mira@example.com",
                "password": PASSWORD,
                "name": "Mira laptop",
                "app_version": "0.1.0",
                "offline_level": "read_only"
            })),
            &Opts { headers: vec![(PROTOCOL_HEADER.into(), "1".into())], ..Default::default() },
        )
        .await;
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.body);
    let dev_token = ok.body["token"].as_str().unwrap().to_string();
    let dev_id = ok.body["device_id"].as_str().unwrap().to_string();
    assert!(dev_token.starts_with("crwd_"));

    // Token isolation: device token CANNOT call regular REST routes.
    let rest_with_dev = srv
        .send(
            Method::GET,
            "/api/projects",
            None,
            &Opts {
                headers: vec![(header::AUTHORIZATION.as_str().into(), format!("Bearer {dev_token}"))],
                ..Default::default()
            },
        )
        .await;
    assert_eq!(rest_with_dev.status, StatusCode::UNAUTHORIZED);

    // Session cookie CANNOT call device-only sync pull.
    let pull_with_cookie = srv
        .send(
            Method::POST,
            "/api/sync/v1/pull",
            Some(json!({ "epoch": ok.body["epoch"], "after_seq": 0 })),
            &Opts {
                cookie: Some(member.clone()),
                headers: vec![(PROTOCOL_HEADER.into(), "1".into())],
                ..Default::default()
            },
        )
        .await;
    assert_eq!(pull_with_cookie.status, StatusCode::UNAUTHORIZED);

    // Member sees own devices, cannot pass scope=all.
    let own = srv.get("/api/sync/v1/devices", Some(&member)).await;
    assert_eq!(own.status, StatusCode::OK, "{:?}", own.body);
    assert_eq!(own.body["devices"].as_array().unwrap().len(), 1);
    let forbidden_all = srv.get("/api/sync/v1/devices?scope=all", Some(&member)).await;
    assert_eq!(forbidden_all.status, StatusCode::FORBIDDEN);

    // Owner sees all devices.
    let all = srv.get("/api/sync/v1/devices?scope=all", Some(&owner)).await;
    assert_eq!(all.status, StatusCode::OK, "{:?}", all.body);
    assert_eq!(all.body["devices"].as_array().unwrap().len(), 1);

    // Policy: member cannot PUT, owner can PUT and GET.
    let pol_forbid = srv
        .call(Method::PUT, "/api/sync/v1/policy", Some(&member), Some(json!({ "offline_copies": "read_only" })))
        .await;
    assert_eq!(pol_forbid.status, StatusCode::FORBIDDEN);
    let pol_ok = srv
        .call(
            Method::PUT,
            "/api/sync/v1/policy",
            Some(&owner),
            Some(json!({ "offline_copies": "read_only", "offline_max_days": 14 })),
        )
        .await;
    assert_eq!(pol_ok.status, StatusCode::OK, "{:?}", pol_ok.body);
    assert_eq!(pol_ok.body["offline_copies"], "read_only");
    assert_eq!(pol_ok.body["offline_max_days"], 14);

    // `whoami`: accepts an `http` API token, rejects a `crwd_` device token.
    let tok_res = srv
        .post("/api/ai/tokens", Some(&member), json!({ "name": "Claude", "access": "read_only", "channel": "http" }))
        .await;
    assert_eq!(tok_res.status, StatusCode::OK, "{:?}", tok_res.body);
    let http_tok = tok_res.body["secret"].as_str().unwrap().to_string();

    let who_ok = srv
        .send(
            Method::GET,
            "/api/sync/v1/whoami",
            None,
            &Opts {
                headers: vec![(header::AUTHORIZATION.as_str().into(), format!("Bearer {http_tok}"))],
                ..Default::default()
            },
        )
        .await;
    assert_eq!(who_ok.status, StatusCode::OK, "{:?}", who_ok.body);
    assert_eq!(who_ok.body["user_id"], member_id);

    let who_dev = srv
        .send(
            Method::GET,
            "/api/sync/v1/whoami",
            None,
            &Opts {
                headers: vec![(header::AUTHORIZATION.as_str().into(), format!("Bearer {dev_token}"))],
                ..Default::default()
            },
        )
        .await;
    assert_eq!(who_dev.status, StatusCode::UNAUTHORIZED);

    // Making member a guest automatically revokes their offline device.
    let role_res = srv
        .call(
            Method::PATCH,
            &format!("/api/admin/users/{member_id}"),
            Some(&owner),
            Some(json!({ "role": "guest", "projects": [{ "project_id": pid, "role": "viewer" }] })),
        )
        .await;
    assert_eq!(role_res.status, StatusCode::OK, "{:?}", role_res.body);

    let after_guest = srv.get("/api/sync/v1/devices?scope=all", Some(&owner)).await;
    let dev_row = after_guest.body["devices"].as_array().unwrap().iter().find(|d| d["id"] == dev_id).unwrap();
    assert!(dev_row["revoked_at"].is_string(), "making member a guest must revoke their device: {dev_row:?}");

    // One-time import link: create -> upload -> status -> reuse refused (409).
    let link_res = srv.post("/api/sync/v1/import-link", Some(&owner), json!({})).await;
    assert_eq!(link_res.status, StatusCode::OK, "{:?}", link_res.body);
    let link_tok = link_res.body["token"].as_str().unwrap().to_string();

    let up_req = Request::builder()
        .method(Method::POST)
        .uri("/api/sync/v1/import-upload")
        .header(header::HOST, srv.cfg.authority.clone())
        .header(header::AUTHORIZATION, format!("Bearer {link_tok}"))
        .body(Body::from(b"fake-tar-payload".to_vec()))
        .unwrap();
    let up_res = srv.reply(up_req, None).await;
    assert_eq!(up_res.status, StatusCode::OK, "{:?}", up_res.body);

    let st_res = srv
        .send(
            Method::GET,
            "/api/sync/v1/import-status",
            None,
            &Opts {
                headers: vec![(header::AUTHORIZATION.as_str().into(), format!("Bearer {link_tok}"))],
                ..Default::default()
            },
        )
        .await;
    assert_eq!(st_res.status, StatusCode::OK, "{:?}", st_res.body);
    assert_eq!(st_res.body["state"], "imported");

    // Second upload with the same token is refused with 409.
    let reuse_req = Request::builder()
        .method(Method::POST)
        .uri("/api/sync/v1/import-upload")
        .header(header::HOST, srv.cfg.authority.clone())
        .header(header::AUTHORIZATION, format!("Bearer {link_tok}"))
        .body(Body::from(b"second".to_vec()))
        .unwrap();
    let reuse_res = srv.reply(reuse_req, None).await;
    assert_eq!(reuse_res.status, StatusCode::CONFLICT, "{:?}", reuse_res.body);
}

#[tokio::test]
async fn s1_worker_sync_copy_view_and_wipe_on_revoke() {
    let port = free_low_port(27520);
    let cfg = ServerConfig::loopback(port);
    let srv = server_with(cfg.clone());
    let owner = srv.owner().await;
    let pid = srv.project(&owner, "SYN").await;
    let t1 =
        srv.post(&format!("/api/projects/{pid}/tasks"), Some(&owner), json!({ "title": "First synced task" })).await;
    assert_eq!(t1.status, StatusCode::OK, "{:?}", t1.body);

    // Spawn the real server on loopback so HttpsTransport talks over real TCP.
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let router = srv.router.clone();
    let srv_task = tokio::spawn(async move {
        let _ = axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()).await;
    });

    // Fetch server instance_id via /api/instance (also verifies sync_protocols & epoch).
    let inst = srv.get("/api/instance", None).await;
    assert_eq!(inst.status, StatusCode::OK, "{:?}", inst.body);
    let iid = inst.body["instance_id"].as_str().unwrap().to_string();
    assert_eq!(inst.body["sync_protocols"]["min"], 1);
    assert_eq!(inst.body["sync_protocols"]["max"], 1);

    let client_dir = tempfile::tempdir().unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let team = Team {
        id: "t-sync-1".into(),
        name: "Sync Team".into(),
        origin: origin.clone(),
        url: format!("{origin}/"),
        added_at: "2026-01-01T00:00:00Z".into(),
        opened_at: None,
        ca_pin: None,
        ca_fingerprint: None,
        instance_id: Some(iid.clone()),
        instance_key_b64: None,
        alt_addresses: Vec::new(),
        local_name: None,
        reachable: Some(true),
        last_reachable_at: None,
        moved_to: None,
    };

    let rt_handle = tokio::runtime::Handle::current();
    let client_path = client_dir.path().to_path_buf();
    let iid_c = iid.clone();
    let (worker, st) = tokio::task::spawn_blocking(move || {
        let tr = Arc::new(HttpsTransport::for_team(&team, rt_handle).unwrap());
        let secrets = keyring::store_for(&client_path, TokenStorage::File).unwrap();
        let mut w = TeamWorker::open(&client_path, &iid_c, tr, secrets).unwrap();
        let form = SignInForm {
            email: "asha@example.com".into(),
            password: PASSWORD.into(),
            code: None,
            device_name: "Test Laptop".into(),
            choice: Choice::ReadOnly,
            token_storage: TokenStorage::File,
        };
        let st1 = w.sign_in(&form).unwrap();
        let st2 = if st1.state == CopyState::Building { w.step() } else { st1 };
        (w, st2)
    })
    .await
    .unwrap();
    assert_eq!(st.state, CopyState::Ready, "worker should reach Ready: {st:?}");
    assert!(st.as_of.is_some());

    // Create a second task on the server and run one incremental pull step.
    let t2 = srv
        .post(&format!("/api/projects/{pid}/tasks"), Some(&owner), json!({ "title": "Second incremental task" }))
        .await;
    assert_eq!(t2.status, StatusCode::OK);

    let (worker, st_inc) = tokio::task::spawn_blocking(move || {
        let mut w = worker;
        let s = w.step();
        (w, s)
    })
    .await
    .unwrap();
    assert_eq!(st_inc.state, CopyState::Ready);

    // Start the read-only copy view and verify GET works + POST is refused 409.
    let lock = Arc::new(DataLock::try_acquire(client_dir.path()).unwrap());
    let vh = view::start_view(lock, &iid).await.unwrap();
    let vrouter = view::router(vh.app.clone());
    let host_hdr = format!("127.0.0.1:{}", vh.port);
    let origin_hdr = format!("http://{host_hdr}");

    let status_res = vrouter
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/sync/view/status")
                .header(header::HOST, &host_hdr)
                .header(crewline_core::api::guard::SECRET_HEADER, &vh.secret)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status_res.status(), StatusCode::OK);
    assert!(status_res.headers().contains_key(view::AS_OF_HEADER));
    let st_json: Value = serde_json::from_slice(&to_bytes(status_res.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(st_json["serving"], true);
    assert_eq!(st_json["locked"], false);

    // Read tasks from the replica via normal GET /api/projects/{pid}/tasks.
    let tasks_res = vrouter
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/api/projects/{pid}/tasks"))
                .header(header::HOST, &host_hdr)
                .header(crewline_core::api::guard::SECRET_HEADER, &vh.secret)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tasks_res.status(), StatusCode::OK);
    let tasks_json: Value = serde_json::from_slice(&to_bytes(tasks_res.into_body(), 1 << 20).await.unwrap()).unwrap();
    let titles: Vec<&str> = tasks_json.as_array().unwrap().iter().filter_map(|t| t["title"].as_str()).collect();
    assert!(titles.contains(&"First synced task"), "{titles:?}");
    assert!(titles.contains(&"Second incremental task"), "{titles:?}");

    // Any write to the read-only copy view is refused 409 `read_only_copy`.
    let write_res = vrouter
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/projects/{pid}/tasks"))
                .header(header::HOST, &host_hdr)
                .header(header::ORIGIN, &origin_hdr)
                .header(crewline_core::api::guard::SECRET_HEADER, &vh.secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "title": "Should fail" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(write_res.status(), StatusCode::CONFLICT);
    let write_body: Value = serde_json::from_slice(&to_bytes(write_res.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(write_body["code"], "read_only_copy");

    // Revoke the device on the server -> next worker step wipes the local replica!
    let devs = srv.get("/api/sync/v1/devices?scope=all", Some(&owner)).await;
    let dev_id = devs.body["devices"][0]["id"].as_str().unwrap().to_string();
    let rev = srv.post(&format!("/api/sync/v1/devices/{dev_id}/revoke"), Some(&owner), json!({})).await;
    assert_eq!(rev.status, StatusCode::OK, "{:?}", rev.body);

    let st_revoked = tokio::task::spawn_blocking(move || {
        let mut w = worker;
        w.step()
    })
    .await
    .unwrap();
    assert_eq!(st_revoked.state, CopyState::Off, "revoked device must wipe and turn off: {st_revoked:?}");
    let paths = crewline_core::features::sync_s1::client::Paths::new(client_dir.path(), &iid).unwrap();
    assert!(!paths.replica().exists(), "replica must be deleted on revoke");

    vh.task.abort();
    srv_task.abort();
}
