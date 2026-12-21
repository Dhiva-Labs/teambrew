//! The LAN listener (2.7 step 9, section 10): it refuses non-private binds,
//! serves TLS with the instance's leaf, answers the signed hello, refuses
//! the launch secret, unknown Host names and "stdio" tokens, calls the
//! sign-in gate, follows leaf reissues, and the runner pauses off an
//! approved network. It bounds what one peer can hold and closes silent and
//! idle connections. Tests bind loopback through the test-only path; a
//! second peer connects from 127.0.0.2 (all of 127/8 is loopback on Linux).

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rustls::pki_types::ServerName;
use teambrew_core::features::lan::client::{fetch_hello, parse_response, probe_ca};
use teambrew_core::features::lan::identity::{Epoch, InstanceKey};
use teambrew_core::features::lan::listener::{
    HostAllowlist, LanHooks, LanLimits, LanListener, MAX_HANDSHAKES, MAX_HANDSHAKES_PER_PEER, RequestGate, STOP_GRACE,
    TokenChannels, check_bind_ip, host_only,
};
use teambrew_core::features::lan::net::{
    ApprovedNetwork, Gateway, IfAddr, IfaceKind, Interface, NetSource, NetworkSnapshot,
};
use teambrew_core::features::lan::pin::{CaPin, PinnedVerifier};
use teambrew_core::features::lan::runner::{LanRunner, RunnerConfig, SharingStatus};
use teambrew_core::features::lan::tls::{CaOptions, TlsManager};
use teambrew_core::features::lan::{self, InstanceInfo, LanState};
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
    let tls = Arc::new(
        TlsManager::create(
            dir.path(),
            &CaOptions { local_name: Some("asha-laptop.local".into()), name_constraints: true },
        )
        .unwrap(),
    );
    tls.ensure_leaf(&[IP.to_string(), "asha-laptop.local".into()]).unwrap();
    let key = InstanceKey::load_or_create(dir.path()).unwrap();
    let state = Arc::new(LanState {
        key,
        info: RwLock::new(InstanceInfo {
            instance_id: ID.into(),
            epoch: Epoch { counter: 2, nonce: "ab".into() },
            public_url: None,
        }),
        tls: Some(tls.clone()),
    });
    Host { _dir: dir, tls, state }
}

