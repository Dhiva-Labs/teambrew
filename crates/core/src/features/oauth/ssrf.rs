//! The guarded fetcher for client metadata documents (CIMD, section 6.5:
//! server-side request forgery). A client id is a URL anyone can type, and
//! the server fetches it, so the fetch must never reach this machine, the
//! private network, or a cloud metadata address:
//!
//! - https only, through [`super::url::check_client_id`]'s strict reader
//! - the name is resolved once; every address it resolves to must be public
//!   ([`is_public_ip`]), and the connection goes to exactly those checked
//!   addresses, never resolved again (no DNS-rebinding window)
//! - TLS with the web's public roots (webpki-roots) and SNI set to the name
//! - one GET, with no cookies or credentials and `Connection: close`
//! - no redirects: any 3xx is refused
//! - status 200 and a JSON media type only
//! - the body is capped while it streams (Content-Length is not trusted),
//!   and the whole fetch, DNS included, has one deadline
//!
//! The only way past the address check is the test override, which exists
//! only in builds with the `oauth-test-override` feature (the core's own
//! tests) and allows one exact loopback socket address. The same feature
//! lets a test answer a name from a fixed list instead of DNS; those
//! answers still go through the address check.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper::header;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;

use super::url::{Host, WebUrl};

/// The largest client metadata document read (CIMD recommends 5 KB).
pub const MAX_DOCUMENT_BYTES: usize = 5 * 1024;
/// The whole fetch, from resolving the name to the last byte.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
/// A document is kept at most this long, whatever its Cache-Control says.
pub const MAX_CACHE: Duration = Duration::from_secs(3600);
/// How long a document is kept when it says nothing.
pub const DEFAULT_CACHE: Duration = Duration::from_secs(300);

/// Is this an address the fetcher may connect to? Only global unicast:
/// never unspecified, loopback, private (RFC 1918), shared (CGNAT),
/// link-local (cloud metadata lives there), documentation, benchmarking,
/// multicast or reserved space. For IPv6, only 2000::/3, minus Teredo and
/// the other IETF blocks, 6to4 and documentation; IPv4-mapped addresses are
/// judged as the IPv4 address inside them, and NAT64, unique-local and
/// link-local are refused.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match canonical(ip) {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

/// An IPv4-mapped IPv6 address (::ffff:a.b.c.d) as the IPv4 address it is.
pub fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    }
}

fn in_v4(ip: Ipv4Addr, net: [u8; 4], bits: u32) -> bool {
    let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
    (u32::from(ip) & mask) == (u32::from(Ipv4Addr::from(net)) & mask)
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    const BLOCKED: &[([u8; 4], u32)] = &[
        ([0, 0, 0, 0], 8),       // "this network"
        ([10, 0, 0, 0], 8),      // private
        ([100, 64, 0, 0], 10),   // shared address space (CGNAT)
        ([127, 0, 0, 0], 8),     // loopback
        ([169, 254, 0, 0], 16),  // link-local, cloud metadata (169.254.169.254)
        ([172, 16, 0, 0], 12),   // private
        ([192, 0, 0, 0], 24),    // IETF protocol assignments
        ([192, 0, 2, 0], 24),    // documentation
        ([192, 88, 99, 0], 24),  // 6to4 relay anycast (deprecated)
        ([192, 168, 0, 0], 16),  // private
        ([198, 18, 0, 0], 15),   // benchmarking
        ([198, 51, 100, 0], 24), // documentation
        ([203, 0, 113, 0], 24),  // documentation
        ([224, 0, 0, 0], 4),     // multicast
        ([240, 0, 0, 0], 4),     // reserved, and the broadcast address
    ];
    !BLOCKED.iter().any(|(net, bits)| in_v4(ip, *net, *bits))
}

