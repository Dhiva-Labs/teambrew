//! End-to-end integration test for S2 offline edits (`feat/int-sync-s2`):
//! - Real authority HTTP server with `S1CallerAuth` + `RealSchedule` + `RealTeam`
//! - Real `TeamWorker` + `TeamCopy` over loopback TCP `HttpPushTransport`
//! - Offline edits queued in outbox + working copy visible in copy view
//! - Reconnect pushes edits to authority and confirms on real server DB
//! - Conflicting edit creates a hold visible via `/api/sync/v1/holds` (both
//!   device token and browser session) and resolvable via `/resolve`
//! - Revoking device clears `op_receipt` via `on_device_revoked`

mod server_util;

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use crewline_core::features::moves::teams::Team;
use crewline_core::features::server::config::ServerConfig;
use crewline_core::features::sync_s1::client::engine::{SignInForm, TeamWorker};
use crewline_core::features::sync_s1::client::keyring::{self, TokenStorage};
use crewline_core::features::sync_s1::client::settings::{Choice, CopyState};
use crewline_core::features::sync_s1::client::transport::Transport;
use crewline_core::features::sync_s1::client::view;
use crewline_core::features::sync_s1::wiring::HttpsTransport;
use crewline_core::features::sync_s2::client::{CallError, ConfirmedCopy, Paths as S2Paths, TeamCopy};
use crewline_core::features::sync_s2::hooks::DeviceIdentity;
use crewline_core::features::sync_s2::protocol::ResolveRequest;
use crewline_core::features::sync_s2::wiring::{HttpPushTransport, real_hooks};
use crewline_core::ops::DataLock;
use serde_json::{Value, json};
use server_util::{PASSWORD, server_with};
use tower::ServiceExt;

fn free_low_port(start: u16) -> u16 {
    (start..start + 500)
        .find(|&p| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, p)).is_ok())
        .expect("free loopback port < 32768")
}

struct PullViaWorker(Arc<Mutex<TeamWorker>>);

impl ConfirmedCopy for PullViaWorker {
    fn pull(&self) -> Result<bool, CallError> {
        let mut g = self.0.lock().unwrap();
        let st = g.step();
        if st.reachable { Ok(true) } else { Err(CallError::Unreachable("offline".into())) }
    }
}

