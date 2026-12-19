//! End-to-end integration tests for L2 LAN join (`feat/int-lan-join`):
//! - Invite link join over real pinned TLS
//! - Typed-address probe & fingerprint confirmation
//! - "Reach <team> at a new address…" (pinned to same CA & instance)
//! - Reachability ("Can't reach" when host stops)
//! - Duplicate-host detection (only a verified higher epoch stops sharing)

mod common;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock};

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use crewline_core::api::{self, App, Mode};
use crewline_core::config::Storage;
use crewline_core::features::lan::discovery::{Advert, DuplicateOutcome, short_id};
use crewline_core::features::lan::host::{ShareInput, hosted_dir, share_on_network};
use crewline_core::features::lan::identity::{Epoch, InstanceKey};
use crewline_core::features::lan::join::InviteLink;
use crewline_core::features::lan::join_routes::check_duplicate_advert;
use crewline_core::features::lan::listener::{HostAllowlist, LanHooks, LanListener};
use crewline_core::features::lan::net::{Gateway, IfAddr, IfaceKind, Interface, NetSource, NetworkSnapshot};
use crewline_core::features::lan::tls::{CaOptions, TlsManager};
use crewline_core::features::lan::{self, InstanceInfo, LanState};
use crewline_core::ops::DataLock;
use crewline_core::service::Service;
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

fn free_low_port(start: u16) -> u16 {
    (start..start + 500)
        .find(|&p| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, p)).is_ok())
        .expect("free loopback port < 32768")
}

async fn desktop_call(
    router: &axum::Router,
    secret: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "127.0.0.1:27400")
        .header(header::ORIGIN, "http://127.0.0.1:27400")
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
    let bytes = to_bytes(res.into_body(), 4 << 20).await.unwrap();
    let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (st, v)
}