fn in_v6(ip: Ipv6Addr, net: [u16; 8], bits: u32) -> bool {
    let mask = if bits == 0 { 0 } else { u128::MAX << (128 - bits) };
    (u128::from(ip) & mask) == (u128::from(Ipv6Addr::from(net)) & mask)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    // Global unicast only (2000::/3); everything outside it (loopback,
    // unspecified, NAT64 64:ff9b::/96, discard, unique-local fc00::/7,
    // link-local fe80::/10, multicast) is refused by this first test.
    if !in_v6(ip, [0x2000, 0, 0, 0, 0, 0, 0, 0], 3) {
        return false;
    }
    const BLOCKED: &[([u16; 8], u32)] = &[
        ([0x2001, 0, 0, 0, 0, 0, 0, 0], 23),      // IETF protocol assignments, Teredo
        ([0x2001, 0x0db8, 0, 0, 0, 0, 0, 0], 32), // documentation
        ([0x2002, 0, 0, 0, 0, 0, 0, 0], 16),      // 6to4: could wrap any IPv4 address
        ([0x3fff, 0, 0, 0, 0, 0, 0, 0], 20),      // documentation
    ];
    !BLOCKED.iter().any(|(net, bits)| in_v6(ip, *net, *bits))
}

/// Host names that only ever mean this machine or a private network.
/// Checked before resolving (the resolved addresses are checked anyway).
pub fn is_private_name(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    !h.contains('.')
        || h == "localhost"
        || [".localhost", ".local", ".internal", ".lan", ".home.arpa", ".intranet", ".corp", ".private"]
            .iter()
            .any(|s| h.ends_with(s))
}

/// Why a fetch was refused or failed. The text goes to the server's log;
/// the consent error page shows it only for an HTTP answer (status,
/// redirect, media type, size) and one plain sentence for the rest
/// (`engine::fetch_error_text`), so the page cannot map the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    NotHttps,
    PrivateName(String),
    PrivateAddress(IpAddr),
    Dns(String),
    Connect(String),
    Tls(String),
    Http(String),
    Redirect(u16),
    Status(u16),
    ContentType(String),
    TooLarge,
    Timeout,
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchError::NotHttps => f.write_str("the address is not https"),
            FetchError::PrivateName(h) => write!(f, "{h} is a private or local name"),
            FetchError::PrivateAddress(ip) => write!(f, "the address {ip} is not a public address"),
            FetchError::Dns(e) => write!(f, "the name could not be resolved ({e})"),
            FetchError::Connect(e) => write!(f, "could not connect ({e})"),
            FetchError::Tls(e) => write!(f, "the secure connection failed ({e})"),
            FetchError::Http(e) => write!(f, "the answer was not valid HTTP ({e})"),
            FetchError::Redirect(s) => write!(f, "it answered with a redirect ({s}); redirects are not followed"),
            FetchError::Status(s) => write!(f, "it answered with status {s}"),
            FetchError::ContentType(t) => write!(f, "it answered with {t}, not JSON"),
            FetchError::TooLarge => write!(f, "the document is larger than {MAX_DOCUMENT_BYTES} bytes"),
            FetchError::Timeout => write!(f, "it took longer than {} seconds", FETCH_TIMEOUT.as_secs()),
        }
    }
}

/// A fetched document, and how long it may be kept.
#[derive(Debug, Clone)]
pub struct Fetched {
    pub body: Vec<u8>,
    /// None when it must not be cached.
    pub cache_for: Option<Duration>,
}

/// How the fetcher behaves. [`FetchPolicy::strict`] is the only policy a
/// shipped build can make.
#[derive(Clone)]
pub struct FetchPolicy {
    pub max_bytes: usize,
    pub timeout: Duration,
    tls: Arc<rustls::ClientConfig>,
    /// Test builds only: the one loopback socket address allowed.
    allow_exact: Option<SocketAddr>,
    /// Test builds only: names answered from this list instead of DNS, so
    /// a test can make a public-looking name resolve to any address. The
    /// answers still go through the address check.
    test_hosts: Option<Arc<HashMap<String, Vec<IpAddr>>>>,
}