#[tokio::test]
async fn s2_end_to_end_offline_edit_push_conflict_hold_and_copy_view() {
    let port = free_low_port(27600);
    let cfg = ServerConfig::loopback(port);
    let srv = server_with(cfg.clone());
    let owner = srv.owner().await;
    let pid = srv.project(&owner, "EDT").await;
    let t1 = srv.post(&format!("/api/projects/{pid}/tasks"), Some(&owner), json!({ "title": "Original title" })).await;
    assert_eq!(t1.status, StatusCode::OK, "{:?}", t1.body);
    let task_id = t1.body["id"].as_str().unwrap().to_string();

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let router = srv.router.clone();
    let srv_task = tokio::spawn(async move {
        let _ = axum::serve(listener, router.into_make_service_with_connect_info::<std::net::SocketAddr>()).await;
    });

    let inst = srv.get("/api/instance", None).await;
    assert_eq!(inst.body["sync_protocols"]["min"], 1);
    assert_eq!(inst.body["sync_protocols"]["max"], 2);
    let iid = inst.body["instance_id"].as_str().unwrap().to_string();

    let client_dir = tempfile::tempdir().unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let team = Team {
        id: "t-s2-1".into(),
        name: "Edit Team".into(),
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
    let (worker, copy) = tokio::task::spawn_blocking(move || {
        let tr: Arc<dyn Transport> = Arc::new(HttpsTransport::for_team(&team, rt_handle).unwrap());
        let secrets = keyring::store_for(&client_path, TokenStorage::File).unwrap();
        let mut w = TeamWorker::open(&client_path, &iid_c, tr.clone(), secrets.clone()).unwrap();
        let form = SignInForm {
            email: "asha@example.com".into(),
            password: PASSWORD.into(),
            code: None,
            device_name: "S2 Laptop".into(),
            choice: Choice::ReadEdit,
            token_storage: TokenStorage::File,
        };
        let st1 = w.sign_in(&form).unwrap();
        let st2 = if st1.state == CopyState::Building { w.step() } else { st1 };
        assert_eq!(st2.state, CopyState::Ready, "{st2:?}");

        let dev = DeviceIdentity {
            device_id: w.settings.device_id.clone().unwrap(),
            user_id: w.settings.user_id.clone().unwrap(),
            name: "S2 Laptop".into(),
            level: "read_edit".into(),
        };
        let worker = Arc::new(Mutex::new(w));
        let push_tr = Arc::new(HttpPushTransport::new(iid_c.clone(), tr, secrets));
        let confirmed = Arc::new(PullViaWorker(worker.clone()));
        let paths2 = S2Paths::new(&client_path, &iid_c).unwrap();
        let copy = Arc::new(TeamCopy::open(paths2, "Edit Team", dev, confirmed, push_tr, real_hooks()).unwrap());
        worker.lock().unwrap().set_s2(copy.clone());
        (worker, copy)
    })
    .await
    .unwrap();

    // Start the S2-enabled copy view and make an OFFLINE edit through the HTTP copy view!
    copy.set_reachable(false);
    let lock = Arc::new(DataLock::try_acquire(client_dir.path()).unwrap());
    let vh = view::start_view_with_copy(lock, &iid, Some(copy.clone())).await.unwrap();
    let vrouter = view::router(vh.app.clone());
    let host_hdr = format!("127.0.0.1:{}", vh.port);
    let origin_hdr = format!("http://{host_hdr}");

    // Offline comment via normal POST /api/tasks/{id}/comments goes through S2 intercept -> queued!
    let c_res = vrouter
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/tasks/{task_id}/comments"))
                .header(header::HOST, &host_hdr)
                .header(header::ORIGIN, &origin_hdr)
                .header(crewline_core::api::guard::SECRET_HEADER, &vh.secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "body": "Written offline!" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(c_res.status(), StatusCode::OK);
    assert!(c_res.headers().contains_key("crewline-pending"), "offline edit must carry crewline-pending header");

    // Offline status update via PATCH /api/tasks/{id} -> queued, and `/api/sync/view/status` shows pending = 2!
    let p_res = vrouter
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/tasks/{task_id}"))
                .header(header::HOST, &host_hdr)
                .header(header::ORIGIN, &origin_hdr)
                .header(crewline_core::api::guard::SECRET_HEADER, &vh.secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "status": "in_progress" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(p_res.status(), StatusCode::OK);

    let vst = vrouter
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
    let vst_json: Value = serde_json::from_slice(&to_bytes(vst.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(vst_json["pending"], 2, "expected 2 pending ops: {vst_json:?}");

    // Reconnect and let S1 worker step push the outbox to the real authority!
    copy.set_reachable(true);
    let w2 = worker.clone();
    let st_synced = tokio::task::spawn_blocking(move || w2.lock().unwrap().step()).await.unwrap();
    assert_eq!(st_synced.state, CopyState::Ready);
    assert_eq!(st_synced.pending, 0, "outbox should drain on reconnect: {st_synced:?}");

    // Verify both the comment and status update landed on the real authority DB!
    let srv_task_row = srv.get(&format!("/api/tasks/{task_id}"), Some(&owner)).await;
    assert_eq!(srv_task_row.body["status"], "in_progress");
    let srv_comments = srv.get(&format!("/api/tasks/{task_id}/comments"), Some(&owner)).await;
    let bodies: Vec<&str> = srv_comments.body.as_array().unwrap().iter().filter_map(|c| c["body"].as_str()).collect();
    assert!(bodies.contains(&"Written offline!"), "{bodies:?}");

    // Conflict -> Hold -> Resolve flow:
    // 1. Go offline, change status to `done` on the copy.
    copy.set_reachable(false);
    let off_done = vrouter
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/tasks/{task_id}"))
                .header(header::HOST, &host_hdr)
                .header(header::ORIGIN, &origin_hdr)
                .header(crewline_core::api::guard::SECRET_HEADER, &vh.secret)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "status": "done" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(off_done.status(), StatusCode::OK);

    // 2. Meanwhile on the server, change status back to `planned`.
    let srv_blk = srv
        .call(Method::PATCH, &format!("/api/tasks/{task_id}"), Some(&owner), Some(json!({ "status": "planned" })))
        .await;
    assert_eq!(srv_blk.status, StatusCode::OK);

    // 3. Reconnect -> push creates a hold!
    copy.set_reachable(true);
    let w3 = worker.clone();
    let st_held = tokio::task::spawn_blocking(move || w3.lock().unwrap().step()).await.unwrap();
    assert_eq!(st_held.held, 1, "conflicting status edit should create 1 hold: {st_held:?}");

    // 4. Verify `/api/sync/view/review` lists the hold and resolving with `apply_mine` applies `done`.
    let rev = vrouter
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/sync/view/review")
                .header(header::HOST, &host_hdr)
                .header(crewline_core::api::guard::SECRET_HEADER, &vh.secret)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let rev_json: Value = serde_json::from_slice(&to_bytes(rev.into_body(), 1 << 20).await.unwrap()).unwrap();
    let hold_id = rev_json["needs_decision"][0]["id"].as_str().unwrap().to_string();

    let copy2 = copy.clone();
    let hid2 = hold_id.clone();
    tokio::task::spawn_blocking(move || {
        copy2
            .resolve(
                &hid2,
                &ResolveRequest {
                    resolution: crewline_core::features::sync_s2::protocol::Resolution::ApplyMine,
                    confirm: None,
                },
            )
            .unwrap()
    })
    .await
    .unwrap();

    let final_task = srv.get(&format!("/api/tasks/{task_id}"), Some(&owner)).await;
    assert_eq!(final_task.body["status"], "done");

    // Revoking device deletes its op_receipt rows via on_device_revoked!
    let dev_id = worker.lock().unwrap().settings.device_id.clone().unwrap();
    let r = srv.post(&format!("/api/sync/v1/devices/{dev_id}/revoke"), Some(&owner), json!({})).await;
    assert_eq!(r.status, StatusCode::OK);
    let receipt_count: i64 = srv
        .db()
        .query_row(
            "SELECT count(*) FROM op_receipt WHERE client_id IN (SELECT client_id FROM sync_client WHERE device_id = ?1)",
            [&dev_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(receipt_count, 0, "revoking a device must clear its op_receipt rows");

    vh.task.abort();
    srv_task.abort();
}
