//! The SSRF guard in front of client metadata documents (CIMD), against a
//! fake client host on 127.0.0.1 that only the test override can reach.
//! What must hold: https only; never a private, loopback, link-local or
//! otherwise special address, whether written in the URL or reached
//! through DNS; never a redirect, wherever it points; a capped body, with
//! or without Content-Length; one deadline; JSON only; no credentials sent.

mod common;
mod oauth_support;

use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use oauth_support::{Canary, FakeHost, HOST, Reply, test_tls, web_client_doc};
use teambrew_core::features::oauth::FetchPolicy;
use teambrew_core::features::oauth::ssrf::{FetchError, MAX_DOCUMENT_BYTES, fetch};
use teambrew_core::features::oauth::url::{WebUrl, check_client_id};

fn url(s: &str) -> WebUrl {
    WebUrl::parse(s).unwrap()
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_fake_host_is_reachable_only_through_the_override() {
    let host = FakeHost::start().await;
    host.serve("/client.json", Reply::json(web_client_doc(&host, "/client.json").to_string()));

    // Through the override: fetched, over TLS checked against the test root.
    let got = fetch(&host.policy(), &url(&host.url("/client.json"))).await.unwrap();
    assert!(String::from_utf8(got.body).unwrap().contains("auth_callback"));
    let head = host.requests.lock().unwrap().last().cloned().unwrap();
    assert!(head.starts_with("GET /client.json HTTP/1.1\r\n"), "{head}");
    let lower = head.to_ascii_lowercase();
    assert!(lower.contains(&format!("host: {HOST}:{}\r\n", host.addr.port())), "{head}");
    assert!(lower.contains("accept: application/json"), "{head}");
    // No credentials of any kind travel with the fetch.
    for h in ["cookie:", "authorization:", "proxy-authorization:"] {
        assert!(!lower.contains(h), "{h} sent: {head}");
    }

    // The same address by IP works too (the certificate names 127.0.0.1).
    let by_ip = format!("https://127.0.0.1:{}/client.json", host.addr.port());
    assert!(fetch(&host.policy(), &url(&by_ip)).await.is_ok());

    // The shipped policy refuses the very same host before connecting.
    let before = host.connections.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        fetch(&FetchPolicy::strict(), &url(&by_ip)).await.unwrap_err(),
        FetchError::PrivateAddress(ip("127.0.0.1"))
    );
    // cimd.test is a reserved name no real resolver answers: the strict
    // policy asks DNS and never reaches the fake host.
    assert!(fetch(&FetchPolicy::strict(), &url(&host.url("/client.json"))).await.is_err());
    assert_eq!(host.connections.load(std::sync::atomic::Ordering::SeqCst), before);

    // The override opens one exact socket address: the same IP on another
    // port stays refused.
    let canary = Canary::start().await;
    let other = format!("https://127.0.0.1:{}/client.json", canary.addr.port());
    assert_eq!(fetch(&host.policy(), &url(&other)).await.unwrap_err(), FetchError::PrivateAddress(ip("127.0.0.1")));
    assert_eq!(canary.count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_and_special_addresses_are_refused_before_connecting() {
    let host = FakeHost::start().await;
    let p = host.policy();
    for (u, want) in [
        ("https://10.0.0.1/c.json", FetchError::PrivateAddress(ip("10.0.0.1"))),
        ("https://172.16.5.4/c.json", FetchError::PrivateAddress(ip("172.16.5.4"))),
        ("https://192.168.1.20/c.json", FetchError::PrivateAddress(ip("192.168.1.20"))),
        ("https://100.64.0.7/c.json", FetchError::PrivateAddress(ip("100.64.0.7"))),
        ("https://169.254.169.254/latest/meta-data", FetchError::PrivateAddress(ip("169.254.169.254"))),
        ("https://0.0.0.0/c.json", FetchError::PrivateAddress(ip("0.0.0.0"))),
        ("https://127.0.0.1/c.json", FetchError::PrivateAddress(ip("127.0.0.1"))),
        ("https://[::1]/c.json", FetchError::PrivateAddress(ip("::1"))),
        ("https://[::ffff:10.1.2.3]/c.json", FetchError::PrivateAddress(ip("10.1.2.3"))),
        ("https://[::ffff:169.254.169.254]/c.json", FetchError::PrivateAddress(ip("169.254.169.254"))),
        ("https://[fd00:ec2::254]/c.json", FetchError::PrivateAddress(ip("fd00:ec2::254"))),
        ("https://[fe80::1]/c.json", FetchError::PrivateAddress(ip("fe80::1"))),
        ("https://[64:ff9b::a9fe:a9fe]/c.json", FetchError::PrivateAddress(ip("64:ff9b::a9fe:a9fe"))),
        ("https://[2002:a9fe:a9fe::1]/c.json", FetchError::PrivateAddress(ip("2002:a9fe:a9fe::1"))),
        ("https://localhost/c.json", FetchError::PrivateName("localhost".into())),
        ("https://metadata.google.internal/c.json", FetchError::PrivateName("metadata.google.internal".into())),
        ("https://printer.local/c.json", FetchError::PrivateName("printer.local".into())),
        ("https://intranet/c.json", FetchError::PrivateName("intranet".into())),
        ("http://1.1.1.1/c.json", FetchError::NotHttps),
    ] {
        assert_eq!(fetch(&p, &url(u)).await.unwrap_err(), want, "{u}");
    }
    assert_eq!(host.connections.load(std::sync::atomic::Ordering::SeqCst), 0);

    // Tricks the URL reader refuses before any of that: other spellings of
    // loopback, user info, schemes.
    for bad in [
        "https://127.1/c.json",
        "https://0x7f.0.0.1/c.json",
        "https://2130706433/c.json",
        "https://0177.0.0.1/c.json",
        "https://claude.ai@127.0.0.1/c.json",
        "file:///etc/passwd",
        "gopher://127.0.0.1/",
    ] {
        assert!(WebUrl::parse(bad).is_err() || check_client_id(bad).is_err(), "{bad}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn names_that_resolve_to_private_addresses_are_refused() {
    let host = FakeHost::start().await;
    let canary = Canary::start().await;
    let port = canary.addr.port();
    let p = host
        .policy()
        .with_test_host("rebind.test", &[IpAddr::V4(Ipv4Addr::LOCALHOST)])
        .with_test_host("metadata.test", &[ip("169.254.169.254")])
        .with_test_host("lan.test", &[ip("192.168.0.10")])
        .with_test_host("v6.test", &[ip("fd12::1")])
        .with_test_host("mapped.test", &[ip("::ffff:127.0.0.1")])
        // One public and one private answer: refused, not "try the public one".
        .with_test_host("mixed.test", &[ip("93.184.216.34"), IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    for (name, bad) in [
        ("rebind.test", "127.0.0.1"),
        ("metadata.test", "169.254.169.254"),
        ("lan.test", "192.168.0.10"),
        ("v6.test", "fd12::1"),
        ("mapped.test", "127.0.0.1"),
        ("mixed.test", "127.0.0.1"),
    ] {
        let u = format!("https://{name}:{port}/c.json");
        assert_eq!(fetch(&p, &url(&u)).await.unwrap_err(), FetchError::PrivateAddress(ip(bad)), "{u}");
    }
    assert_eq!(canary.count(), 0, "nothing private was ever contacted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirects_are_never_followed() {
    let host = FakeHost::start().await;
    let canary = Canary::start().await;
    let doc = web_client_doc(&host, "/real.json").to_string();
    host.serve("/real.json", Reply::json(doc));
    let targets = [
        "https://169.254.169.254/latest/meta-data/iam/security-credentials/".to_string(),
        format!("https://127.0.0.1:{}/", canary.addr.port()),
        "https://10.0.0.1/c.json".to_string(),
        "https://[::1]/c.json".to_string(),
        // Even to an address the policy may reach, on the same host.
        host.url("/real.json"),
    ];
    for (i, status) in [301u16, 302, 303, 307, 308].into_iter().enumerate() {
        let path = format!("/moved{i}.json");
        host.serve(&path, Reply::redirect(status, &targets[i]));
        assert_eq!(fetch(&host.policy(), &url(&host.url(&path))).await.unwrap_err(), FetchError::Redirect(status));
    }
    assert_eq!(canary.count(), 0);
    assert_eq!(host.hits("/real.json"), 0, "a redirect to an allowed address is still not followed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_documents_are_refused() {
    let host = FakeHost::start().await;
    let at_cap = format!("{{\"pad\":\"{}\"}}", "x".repeat(MAX_DOCUMENT_BYTES - 10));
    assert_eq!(at_cap.len(), MAX_DOCUMENT_BYTES);
    let over = format!("{{\"pad\":\"{}\"}}", "x".repeat(MAX_DOCUMENT_BYTES));
    let huge = vec![b' '; 4 * 1024 * 1024];

    host.serve("/ok.json", Reply::json(at_cap.clone()));
    host.serve("/ok-chunked.json", Reply { chunked: true, ..Reply::json(at_cap) });
    host.serve("/big.json", Reply::json(over.clone()));
    host.serve("/big-chunked.json", Reply { chunked: true, ..Reply::json(over) });
    host.serve("/huge-chunked.json", Reply { chunked: true, ..Reply::json(huge) });
    // Says it is small; the body is cut by the length it gave, never read past.
    host.serve("/lying.json", Reply::json("{}".to_string() + &" ".repeat(100_000)).header("Content-Length", "2"));

    let p = host.policy();
    assert_eq!(fetch(&p, &url(&host.url("/ok.json"))).await.unwrap().body.len(), MAX_DOCUMENT_BYTES);
    assert_eq!(fetch(&p, &url(&host.url("/ok-chunked.json"))).await.unwrap().body.len(), MAX_DOCUMENT_BYTES);
    assert_eq!(fetch(&p, &url(&host.url("/big.json"))).await.unwrap_err(), FetchError::TooLarge);
    assert_eq!(fetch(&p, &url(&host.url("/big-chunked.json"))).await.unwrap_err(), FetchError::TooLarge);
    let t = Instant::now();
    assert_eq!(fetch(&p, &url(&host.url("/huge-chunked.json"))).await.unwrap_err(), FetchError::TooLarge);
    assert!(t.elapsed() < Duration::from_secs(4), "stopped reading at the cap");
    match fetch(&p, &url(&host.url("/lying.json"))).await {
        Ok(f) => assert!(f.body.len() <= MAX_DOCUMENT_BYTES),
        Err(e) => assert!(matches!(e, FetchError::Http(_) | FetchError::TooLarge), "{e:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_type_time_and_tls_are_checked() {
    let host = FakeHost::start().await;
    host.serve("/html", Reply::json("<html></html>").header("Content-Type", "text/html"));
    host.serve("/none", Reply { headers: Vec::new(), ..Reply::json("{}") });
    host.serve("/jsonish", Reply::json("{}").header("Content-Type", "application/vnd.example+json; charset=utf-8"));
    host.serve("/stall", Reply { stall: true, ..Reply::json("{}") });
    let p = host.policy();
    assert_eq!(fetch(&p, &url(&host.url("/missing"))).await.unwrap_err(), FetchError::Status(404));
    assert_eq!(fetch(&p, &url(&host.url("/html"))).await.unwrap_err(), FetchError::ContentType("text/html".into()));
    assert_eq!(
        fetch(&p, &url(&host.url("/none"))).await.unwrap_err(),
        FetchError::ContentType("no content type".into())
    );
    assert!(fetch(&p, &url(&host.url("/jsonish"))).await.is_ok());

    let mut quick = host.policy();
    quick.timeout = Duration::from_millis(400);
    let t = Instant::now();
    assert_eq!(fetch(&quick, &url(&host.url("/stall"))).await.unwrap_err(), FetchError::Timeout);
    assert!(t.elapsed() < Duration::from_secs(3));

    // A certificate from a root the policy does not trust is refused: the
    // override adds one root, it never turns checking off.
    let stranger = test_tls(&[HOST, "127.0.0.1"]);
    let wrong_root = teambrew_core::features::oauth::FetchPolicy::with_test_override(host.addr, stranger.root_der)
        .with_test_host(HOST, &[IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    assert!(matches!(fetch(&wrong_root, &url(&host.url("/jsonish"))).await.unwrap_err(), FetchError::Tls(_)));
    // And a name the certificate does not carry.
    let wrong_name = host.policy().with_test_host("other.test", &[IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let u = format!("https://other.test:{}/jsonish", host.addr.port());
    assert!(matches!(fetch(&wrong_name, &url(&u)).await.unwrap_err(), FetchError::Tls(_)));
}
