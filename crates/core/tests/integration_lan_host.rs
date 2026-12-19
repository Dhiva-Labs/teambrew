//! End-to-end integration tests for L1 LAN host (`feat/int-lan-host`).

mod common;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use crewline_core::api;
use crewline_core::config::Storage;
use crewline_core::features::ai::service::{self as ai_svc, NewToken};
use crewline_core::features::ai::tokens::{self, Channel};
use crewline_core::features::lan::backup::{BackupTrigger, configure_off_machine, run_host_backup};
use crewline_core::features::lan::host::{
    ShareInput, hosted_dir, init_lan_box, is_hosted, make_local_only, seal_for_server_move, separate_local_copy,
    share_on_network,
};
use crewline_core::features::lan::hosted::{DbTokenChannels, open_hosted_pair};
use crewline_core::features::lan::listener::{LanLimits, TokenChannels};
use crewline_core::features::lan::net::{Gateway, IfAddr, IfaceKind, Interface, NetSource, NetworkSnapshot};
use crewline_core::ops::DataLock;
use crewline_core::service::project::{self, NewProject};
use serde_json::{Value, json};
use tower::ServiceExt;

struct FakeNet;

impl NetSource for FakeNet {
    fn snapshot(&self) -> std::io::Result<NetworkSnapshot> {
        Ok(NetworkSnapshot {
            interfaces: vec![Interface {
                name: "wlan0".into(),
                kind: IfaceKind::Physical,
                up: true,
                addrs: vec![IfAddr { ip: IpAddr::V4(Ipv4Addr::new(192, 168, 50, 10)), prefix: 24 }],
            }],
            gateway: Some(Gateway {
                iface: "wlan0".into(),
                ip: Ipv4Addr::new(192, 168, 50, 1),
                mac: Some("aa:bb:cc:dd:ee:01".into()),
            }),
        })
    }
}