impl fmt::Debug for FetchPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FetchPolicy")
            .field("max_bytes", &self.max_bytes)
            .field("timeout", &self.timeout)
            .field("test_override", &self.allow_exact)
            .field("test_hosts", &self.test_hosts)
            .finish()
    }
}

fn tls_config(extra_root: Option<rustls::pki_types::CertificateDer<'static>>) -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(der) = extra_root {
        roots.add(der).expect("the test root certificate is valid");
    }
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("ring supports the default TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Arc::new(cfg)
}

impl Default for FetchPolicy {
    fn default() -> Self {
        FetchPolicy::strict()
    }
}

impl FetchPolicy {
    /// Public addresses only, the web's roots, 5 KB, 5 seconds.
    pub fn strict() -> FetchPolicy {
        FetchPolicy {
            max_bytes: MAX_DOCUMENT_BYTES,
            timeout: FETCH_TIMEOUT,
            tls: tls_config(None),
            allow_exact: None,
            test_hosts: None,
        }
    }

    /// TESTS ONLY (the `oauth-test-override` feature, which only the core's
    /// dev-dependency on itself turns on). Lets the fetcher reach exactly
    /// `addr`, which must be a loopback address, and trust `root_der` as one
    /// more root, so a fake client host on 127.0.0.1 can serve a metadata
    /// document over real TLS. Every other address stays refused.
    #[cfg(feature = "oauth-test-override")]
    pub fn with_test_override(addr: SocketAddr, root_der: Vec<u8>) -> FetchPolicy {
        assert!(addr.ip().is_loopback(), "the test override allows a loopback address only");
        FetchPolicy {
            max_bytes: MAX_DOCUMENT_BYTES,
            timeout: FETCH_TIMEOUT,
            tls: tls_config(Some(rustls::pki_types::CertificateDer::from(root_der))),
            allow_exact: Some(addr),
            test_hosts: None,
        }
    }

    /// TESTS ONLY (the `oauth-test-override` feature). Answers `name` with
    /// `ips` instead of asking DNS. It opens nothing by itself: the answers
    /// pass the same address check as real ones, so a name mapped to a
    /// private address is refused, and one mapped to 127.0.0.1 reaches only
    /// the socket address [`FetchPolicy::with_test_override`] allowed.
    #[cfg(feature = "oauth-test-override")]
    pub fn with_test_host(mut self, name: &str, ips: &[IpAddr]) -> FetchPolicy {
        let mut hosts = self.test_hosts.as_deref().cloned().unwrap_or_default();
        hosts.insert(name.to_ascii_lowercase(), ips.to_vec());
        self.test_hosts = Some(Arc::new(hosts));
        self
    }

    fn allowed(&self, addr: SocketAddr) -> bool {
        is_public_ip(addr.ip()) || self.allow_exact == Some(addr)
    }
}

/// Fetches `url` under `policy`.
pub async fn fetch(policy: &FetchPolicy, url: &WebUrl) -> Result<Fetched, FetchError> {
    match tokio::time::timeout(policy.timeout, fetch_inner(policy, url)).await {
        Ok(r) => r,
        Err(_) => Err(FetchError::Timeout),
    }
}

