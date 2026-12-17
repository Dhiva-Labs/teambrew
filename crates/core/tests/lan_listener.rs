//! The LAN listener (2.7 step 9, section 10): it refuses non-private binds,
//! serves TLS with the instance's leaf, answers the signed hello, refuses
//! the launch secret, unknown Host names and "stdio" tokens, calls the
//! sign-in gate, follows leaf reissues, and the runner pauses off an
//! approved network. Tests bind loopback through the test-only path.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use crewline_core::features::lan::client::{fetch_hello, parse_response, probe_ca};
use crewline_core::features::lan::identity::{Epoch, InstanceKey};
use crewline_core::features::lan::listener::{
    HostAllowlist, LanHooks, LanListener, RequestGate, TokenChannels, check_bind_ip, host_only,
};
use crewline_core::features::lan::net::{
    ApprovedNetwork, Gateway, IfAddr, IfaceKind, Interface, NetSource, NetworkSnapshot,
};
use crewline_core::features::lan::pin::{CaPin, PinnedVerifier};
use crewline_core::features::lan::runner::{LanRunner, RunnerConfig, SharingStatus};
use crewline_core::features::lan::tls::{CaOptions, TlsManager};
use crewline_core::features::lan::{self, InstanceInfo, LanState};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsConnector;

const ID: &str = "0193f9a0-7b2c-7def-8abc-0123456789ab";
const IP: &str = "192.168.1.20";

struct Host {
    _dir: tempfile::TempDir,
    tls: Arc<TlsManager>,
    state: Arc<LanState>,
}

fn host() -> Host {
    let dir = tempfile::tempdir().unwrap();
    let tls = Arc::new(TlsManager::create(dir.path(), &CaOptions { local_name: Some("asha-laptop.local".into()), name_constraints: true }).unwrap());
    tls.ensure_leaf(&[IP.to_string(), "asha-laptop.local".into()]).unwrap();
    let key = InstanceKey::load_or_create(dir.path()).unwrap();
    let state = Arc::new(LanState {
        key,
        info: RwLock::new(InstanceInfo { instance_id: ID.into(), epoch: Epoch { counter: 2, nonce: "ab".into() }, public_url: None }),
        tls: Some(tls.clone()),
    });
    Host { _dir: dir, tls, state }
}

fn router(state: Arc<LanState>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/projects", get(|| async { "projects" }))
        .route("/api/auth/signin", get(|| async { "signin" }))
        .merge(lan::routes(state))
}

struct Stdio;
impl TokenChannels for Stdio {
    fn is_stdio(&self, t: &str) -> bool {
        t.starts_with("stdio-")
    }
}

struct SignInLimit;
impl RequestGate for SignInLimit {
    fn check(&self, parts: &Parts, _peer: SocketAddr) -> Option<Response> {
        (parts.uri.path() == "/api/auth/signin").then(|| (StatusCode::TOO_MANY_REQUESTS, "slow down").into_response())
    }
}

async fn start(h: &Host, hosts: Vec<String>) -> LanListener {
    let hooks = LanHooks { gate: Some(Arc::new(SignInLimit)), tokens: Some(Arc::new(Stdio)), ..Default::default() };
    LanListener::start_unchecked(
        &[SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)],
        h.tls.server_config(),
        router(h.state.clone()),
        hooks,
        HostAllowlist::new(hosts),
    )
    .await
    .unwrap()
}

/// One raw HTTP/1.1 request over a pinned TLS connection.
async fn raw(addr: SocketAddr, server_name: &str, pin: CaPin, request: &str) -> std::io::Result<(u16, String)> {
    let cfg = Arc::new(Arc::new(PinnedVerifier::new(pin)).client_config());
    let tcp = tokio::net::TcpStream::connect(addr).await?;
    let mut tls = TlsConnector::from(cfg).connect(ServerName::try_from(server_name.to_string()).unwrap(), tcp).await?;
    tls.write_all(request.as_bytes()).await?;
    let mut buf = Vec::new();
    tls.read_to_end(&mut buf).await?;
    let (s, b) = parse_response(&buf).map_err(std::io::Error::other)?;
    Ok((s, String::from_utf8_lossy(&b).into_owned()))
}

fn req(path: &str, host: &str, extra: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n{extra}Connection: close\r\n\r\n")
}

