//! A connection accepted when the process has no descriptor to spare is
//! still counted, cut and stopped. (The listener once tracked connections
//! through a duplicate descriptor; when that dup failed the connection was
//! served anyway, out of reach of a pause or a fencing cut.)
//!
//! Alone in its own test binary, because it lowers RLIMIT_NOFILE for the
//! whole process.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use crewline_core::features::lan::listener::{HostAllowlist, LanHooks, LanListener};
use crewline_core::features::lan::pin::{CaPin, PinnedVerifier};
use crewline_core::features::lan::tls::{CaOptions, TlsManager};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

const IP: &str = "192.168.1.20";

fn soft_limit(n: Option<u64>) -> u64 {
    let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: getrlimit and setrlimit only read and write the struct given.
    unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut r), 0);
        let old = r.rlim_cur;
        if let Some(n) = n {
            r.rlim_cur = n;
            assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &r), 0);
        }
        old
    }
}

/// The two lowest free descriptor numbers.
fn two_free() -> [i32; 2] {
    // SAFETY: dup and close on descriptors this function opens itself.
    unsafe {
        let a = libc::dup(0);
        let b = libc::dup(0);
        assert!(a >= 0 && b >= 0);
        libc::close(a);
        libc::close(b);
        [a, b]
    }
}

/// Connects with exactly two descriptors to spare: the client's socket and
/// the one the listener accepts. Nothing else can be opened meanwhile.
async fn connect_squeezed(addr: SocketAddr, pin: CaPin) -> TlsStream<tokio::net::TcpStream> {
    let cfg = Arc::new(Arc::new(PinnedVerifier::new(pin)).client_config());
    let free = two_free();
    let old = soft_limit(Some(free[1] as u64 + 1));
    let r = async {
        let tcp = tokio::net::TcpStream::connect(addr).await?;
        TlsConnector::from(cfg).connect(ServerName::try_from(IP.to_string()).unwrap(), tcp).await
    }
    .await;
    soft_limit(Some(old));
    r.expect("connect with two descriptors to spare")
}

async fn eventually(cond: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !cond() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Sends a request whose answer comes only after 30 s, and waits until the
/// handler has it.
async fn ask_late(tls: &mut TlsStream<tokio::net::TcpStream>) {
    tls.write_all(format!("GET /late HTTP/1.1\r\nHost: {IP}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    tls.flush().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
}

/// The read ends promptly, and without the late answer.
async fn ends_unanswered(mut tls: TlsStream<tokio::net::TcpStream>) {
    let mut buf = Vec::new();
    let r = tokio::time::timeout(Duration::from_secs(5), tls.read_to_end(&mut buf)).await;
    assert!(r.is_ok(), "the connection outlived the cut");
    assert!(!String::from_utf8_lossy(&buf).contains("late answer"), "answered after the cut");
}

#[tokio::test(flavor = "current_thread")]
async fn a_connection_accepted_with_no_descriptor_to_spare_is_still_cut_and_stopped() {
    let d = tempfile::tempdir().unwrap();
    let opts = CaOptions { local_name: Some("asha-laptop.local".into()), name_constraints: true };
    let m = TlsManager::create(d.path(), &opts).unwrap();
    m.ensure_leaf(&[IP.to_string()]).unwrap();
    let router = Router::new().route(
        "/late",
        get(|| async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            "late answer"
        }),
    );
    let l = LanListener::start_loopback(
        &[SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)],
        m.server_config(),
        router,
        LanHooks::default(),
        HostAllowlist::new(vec![IP.to_string()]),
    )
    .await
    .unwrap();
    let a = l.local_addrs()[0];

    let mut cut = connect_squeezed(a, m.ca_pin()).await;
    eventually(|| l.open_connections() == 1).await;
    ask_late(&mut cut).await;
    assert_eq!(l.cut_connections(), 1);
    ends_unanswered(cut).await;
    eventually(|| l.open_connections() == 0).await;

    let mut stopped = connect_squeezed(a, m.ca_pin()).await;
    eventually(|| l.open_connections() == 1).await;
    ask_late(&mut stopped).await;
    l.stop().await;
    ends_unanswered(stopped).await;
}