async fn start_tls_hello_listener(
    tls: Arc<TlsManager>,
    key: InstanceKey,
    instance_id: &str,
    epoch: Epoch,
    port: u16,
) -> (LanListener, SocketAddr) {
    tls.ensure_leaf(&["127.0.0.1".into()]).unwrap();
    let state = Arc::new(LanState {
        key,
        info: RwLock::new(InstanceInfo {
            instance_id: instance_id.into(),
            epoch,
            public_url: Some(format!("https://127.0.0.1:{port}")),
        }),
        tls: Some(tls.clone()),
    });
    let app = lan::routes(state);
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let listener = LanListener::start_loopback(
        &[addr],
        tls.server_config(),
        app,
        LanHooks::default(),
        HostAllowlist::new(vec!["127.0.0.1".into()]),
    )
    .await
    .unwrap();
    (listener, addr)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn l2_invite_join_typed_probe_relocate_and_reachability() {
    // 1. Start a real TLS LAN host listener on loopback.
    let host_dir = tempfile::tempdir().unwrap();
    let test_ca = CaOptions { local_name: None, name_constraints: false };
    let tls = Arc::new(TlsManager::open_or_create(host_dir.path(), &test_ca).unwrap());
    let key1 = InstanceKey::load_or_create(host_dir.path()).unwrap();
    let instance_id = "01941234-5678-7000-8000-000000000001";
    let port1 = free_low_port(27410);
    let (listener1, _) =
        start_tls_hello_listener(tls.clone(), key1, instance_id, Epoch { counter: 1, nonce: "aaa".into() }, port1)
            .await;

    // 2. Build a desktop joiner app.
    let ws = common::workspace();
    let secret = "b".repeat(64);
    let joiner_app = Arc::new(App::new(
        Mode::Normal(Arc::new(ws.svc)),
        27400,
        secret.clone(),
        Arc::new(ws.lock),
        Storage::inspect(ws.dir.path()),
    ));
    let router = api::router(joiner_app.clone());

    // 3. Typed-address probe returns the CA fingerprint without pinning yet.
    let (st, probe) = desktop_call(
        &router,
        &secret,
        Method::POST,
        "/api/lan/probe",
        Some(json!({ "address": format!("127.0.0.1:{port1}") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{probe:?}");
    assert_eq!(probe["ca_pin"], json!(tls.ca_pin().to_b64url()));
    assert_eq!(probe["ca_fingerprint"], json!(tls.ca_pin().display()));

    // Refuses unconfirmed join and mismatched fingerprint.
    let (st, _) = desktop_call(
        &router,
        &secret,
        Method::POST,
        "/api/lan/join",
        Some(json!({ "address": format!("127.0.0.1:{port1}"), "ca_pin": probe["ca_pin"], "confirmed": false })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = desktop_call(
        &router,
        &secret,
        Method::POST,
        "/api/lan/join",
        Some(json!({
            "address": format!("127.0.0.1:{port1}"),
            "ca_pin": probe["ca_pin"],
            "confirmed_fingerprint": "0000 0000 0000 0000"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 4. Join via LAN invite link pins CA + instance_id + key and opens with ca_pin.
    let inv = InviteLink {
        host: "127.0.0.1".into(),
        port: port1,
        token: "secret-invite-token".into(),
        ca: tls.ca_pin(),
        instance_id: instance_id.into(),
        alt: vec![],
        local_name: None,
    };
    let (st, joined) = desktop_call(
        &router,
        &secret,
        Method::POST,
        "/api/lan/join",
        Some(json!({ "invite_link": inv.to_url(), "name": "Studio LAN" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{joined:?}");
    let team_id = joined["id"].as_str().unwrap().to_string();
    assert_eq!(joined["name"], json!("Studio LAN"));
    assert_eq!(joined["ca_pin"], json!(tls.ca_pin().to_b64url()));

    // `/api/moves/teams/{id}/open?json=1` returns ca_pin so Electron pins the partition.
    let (st, open_info) =
        desktop_call(&router, &secret, Method::GET, &format!("/api/moves/teams/{team_id}/open?json=1"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(open_info["ca_pin"], json!(tls.ca_pin().to_b64url()));

    // 5. Reachability is true while listener1 runs.
    let (st, reach) = desktop_call(&router, &secret, Method::GET, "/api/lan/teams/reachability", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reach[0]["reachable"], json!(true));

    // 6. "Reach <team> at a new address…": refuses a rogue host with a different CA!
    let rogue_dir = tempfile::tempdir().unwrap();
    let rogue_tls = Arc::new(TlsManager::open_or_create(rogue_dir.path(), &test_ca).unwrap());
    let rogue_key = InstanceKey::load_or_create(rogue_dir.path()).unwrap();
    let rogue_port = free_low_port(port1 + 1);
    let (rogue_listener, _) = start_tls_hello_listener(
        rogue_tls,
        rogue_key,
        instance_id,
        Epoch { counter: 1, nonce: "rog".into() },
        rogue_port,
    )
    .await;
    let (st, _) = desktop_call(
        &router,
        &secret,
        Method::POST,
        &format!("/api/lan/teams/{team_id}/address"),
        Some(json!({ "address": format!("127.0.0.1:{rogue_port}") })),
    )
    .await;
    assert!(st.is_client_error(), "rogue CA must be refused, got {st}");
    rogue_listener.stop().await;

    // Same host at a new port succeeds and keeps team_id + ca_pin.
    let port2 = free_low_port(rogue_port + 1);
    let key2 = InstanceKey::load_or_create(host_dir.path()).unwrap();
    let (listener2, _) =
        start_tls_hello_listener(tls.clone(), key2, instance_id, Epoch { counter: 1, nonce: "aaa".into() }, port2)
            .await;
    let (st, moved) = desktop_call(
        &router,
        &secret,
        Method::POST,
        &format!("/api/lan/teams/{team_id}/address"),
        Some(json!({ "address": format!("127.0.0.1:{port2}") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{moved:?}");
    assert_eq!(moved["id"], json!(team_id));
    assert_eq!(moved["origin"], json!(format!("https://127.0.0.1:{port2}")));
    assert_eq!(moved["ca_pin"], json!(tls.ca_pin().to_b64url()));

    // 7. Stopping both listeners makes reachability report false ("Can't reach").
    listener1.stop().await;
    listener2.stop().await;
    let (st, reach2) = desktop_call(&router, &secret, Method::GET, "/api/lan/teams/reachability", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reach2[0]["reachable"], json!(false));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn l2_duplicate_host_only_verified_higher_epoch_stops_sharing() {
    let ws = common::workspace();
    let dir = ws.dir.path().to_path_buf();
    drop(ws.svc);
    drop(ws.lock);
    let rep = share_on_network(
        &dir,
        &ShareInput {
            email: "owner@example.com".into(),
            password: "correct horse battery staple".into(),
            backup_folder: None,
            backup_passphrase: None,
            port: Some(27480),
            network_label: Some("Office".into()),
        },
        &FakeNet,
    )
    .unwrap();
    let hdir = hosted_dir(&dir);
    let tls_dir = tempfile::tempdir().unwrap();
    let tls =
        Arc::new(TlsManager::create(tls_dir.path(), &CaOptions { local_name: None, name_constraints: false }).unwrap());
    let key = InstanceKey::load_or_create(&hdir).unwrap();
    let lock = DataLock::try_acquire(&hdir).unwrap();
    let store = crewline_core::features::lan::hosted::open_desktop_host(&lock).unwrap();
    let svc = Arc::new(Service::new(Arc::new(store)));
    let own_epoch = Epoch { counter: 1, nonce: "ep1".into() };
    let own_addrs = vec![IpAddr::V4(Ipv4Addr::new(192, 168, 50, 10))];

    // 1. Rogue device with wrong key claiming our instance_id -> Warn, NOT StopSharing!
    let rogue_dir = tempfile::tempdir().unwrap();
    let rogue_key = InstanceKey::load_or_create(rogue_dir.path()).unwrap();
    let rogue_port = free_low_port(27485);
    let (rogue_listener, _) = start_tls_hello_listener(
        tls.clone(),
        rogue_key,
        &rep.instance_id,
        Epoch { counter: 99, nonce: "fake".into() },
        rogue_port,
    )
    .await;
    let rogue_adv = Advert {
        short_id: short_id(&rep.instance_id),
        ca_hex16: tls.ca_pin().hex16(),
        version: 1,
        name: Some("Studio".into()),
        host: "rogue.local.".into(),
        port: rogue_port,
        addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
    };
    let out1 = check_duplicate_advert(
        &hdir,
        &svc,
        &rep.instance_id,
        &key.public_key(),
        &own_epoch,
        &own_addrs,
        27480,
        tls.ca_pin(),
        "Studio",
        &rogue_adv,
    )
    .await
    .unwrap();
    assert!(matches!(out1, DuplicateOutcome::Warn { .. }), "unverified duplicate must warn only, got {out1:?}");
    assert!(
        svc.store().read(crewline_core::features::moves::lock_state).unwrap().is_none(),
        "unverified duplicate must NOT lock the host"
    );
    rogue_listener.stop().await;

    // 2. Real restored host signed with OUR OWN instance key and higher epoch -> StopSharing & fenced!
    let real_port = free_low_port(rogue_port + 1);
    let key_copy = InstanceKey::load_or_create(&hdir).unwrap();
    let (real_listener, _) = start_tls_hello_listener(
        tls.clone(),
        key_copy,
        &rep.instance_id,
        Epoch { counter: 2, nonce: "ep2".into() },
        real_port,
    )
    .await;
    let real_adv = Advert {
        short_id: short_id(&rep.instance_id),
        ca_hex16: tls.ca_pin().hex16(),
        version: 1,
        name: Some("Studio".into()),
        host: "restored.local.".into(),
        port: real_port,
        addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
    };
    let out2 = check_duplicate_advert(
        &hdir,
        &svc,
        &rep.instance_id,
        &key.public_key(),
        &own_epoch,
        &own_addrs,
        27480,
        tls.ca_pin(),
        "Studio",
        &real_adv,
    )
    .await
    .unwrap();
    assert!(
        matches!(out2, DuplicateOutcome::StopSharing { .. }),
        "verified higher epoch must stop sharing, got {out2:?}"
    );
    assert!(
        svc.store().read(crewline_core::features::moves::lock_state).unwrap().is_some(),
        "verified higher epoch must lock/fence this stale host"
    );
    real_listener.stop().await;
}