/// Aborts the connection task when the fetch ends, early or not.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn fetch_inner(policy: &FetchPolicy, url: &WebUrl) -> Result<Fetched, FetchError> {
    if !url.is_https() {
        return Err(FetchError::NotHttps);
    }
    let port = url.effective_port();
    let resolved: Vec<SocketAddr> = match url.host() {
        Host::V4(ip) => vec![SocketAddr::new(IpAddr::V4(*ip), port)],
        Host::V6(ip) => vec![SocketAddr::new(IpAddr::V6(*ip), port)],
        Host::Domain(d) => {
            if is_private_name(d) {
                return Err(FetchError::PrivateName(d.clone()));
            }
            match policy.test_hosts.as_ref().and_then(|h| h.get(d)) {
                Some(ips) => ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect(),
                None => tokio::net::lookup_host((d.as_str(), port))
                    .await
                    .map_err(|e| FetchError::Dns(e.kind().to_string()))?
                    .collect(),
            }
        }
    };
    if resolved.is_empty() {
        return Err(FetchError::Dns("no addresses".into()));
    }
    // Every address must pass, not just one: a name that resolves to a
    // public and a private address is refused.
    let mut checked = Vec::with_capacity(resolved.len());
    for a in resolved {
        let a = SocketAddr::new(canonical(a.ip()), a.port());
        if !policy.allowed(a) {
            return Err(FetchError::PrivateAddress(a.ip()));
        }
        checked.push(a);
    }
    let mut tcp = None;
    let mut last = String::new();
    for a in &checked {
        match TcpStream::connect(a).await {
            Ok(s) => {
                // The socket is connected to a checked address; make sure.
                match s.peer_addr() {
                    Ok(p) if SocketAddr::new(canonical(p.ip()), p.port()) == *a => {
                        tcp = Some(s);
                        break;
                    }
                    _ => last = "the connection went somewhere else".into(),
                }
            }
            Err(e) => last = e.kind().to_string(),
        }
    }
    let tcp = tcp.ok_or(FetchError::Connect(last))?;
    let _ = tcp.set_nodelay(true);
    let server_name = match url.host() {
        Host::Domain(d) => ServerName::try_from(d.clone()).map_err(|e| FetchError::Tls(e.to_string()))?,
        Host::V4(ip) => ServerName::IpAddress(IpAddr::V4(*ip).into()),
        Host::V6(ip) => ServerName::IpAddress(IpAddr::V6(*ip).into()),
    };
    let tls = tokio_rustls::TlsConnector::from(policy.tls.clone())
        .connect(server_name, tcp)
        .await
        .map_err(|e| FetchError::Tls(e.to_string()))?;
    let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
        .max_buf_size(16 * 1024)
        .handshake::<_, Empty<Bytes>>(TokioIo::new(tls))
        .await
        .map_err(|e| FetchError::Http(e.to_string()))?;
    let _conn = AbortOnDrop(tokio::spawn(async move {
        let _ = conn.await;
    }));
    let host_header = match url.port() {
        Some(p) if p != 443 => format!("{}:{p}", url.host_text()),
        _ => url.host_text(),
    };
    let req = hyper::Request::get(url.request_target())
        .header(header::HOST, host_header)
        .header(header::ACCEPT, "application/json")
        .header(header::USER_AGENT, "Teambrew-OAuth/1")
        .header(header::CONNECTION, "close")
        .body(Empty::<Bytes>::new())
        .map_err(|e| FetchError::Http(e.to_string()))?;
    let resp = sender.send_request(req).await.map_err(|e| FetchError::Http(e.to_string()))?;
    let status = resp.status().as_u16();
    if (300..400).contains(&status) {
        return Err(FetchError::Redirect(status));
    }
    if status != 200 {
        return Err(FetchError::Status(status));
    }
    let ctype =
        resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
    let media = ctype.split(';').next().unwrap_or("").trim().to_string();
    if !(media == "application/json" || (media.starts_with("application/") && media.ends_with("+json"))) {
        return Err(FetchError::ContentType(if media.is_empty() { "no content type".into() } else { media }));
    }
    if let Some(len) =
        resp.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok())
        && len > policy.max_bytes as u64
    {
        return Err(FetchError::TooLarge);
    }
    let cache_for = cache_lifetime(resp.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()));
    let mut body = resp.into_body();
    let mut out = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|e| FetchError::Http(e.to_string()))?;
        if let Ok(data) = frame.into_data() {
            if out.len() + data.len() > policy.max_bytes {
                return Err(FetchError::TooLarge);
            }
            out.extend_from_slice(&data);
        }
    }
    Ok(Fetched { body: out, cache_for })
}