#[tokio::test]
async fn non_private_binds_are_refused() {
    for a in ["127.0.0.1", "8.8.8.8", "169.254.10.1", "fe80::1", "::1", "0.0.0.0", "100.64.0.1", "2001:db8::1"] {
        assert!(check_bind_ip(a.parse().unwrap(), false).is_err(), "{a}");
    }
    for a in ["192.168.1.20", "10.1.2.3", "172.20.0.1", "fd00::5"] {
        check_bind_ip(a.parse().unwrap(), false).unwrap();
    }
    check_bind_ip("100.64.0.1".parse().unwrap(), true).unwrap();
    let h = host();
    for a in ["127.0.0.1:0", "0.0.0.0:0", "[::]:0", "8.8.8.8:0"] {
        let r = LanListener::start(
            &[a.parse().unwrap()],
            false,
            h.tls.server_config(),
            router(h.state.clone()),
            LanHooks::default(),
            HostAllowlist::new(vec![]),
        )
        .await;
        let err = r.err().unwrap_or_else(|| panic!("{a} was bound")).to_string();
        assert!(err.contains("binds only private addresses"), "{a}: {err}");
    }
}

#[tokio::test]
async fn serves_a_signed_hello_bound_to_its_leaf() {
    let h = host();
    let l = start(&h, vec![IP.into()]).await;
    let addr = l.local_addrs()[0];
    let pk = h.state.key.public_key();
    let (answer, v) = fetch_hello(addr, IP, h.tls.ca_pin(), Some(&pk), Some(ID)).await.unwrap();
    assert_eq!(v.epoch, Epoch { counter: 2, nonce: "ab".into() });
    assert_eq!(answer.ca_display, Some(h.tls.ca_pin().display()));
    // Another team's pin never gets that far.
    let other = tempfile::tempdir().unwrap();
    let other = TlsManager::create(other.path(), &CaOptions::default()).unwrap();
    assert!(fetch_hello(addr, IP, other.ca_pin(), None, None).await.is_err());
    // A typed address shows the CA the host presents.
    assert_eq!(probe_ca(addr, IP).await.unwrap(), h.tls.ca_pin());
    l.stop().await;
}

#[tokio::test]
async fn the_guard_refuses_secret_header_unknown_host_and_stdio_tokens() {
    let h = host();
    let l = start(&h, vec![IP.into()]).await;
    let a = l.local_addrs()[0];
    let pin = h.tls.ca_pin();
    let ok = format!("{IP}:{}", a.port());
    assert_eq!(raw(a, IP, pin, &req("/api/projects", &ok, "")).await.unwrap(), (200, "projects".into()));
    let (s, _) = raw(a, IP, pin, &req("/api/projects", &ok, "x-crewline-launch: anything\r\n")).await.unwrap();
    assert_eq!(s, 400);
    // A name in the leaf but not (yet) in the allowlist, and one in neither.
    let (s, _) = raw(a, "asha-laptop.local", pin, &req("/api/projects", "asha-laptop.local", "")).await.unwrap();
    assert_eq!(s, 421);
    let (s, _) = raw(a, IP, pin, &req("/api/projects", "evil.example.com", "")).await.unwrap();
    assert_eq!(s, 421);
    let (s, body) = raw(a, IP, pin, &req("/api/projects", &ok, "Authorization: Bearer stdio-abc\r\n")).await.unwrap();
    assert_eq!(s, 401, "{body}");
    assert!(body.contains("crewline mcp"));
    let (s, _) = raw(a, IP, pin, &req("/api/projects", &ok, "Authorization: Bearer http-abc\r\n")).await.unwrap();
    assert_eq!(s, 200);
    let (s, _) = raw(a, IP, pin, &req("/api/auth/signin", &ok, "")).await.unwrap();
    assert_eq!(s, 429);
    l.stop().await;
}

#[tokio::test]
async fn a_reissued_leaf_is_served_without_a_restart() {
    let h = host();
    let hosts = HostAllowlist::new(vec![IP.to_string()]);
    let l = LanListener::start_unchecked(
        &[SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)],
        h.tls.server_config(),
        router(h.state.clone()),
        LanHooks::default(),
        hosts.clone(),
    )
    .await
    .unwrap();
    let a = l.local_addrs()[0];
    let pin = h.tls.ca_pin();
    assert!(raw(a, "192.168.1.57", pin, &req("/healthz", "192.168.1.57", "")).await.is_err());
    h.tls.ensure_leaf(&["192.168.1.57".to_string()]).unwrap();
    hosts.set(vec!["192.168.1.57".to_string()]);
    let (s, _) = raw(a, "192.168.1.57", pin, &req("/healthz", "192.168.1.57", "")).await.unwrap();
    assert_eq!(s, 200);
    // The hello now binds the new leaf.
    let (_, v) = fetch_hello(a, "192.168.1.57", pin, None, Some(ID)).await.unwrap();
    assert_eq!(v.instance_id, ID);
    l.stop().await;
}