/// The tags of the /slow requests that reached their handler.
static SLOW_ENTERED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn router(state: Arc<LanState>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/projects", get(|| async { "projects" }))
        .route("/api/auth/signin", get(|| async { "signin" }))
        // Never answers: a request held open, as a live stream would be.
        // It notes its tag first, so a test knows the request got there.
        .route(
            "/slow/{tag}",
            get(|axum::extract::Path(tag): axum::extract::Path<String>| async move {
                SLOW_ENTERED.lock().unwrap().push(tag);
                std::future::pending::<&'static str>().await
            }),
        )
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
    LanListener::start_loopback(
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
    assert!(body.contains("teambrew mcp"));
    // The scheme in any case, with any spaces or tabs, and a second header.
    for auth in [
        "Authorization: bearer stdio-abc\r\n",
        "Authorization: BEARER stdio-abc\r\n",
        "Authorization: Bearer\tstdio-abc\r\n",
        "Authorization: Bearer   stdio-abc \r\n",
        "Authorization: Bearer http-abc\r\nAuthorization: Bearer stdio-abc\r\n",
    ] {
        let (s, _) = raw(a, IP, pin, &req("/api/projects", &ok, auth)).await.unwrap();
        assert_eq!(s, 401, "{auth:?}");
    }
    let (s, _) = raw(a, IP, pin, &req("/api/projects", &ok, "Authorization: Bearer http-abc\r\n")).await.unwrap();
    assert_eq!(s, 200);
    let (s, _) = raw(a, IP, pin, &req("/api/projects", &ok, "Authorization: bearer\thttp-abc\r\n")).await.unwrap();
    assert_eq!(s, 200);
    let (s, _) = raw(a, IP, pin, &req("/api/auth/signin", &ok, "")).await.unwrap();
    assert_eq!(s, 429);
    l.stop().await;
}

#[tokio::test]
async fn a_reissued_leaf_is_served_without_a_restart() {
    let h = host();
    let hosts = HostAllowlist::new(vec![IP.to_string()]);
    let l = LanListener::start_loopback(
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

/// A PEM block, as the TLS manager writes its files.
fn pem(label: &str, der: &[u8]) -> String {
    let b64 = data_encoding::BASE64.encode(der);
    let lines: Vec<&str> = b64.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap()).collect();
    format!("-----BEGIN {label}-----\n{}\n-----END {label}-----\n", lines.join("\n"))
}

#[tokio::test]
async fn a_leaf_key_that_is_not_its_certificates_is_made_again_on_open() {
    let d = tempfile::tempdir().unwrap();
    let opts = CaOptions { local_name: Some("asha-laptop.local".into()), name_constraints: true };
    let m = TlsManager::create(d.path(), &opts).unwrap();
    m.ensure_leaf(&[IP.to_string()]).unwrap();
    let (pin, first) = (m.ca_pin(), m.leaf_der());
    drop(m);
    // A sound pair is kept as it is (the key check passes for this key type).
    let m = TlsManager::open(d.path()).unwrap();
    assert_eq!(m.leaf_der(), first);
    assert!(!m.ensure_leaf(&[IP.to_string()]).unwrap());
    // A crash in reissue after the new key and before the new certificate:
    // the key on disk is not the certificate's.
    let today = chrono::Utc::now().date_naive();
    let other = m.issue_leaf_dated(&[IP.to_string()], today, today + chrono::Duration::days(30)).unwrap();
    std::fs::write(d.path().join("lan/leaf.key.pem"), pem("PRIVATE KEY", &other.key_pkcs8)).unwrap();
    drop(m);
    let m = Arc::new(TlsManager::open(d.path()).unwrap());
    assert_ne!(m.leaf_der(), first, "the mismatched pair was loaded");
    assert_eq!(m.leaf_names(), vec![IP.to_string()]);
    // The new pair serves: a pinned client completes the handshake.
    let l = LanListener::start_loopback(
        &[SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)],
        m.server_config(),
        Router::new().route("/healthz", get(|| async { "ok" })),
        LanHooks::default(),
        HostAllowlist::new(vec![IP.to_string()]),
    )
    .await
    .unwrap();
    assert_eq!(raw(l.local_addrs()[0], IP, pin, &req("/healthz", IP, "")).await.unwrap(), (200, "ok".into()));
    l.stop().await;
    // And it was written: opening again keeps it.
    assert_eq!(TlsManager::open(d.path()).unwrap().leaf_der(), m.leaf_der());
    // A certificate file that will not load is made again too, rather than
    // failing the open.
    std::fs::write(d.path().join("lan/leaf.cert.pem"), "not a certificate").unwrap();
    let again = TlsManager::open(d.path()).unwrap();
    assert!(!again.leaf_der().is_empty());
    assert_ne!(again.leaf_der(), m.leaf_der());
}

#[test]
fn hostile_chunk_sizes_are_errors_not_panics() {
    for size in ["ffffffffffffffff", "fffffffffffffffe", "7fffffffffffffff", "10000000000000000", "ab"] {
        let r = std::panic::catch_unwind(|| {
            parse_response(format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{size}\r\nab\r\n").as_bytes())
        });
        assert!(r.expect("the parser panicked").is_err(), "{size}");
    }
    let ok = parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n0\r\n\r\n").unwrap();
    assert_eq!(ok, (200, b"ab".to_vec()));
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

async fn wait_for(
    rx: &mut tokio::sync::watch::Receiver<SharingStatus>,
    f: impl Fn(&SharingStatus) -> bool,
) -> SharingStatus {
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
    let home = ApprovedNetwork {
        gateway_ip: Ipv4Addr::new(192, 168, 1, 1),
        gateway_mac: "02:11:22:33:44:55".into(),
        label: None,
        approved_at: None,
    };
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
    wait_for(
        &mut st,
        |s| matches!(s, SharingStatus::Sharing { names, .. } if names.contains(&"192.168.1.57".to_string())),
    )
    .await;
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

/// Opens a pinned TLS connection and sends a request for /slow, which never
/// answers, then waits until its handler runs (each request has its own tag).
async fn hold_open(l: &LanListener, pin: CaPin) -> tokio_rustls::client::TlsStream<tokio::net::TcpStream> {
    let a = l.local_addrs()[0];
    let cfg = Arc::new(Arc::new(PinnedVerifier::new(pin)).client_config());
    let tcp = tokio::net::TcpStream::connect(a).await.unwrap();
    let mut tls = TlsConnector::from(cfg).connect(ServerName::try_from(IP.to_string()).unwrap(), tcp).await.unwrap();
    static NEXT_TAG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tag = NEXT_TAG.fetch_add(1, std::sync::atomic::Ordering::Relaxed).to_string();
    tls.write_all(req(&format!("/slow/{tag}"), IP, "").as_bytes()).await.unwrap();
    tls.flush().await.unwrap();
    eventually(|| SLOW_ENTERED.lock().unwrap().contains(&tag)).await;
    assert_eq!(l.open_connections(), 1);
    tls
}

async fn eventually(cond: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !cond() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The client side of a cut: the read ends (end of file or an error)
/// instead of waiting for an answer that never comes.
async fn read_ends(mut tls: tokio_rustls::client::TlsStream<tokio::net::TcpStream>) {
    let mut buf = Vec::new();
    let r = tokio::time::timeout(Duration::from_secs(5), tls.read_to_end(&mut buf)).await;
    assert!(r.is_ok(), "the client still waits after the cut");
    assert!(buf.is_empty(), "no response was due: {}", String::from_utf8_lossy(&buf));
}

#[tokio::test]
async fn cutting_connections_ends_an_open_request_and_keeps_listening() {
    let h = host();
    let l = start(&h, vec![IP.into()]).await;
    let pin = h.tls.ca_pin();
    let held = hold_open(&l, pin).await;
    assert_eq!(l.cut_connections(), 1);
    read_ends(held).await;
    eventually(|| l.open_connections() == 0).await;
    // The listening socket stays open: a new request is served.
    let a = l.local_addrs()[0];
    assert_eq!(raw(a, IP, pin, &req("/healthz", IP, "")).await.unwrap(), (200, "ok".into()));
    eventually(|| l.open_connections() == 0).await;
    l.stop().await;
}

#[tokio::test]
async fn stop_cuts_what_is_still_open_after_the_grace() {
    let h = host();
    let l = start(&h, vec![IP.into()]).await;
    let a = l.local_addrs()[0];
    let held = hold_open(&l, h.tls.ca_pin()).await;
    let t = tokio::time::Instant::now();
    tokio::time::timeout(STOP_GRACE * 2 + Duration::from_secs(2), l.stop()).await.expect("stop returned");
    assert!(t.elapsed() >= STOP_GRACE, "stop cut before the grace ran out");
    read_ends(held).await;
    // Nothing listens there any more (the accept task ends just after).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::net::TcpStream::connect(a).await.is_ok() {
        assert!(tokio::time::Instant::now() < deadline, "{a} still accepts after stop");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn the_loopback_path_refuses_anything_but_loopback() {
    let h = host();
    for a in ["192.168.1.20:0", "0.0.0.0:0", "[::]:0", "8.8.8.8:0"] {
        let r = LanListener::start_loopback(
            &[a.parse().unwrap()],
            h.tls.server_config(),
            router(h.state.clone()),
            LanHooks::default(),
            HostAllowlist::new(vec![]),
        )
        .await;
        let err = r.err().unwrap_or_else(|| panic!("{a} was bound")).to_string();
        assert!(err.contains("binds only loopback"), "{a}: {err}");
    }
}

async fn start_with(h: &Host, limits: LanLimits) -> LanListener {
    LanListener::start_loopback(
        &[SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)],
        h.tls.server_config(),
        router(h.state.clone()),
        LanHooks { limits, ..Default::default() },
        HostAllowlist::new(vec![IP.into()]),
    )
    .await
    .unwrap()
}

/// A TCP connection from a chosen loopback source address.
async fn tcp_from(src: [u8; 4], to: SocketAddr) -> tokio::net::TcpStream {
    let s = tokio::net::TcpSocket::new_v4().unwrap();
    s.bind(SocketAddr::new(IpAddr::from(src), 0)).unwrap();
    s.connect(to).await.unwrap()
}

/// A pinned TLS connection from a chosen loopback source address.
async fn tls_from(
    src: [u8; 4],
    to: SocketAddr,
    pin: CaPin,
) -> std::io::Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>> {
    let cfg = Arc::new(Arc::new(PinnedVerifier::new(pin)).client_config());
    TlsConnector::from(cfg).connect(ServerName::try_from(IP.to_string()).unwrap(), tcp_from(src, to).await).await
}

/// Reads until the server closes (end of file or an error), within `d`.
async fn closed_within(s: &mut (impl tokio::io::AsyncRead + Unpin), d: Duration) -> bool {
    let mut b = [0u8; 1024];
    tokio::time::timeout(d, async {
        loop {
            match s.read(&mut b).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    })
    .await
    .is_ok()
}

#[tokio::test]
async fn one_peer_cannot_take_every_handshake() {
    let h = host();
    let l = start(&h, vec![IP.into()]).await;
    let a = l.local_addrs()[0];
    // One device opens as many silent sockets as there are handshake slots.
    let mut silent = Vec::new();
    for _ in 0..MAX_HANDSHAKES {
        silent.push(tcp_from([127, 0, 0, 2], a).await);
    }
    eventually(|| l.open_connections() == MAX_HANDSHAKES_PER_PEER).await;
    // Past its own share, each is closed at once instead of waiting out the
    // handshake timeout.
    assert!(closed_within(silent.last_mut().unwrap(), Duration::from_secs(2)).await);
    assert_eq!(l.open_connections(), MAX_HANDSHAKES_PER_PEER);
    // Everyone else still joins.
    let (s, _) = raw(a, IP, h.tls.ca_pin(), &req("/healthz", IP, "")).await.unwrap();
    assert_eq!(s, 200);
    drop(silent);
    eventually(|| l.open_connections() == 0).await;
    l.stop().await;
}

#[tokio::test]
async fn silent_and_idle_connections_are_closed() {
    let h = host();
    let short = Duration::from_millis(300);
    let limits = LanLimits { handshake_timeout: short, header_read_timeout: short, ..Default::default() };
    let l = start_with(&h, limits).await;
    let (a, pin) = (l.local_addrs()[0], h.tls.ca_pin());
    let within = Duration::from_secs(3);
    // No handshake at all.
    let mut tcp = tcp_from([127, 0, 0, 1], a).await;
    assert!(closed_within(&mut tcp, within).await, "a silent socket stayed open");
    // A handshake, then nothing.
    let mut quiet = tls_from([127, 0, 0, 1], a, pin).await.unwrap();
    assert!(closed_within(&mut quiet, within).await, "a quiet connection stayed open");
    // Half a request line, then nothing.
    let mut half = tls_from([127, 0, 0, 1], a, pin).await.unwrap();
    half.write_all(b"GET /healthz HTTP/1.1\r\nHo").await.unwrap();
    half.flush().await.unwrap();
    assert!(closed_within(&mut half, within).await, "half a request held the connection");
    // One answered request, then idle on keep-alive.
    let mut idle = tls_from([127, 0, 0, 1], a, pin).await.unwrap();
    idle.write_all(req("/healthz", IP, "").replace("Connection: close\r\n", "").as_bytes()).await.unwrap();
    let mut got = Vec::new();
    let mut b = [0u8; 1024];
    while !got.ends_with(b"ok") {
        let n = tokio::time::timeout(within, idle.read(&mut b)).await.unwrap().unwrap();
        assert!(n > 0, "closed before the answer");
        got.extend_from_slice(&b[..n]);
    }
    assert!(String::from_utf8_lossy(&got).starts_with("HTTP/1.1 200"));
    assert!(closed_within(&mut idle, within).await, "an idle keep-alive connection stayed open");
    eventually(|| l.open_connections() == 0).await;
    l.stop().await;
}

#[tokio::test]
async fn caps_per_peer_and_in_total_bound_open_connections() {
    let h = host();
    let limits = LanLimits { connections_per_peer: 2, connections: 3, ..Default::default() };
    let l = start_with(&h, limits).await;
    let (a, pin) = (l.local_addrs()[0], h.tls.ca_pin());
    let first = vec![tls_from([127, 0, 0, 2], a, pin).await.unwrap(), tls_from([127, 0, 0, 2], a, pin).await.unwrap()];
    // A third from the same peer is closed before its handshake.
    assert!(tls_from([127, 0, 0, 2], a, pin).await.is_err());
    // Another peer fills the last place; past the total, everyone waits.
    let other = tls_from([127, 0, 0, 3], a, pin).await.unwrap();
    assert!(tls_from([127, 0, 0, 3], a, pin).await.is_err());
    assert!(raw(a, IP, pin, &req("/healthz", IP, "")).await.is_err());
    assert_eq!(l.open_connections(), 3);
    drop(first);
    eventually(|| l.open_connections() == 1).await;
    assert_eq!(raw(a, IP, pin, &req("/healthz", IP, "")).await.unwrap(), (200, "ok".into()));
    drop(other);
    eventually(|| l.open_connections() == 0).await;
    l.stop().await;
}