async fn local_call(
    router: &axum::Router,
    secret: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "127.0.0.1:27200")
        .header(header::ORIGIN, "http://127.0.0.1:27200")
        .header(api::guard::SECRET_HEADER, secret);
    let body = match body {
        Some(v) => {
            b = b.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = router.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let st = res.status();
    let bytes = to_bytes(res.into_body(), 16 << 20).await.unwrap().to_vec();
    (st, bytes)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn l1_share_conversion_hosted_pair_invites_backups_and_transitions() {
    let ws = common::workspace();
    let dir = ws.dir.path().to_path_buf();
    let owner_id = ws.owner.user_id.clone().unwrap();

    // Seed a project and a desktop stdio API token before sharing.
    let _proj = ws
        .svc
        .command(&ws.owner, None, |w| {
            project::create(
                w,
                &NewProject {
                    key: "WEB".into(),
                    name: "Website".into(),
                    colour: None,
                    description: None,
                    status: None,
                },
            )
        })
        .unwrap();
    let stdio_secret = tokens::new_secret();
    let stdio_hash = tokens::hash(&stdio_secret);
    ws.svc
        .command(&ws.owner, None, |w| {
            ai_svc::create_token(
                w,
                &owner_id,
                &NewToken {
                    name: "Local Claude".into(),
                    access: Some("read_write".into()),
                    channel: Some("stdio".into()),
                    projects: None,
                    expires_in_days: None,
                },
                &stdio_hash,
                Channel::Stdio,
                &[Channel::Stdio, Channel::Http],
            )
        })
        .unwrap();
    // Release the desktop DB lock before conversion.
    drop(ws.svc);
    drop(ws.lock);

    // 1. Share on my network: converts into hosted/, carries over stdio token,
    //    and keeps the old desktop file as a backup archive.
    let rep = share_on_network(
        &dir,
        &ShareInput {
            email: "owner@example.com".into(),
            password: "correct horse battery staple".into(),
            backup_folder: None,
            backup_passphrase: None,
            port: Some(27300),
            network_label: Some("Office".into()),
        },
        &FakeNet,
    )
    .unwrap();
    assert!(is_hosted(&dir));
    assert_eq!(rep.tokens_carried_over, 1);
    assert!(!rep.ca_fingerprint.is_empty());
    let pre_backups: Vec<_> = std::fs::read_dir(dir.join("backups")).unwrap().flatten().collect();
    assert!(!pre_backups.is_empty(), "old desktop DB must be archived in backups/");

    // 2. Open the two-listener hosted pair.
    let secret = "a".repeat(64);
    let desktop_lock = Arc::new(DataLock::try_acquire(&dir).unwrap());
    let storage = Storage::inspect(&dir);
    let pair = open_hosted_pair(
        &dir,
        27200,
        secret.clone(),
        desktop_lock.clone(),
        storage,
        Arc::new(FakeNet),
        LanLimits::default(),
        None,
        false,
    )
    .unwrap();

    // Carried-over stdio token is identified as stdio and refused on LAN listener.
    let chan = DbTokenChannels::new(pair.lan_app.service().unwrap());
    assert!(chan.is_stdio(&stdio_secret));

    // Local desktop router serves Sharing panel status, CA PEM, and invite link + QR.
    let local_router = api::router(pair.local_app.clone());
    let (st, bytes) = local_call(&local_router, &secret, Method::GET, "/api/lan/status", None).await;
    assert_eq!(st, StatusCode::OK);
    let status: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status["hosted"], json!(true));
    assert_eq!(status["has_team_ca"], json!(true));
    assert_eq!(status["ca_fingerprint"], json!(rep.ca_fingerprint));

    let (st, pem) = local_call(&local_router, &secret, Method::GET, "/api/lan/ca.pem", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&pem).contains("BEGIN CERTIFICATE"));

    let (st, inv_bytes) = local_call(
        &local_router,
        &secret,
        Method::POST,
        "/api/lan/invite",
        Some(json!({ "role": "member", "name": "Ravi" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&inv_bytes));
    let inv: Value = serde_json::from_slice(&inv_bytes).unwrap();
    assert!(inv["link"].as_str().unwrap().contains("#t="));
    assert!(inv["link"].as_str().unwrap().contains("&ca="));
    assert!(inv["qr_svg"].as_str().unwrap().contains("<svg"));

    // 3. LAN server router refuses unauthenticated API calls and refuses desktop launch secret.
    let lan_router = crewline_core::features::server::serve::router(pair.lan_app.clone());
    let lan_host = pair.lan_app.slices.server.runtime().unwrap().cfg.authority.clone();
    let lan_req = Request::builder()
        .method(Method::GET)
        .uri("/api/projects")
        .header(header::HOST, &lan_host)
        .body(Body::empty())
        .unwrap();
    let lan_res = lan_router.clone().oneshot(lan_req).await.unwrap();
    assert_eq!(lan_res.status(), StatusCode::UNAUTHORIZED);

    let secret_req = Request::builder()
        .method(Method::GET)
        .uri("/api/projects")
        .header(header::HOST, &lan_host)
        .header(api::guard::SECRET_HEADER, &secret)
        .body(Body::empty())
        .unwrap();
    let secret_res = lan_router.clone().oneshot(secret_req).await.unwrap();
    assert_eq!(secret_res.status(), StatusCode::BAD_REQUEST);

    // 4. Host backups with an off-machine folder.
    let off_dir = tempfile::tempdir().unwrap();
    let svc = pair.lan_app.service().unwrap();
    let hdir = hosted_dir(&dir);
    configure_off_machine(&dir, &hdir, &svc, off_dir.path(), "alpha-bravo-charlie-delta").unwrap();
    let brep = run_host_backup(&hdir, &svc, BackupTrigger::Manual).unwrap();
    assert!(brep.local_path.is_file());
    assert!(brep.off_machine_path.as_ref().is_some_and(|p| p.is_file()));

    // 5. Separate local copy and sealed move archive both succeed.
    let actor = crewline_core::service::Actor {
        user_id: Some(owner_id.clone()),
        via: crewline_core::service::Via::App,
        agent: None,
    };
    let sep = separate_local_copy(&dir, &svc, &actor).unwrap();
    assert!(sep.path.is_file());
    let sealed = seal_for_server_move(&hdir, &svc, &actor, Some("https://plan.example.com")).unwrap();
    assert!(sealed.path.is_file());

    // 6. Make local only again converts cleanly back to a local desktop DB.
    let ml = make_local_only(&dir, &svc, &actor).unwrap();
    assert!(ml.desktop_db.is_file());
    assert!(!is_hosted(&dir));
}

#[test]
fn l1_init_lan_box_creates_ca_and_config() {
    let dir = tempfile::tempdir().unwrap();
    let rep = init_lan_box(dir.path(), Some(IpAddr::V4(Ipv4Addr::new(192, 168, 10, 20))), Some(27305)).unwrap();
    assert_eq!(rep.port, 27305);
    assert!(!rep.ca_fingerprint.is_empty());
    assert!(dir.path().join("lan").join("ca.cert.pem").is_file());
    assert!(dir.path().join("crewline.db").is_file());
}