#[test]
fn host_headers_are_compared_without_ports() {
    assert_eq!(host_only("192.168.1.20:47300"), "192.168.1.20");
    assert_eq!(host_only("[fd00::5]:47300"), "fd00::5");
    assert_eq!(host_only("Asha-Laptop.local."), "asha-laptop.local");
    let a = HostAllowlist::new(vec!["192.168.1.20".into(), "[fd00::5]".into()]);
    assert!(a.allows("192.168.1.20:1") && a.allows("[fd00::5]:47300") && !a.allows("192.168.1.21"));
}

struct FakeNet(Mutex<NetworkSnapshot>);
impl NetSource for FakeNet {
    fn snapshot(&self) -> std::io::Result<NetworkSnapshot> {
        Ok(self.0.lock().unwrap().clone())
    }
}

fn net(mac: &str, ip: &str) -> NetworkSnapshot {
    NetworkSnapshot {
        interfaces: vec![Interface {
            name: "wlan0".into(),
            kind: IfaceKind::Physical,
            up: true,
            addrs: vec![IfAddr { ip: ip.parse().unwrap(), prefix: 24 }],
        }],
        gateway: Some(Gateway { iface: "wlan0".into(), ip: Ipv4Addr::new(192, 168, 1, 1), mac: Some(mac.into()) }),
    }
}

async fn wait_for(rx: &mut tokio::sync::watch::Receiver<SharingStatus>, f: impl Fn(&SharingStatus) -> bool) -> SharingStatus {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let s = rx.borrow_and_update().clone();
            if f(&s) {
                return s;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("status in time")
}

#[tokio::test]
async fn the_runner_pauses_off_the_approved_network_and_resumes() {
    let h = host();
    let home = ApprovedNetwork { gateway_ip: Ipv4Addr::new(192, 168, 1, 1), gateway_mac: "02:11:22:33:44:55".into(), label: None, approved_at: None };
    let src = Arc::new(FakeNet(Mutex::new(net("02:11:22:33:44:55", IP))));
    let cfg = RunnerConfig {
        approved: vec![home],
        local_name: Some("asha-laptop.local".into()),
        poll: Duration::from_millis(50),
        test_bind: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        ..Default::default()
    };
    let r = LanRunner::spawn(cfg, h.tls.clone(), router(h.state.clone()), LanHooks::default(), src.clone(), false);
    let mut st = r.status();
    let s = wait_for(&mut st, |s| matches!(s, SharingStatus::Sharing { .. })).await;
    let SharingStatus::Sharing { addrs, names } = s else { unreachable!() };
    assert_eq!(names, vec![IP.to_string(), "asha-laptop.local".into()]);
    assert!(r.hosts().contains(&IP.to_string()));
    let (code, _) = raw(addrs[0], IP, h.tls.ca_pin(), &req("/healthz", IP, "")).await.unwrap();
    assert_eq!(code, 200);

    // Same network, a new address: the leaf is reissued for it.
    *src.0.lock().unwrap() = net("02:11:22:33:44:55", "192.168.1.57");
    wait_for(&mut st, |s| matches!(s, SharingStatus::Sharing { names, .. } if names.contains(&"192.168.1.57".to_string()))).await;
    assert!(h.tls.leaf_names().contains(&"192.168.1.57".to_string()));

    // Carried to a café: paused, nothing listening.
    *src.0.lock().unwrap() = net("02:99:99:99:99:99", "192.168.1.80");
    let s = wait_for(&mut st, |s| matches!(s, SharingStatus::PausedNetwork { .. })).await;
    assert!(matches!(s, SharingStatus::PausedNetwork { network: Some(ref n) } if n.gateway_mac == "02:99:99:99:99:99"));
    assert!(raw(addrs[0], IP, h.tls.ca_pin(), &req("/healthz", IP, "")).await.is_err());
    assert!(r.hosts().is_empty());

    // Back home: resumes by itself.
    *src.0.lock().unwrap() = net("02:11:22:33:44:55", IP);
    wait_for(&mut st, |s| matches!(s, SharingStatus::Sharing { .. })).await;

    // The owner's pause holds until resume.
    r.pause().await;
    wait_for(&mut st, |s| *s == SharingStatus::PausedOwner).await;
    r.resume().await;
    wait_for(&mut st, |s| matches!(s, SharingStatus::Sharing { .. })).await;
    r.stop().await;
}