/// How long a document may be kept, from its Cache-Control (RFC 9111),
/// bounded by [`MAX_CACHE`]. no-store, no-cache, private and max-age=0 mean
/// not at all; nothing said means [`DEFAULT_CACHE`].
pub fn cache_lifetime(cache_control: Option<&str>) -> Option<Duration> {
    let Some(cc) = cache_control else {
        return Some(DEFAULT_CACHE);
    };
    let mut max_age = None;
    for d in cc.split(',').map(|d| d.trim().to_ascii_lowercase()) {
        if d == "no-store" || d == "no-cache" || d == "private" {
            return None;
        }
        if let Some(v) = d.strip_prefix("max-age=") {
            max_age = Some(v.trim_matches('"').parse::<u64>().unwrap_or(0));
        }
    }
    match max_age {
        Some(0) => None,
        Some(s) => Some(Duration::from_secs(s).min(MAX_CACHE)),
        None => Some(DEFAULT_CACHE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn private_and_special_addresses_are_refused() {
        for s in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "127.255.255.254",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.8",
            "192.0.2.1",
            "192.88.99.1",
            "192.168.1.20",
            "198.18.0.1",
            "198.51.100.7",
            "203.0.113.9",
            "224.0.0.1",
            "239.255.255.250",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.1.2.3",
            "::ffff:169.254.169.254",
            "::127.0.0.1",
            "64:ff9b::a00:1",
            "64:ff9b:1::1",
            "100::1",
            "2001::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
            "2001:db8::1",
            "2002:7f00:1::1",
            "3fff::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
        ] {
            assert!(!is_public_ip(ip(s)), "{s} must be refused");
        }
    }

    #[test]
    fn public_addresses_pass() {
        for s in [
            "1.1.1.1",
            "8.8.8.8",
            "160.79.104.10",
            "172.32.0.1",
            "100.128.0.1",
            "2606:4700::1111",
            "2a00:1450:4009:81a::200e",
            "::ffff:1.1.1.1",
        ] {
            assert!(is_public_ip(ip(s)), "{s} is public");
        }
    }

    #[test]
    fn private_names() {
        for h in ["localhost", "foo.localhost", "printer.local", "db.internal", "nas.lan", "x.home.arpa", "intranet"] {
            assert!(is_private_name(h), "{h}");
        }
        assert!(!is_private_name("claude.ai"));
    }

    #[test]
    fn cache_lifetimes() {
        assert_eq!(cache_lifetime(None), Some(DEFAULT_CACHE));
        assert_eq!(cache_lifetime(Some("public, max-age=60")), Some(Duration::from_secs(60)));
        assert_eq!(cache_lifetime(Some("max-age=999999")), Some(MAX_CACHE));
        assert_eq!(cache_lifetime(Some("no-store")), None);
        assert_eq!(cache_lifetime(Some("max-age=0")), None);
        assert_eq!(cache_lifetime(Some("private, max-age=60")), None);
    }

    #[tokio::test]
    async fn refuses_before_connecting() {
        let p = FetchPolicy::strict();
        for (u, want) in [
            ("https://10.0.0.1/client.json", FetchError::PrivateAddress(ip("10.0.0.1"))),
            ("https://169.254.169.254/latest/meta-data", FetchError::PrivateAddress(ip("169.254.169.254"))),
            ("https://[::1]/client.json", FetchError::PrivateAddress(ip("::1"))),
            ("https://[::ffff:127.0.0.1]/client.json", FetchError::PrivateAddress(ip("127.0.0.1"))),
            ("https://localhost/client.json", FetchError::PrivateName("localhost".into())),
            ("http://1.1.1.1/client.json", FetchError::NotHttps),
        ] {
            let url = WebUrl::parse(u).unwrap();
            assert_eq!(fetch(&p, &url).await.unwrap_err(), want, "{u}");
        }
    }
}
