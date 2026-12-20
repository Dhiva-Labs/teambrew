//! A small pinned HTTPS client for the LAN: fetch a host's signed hello
//! (duplicate-host detection, "Reach <team> at a new address…", joining)
//! and probe which CA a typed address presents. HTTP/1.1, one request per
//! connection, no redirects.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use super::identity::{HelloCheck, InstanceAnswer, VerifiedHello, b64, new_nonce, verify_hello};
use super::pin::{CaPin, PinnedVerifier, ProbeVerifier, spki_sha256};
use crate::error::{Error, Result, invalid};

pub const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BODY: usize = 256 * 1024;

fn server_name(host: &str) -> Result<ServerName<'static>> {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    ServerName::try_from(h.to_string()).map_err(|_| invalid(format!("not a host name or address: {host}")))
}

fn host_header(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

/// GET `path` over TLS with `config`; returns (status, body).
pub async fn get(
    addr: SocketAddr,
    host: &str,
    path: &str,
    config: Arc<rustls::ClientConfig>,
) -> Result<(u16, Vec<u8>)> {
    let fut = async {
        let tcp = TcpStream::connect(addr).await?;
        let mut tls = TlsConnector::from(config).connect(server_name(host)?, tcp).await?;
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
            host_header(host, addr.port())
        );
        tls.write_all(req.as_bytes()).await?;
        let mut buf = Vec::new();
        (&mut tls).take(MAX_BODY as u64 + 16 * 1024).read_to_end(&mut buf).await?;
        parse_response(&buf)
    };
    tokio::time::timeout(TIMEOUT, fut).await.map_err(|_| Error::Refused(format!("{addr} did not answer in time")))?
}

/// POST a JSON `body` to `path` over TLS with `config`; returns (status, body).
pub async fn post_json(
    addr: SocketAddr,
    host: &str,
    path: &str,
    body: &serde_json::Value,
    config: Arc<rustls::ClientConfig>,
) -> Result<(u16, Vec<u8>)> {
    let payload = body.to_string();
    let fut = async {
        let tcp = TcpStream::connect(addr).await?;
        let mut tls = TlsConnector::from(config).connect(server_name(host)?, tcp).await?;
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            host_header(host, addr.port()),
            payload.len()
        );
        tls.write_all(req.as_bytes()).await?;
        let mut buf = Vec::new();
        (&mut tls).take(MAX_BODY as u64 + 16 * 1024).read_to_end(&mut buf).await?;
        parse_response(&buf)
    };
    tokio::time::timeout(TIMEOUT, fut).await.map_err(|_| Error::Refused(format!("{addr} did not answer in time")))?
}

/// A client config pinned to `pin` (and nothing else).
pub fn pinned_config(pin: CaPin) -> Arc<rustls::ClientConfig> {
    Arc::new(Arc::new(PinnedVerifier::new(pin)).client_config())
}

/// Splits an HTTP/1.1 response into status and body (content-length,
/// chunked, or to the end).
pub fn parse_response(buf: &[u8]) -> Result<(u16, Vec<u8>)> {
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| invalid("no HTTP header"))?;
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| invalid("bad HTTP header"))?;
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| invalid("bad HTTP status line"))?;
    let mut len = None;
    let mut chunked = false;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            if k == "content-length" {
                len = v.trim().parse::<usize>().ok();
            } else if k == "transfer-encoding" && v.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
        }
    }
    let body = &buf[end + 4..];
    let body = if chunked {
        let mut out = Vec::new();
        let mut rest = body;
        loop {
            let nl = rest.windows(2).position(|w| w == b"\r\n").ok_or_else(|| invalid("bad chunk"))?;
            let size = usize::from_str_radix(
                std::str::from_utf8(&rest[..nl]).unwrap_or("").split(';').next().unwrap_or("").trim(),
                16,
            )
            .map_err(|_| invalid("bad chunk size"))?;
            rest = &rest[nl + 2..];
            if size == 0 {
                break;
            }
            // The size comes from the peer: a value near usize::MAX must be
            // an error, not an overflow.
            if size.checked_add(2).is_none_or(|need| rest.len() < need) {
                return Err(invalid("short chunk"));
            }
            out.extend_from_slice(&rest[..size]);
            rest = &rest[size + 2..];
        }
        out
    } else if let Some(n) = len {
        body.get(..n).ok_or_else(|| invalid("short body"))?.to_vec()
    } else {
        body.to_vec()
    };
    if body.len() > MAX_BODY {
        return Err(invalid("answer too large"));
    }
    Ok((status, body))
}

/// Fetches `GET /api/instance` with a fresh nonce over a connection pinned
/// to `pin`, and checks the hello: signature, nonce, and that the signed
/// leaf key is the leaf this connection saw. `expected_key` is the stored
/// instance key, when the device has one.
pub async fn fetch_hello(
    addr: SocketAddr,
    host: &str,
    pin: CaPin,
    expected_key: Option<&[u8; 32]>,
    expected_instance_id: Option<&str>,
) -> Result<(InstanceAnswer, VerifiedHello)> {
    let verifier = Arc::new(PinnedVerifier::new(pin));
    let config = Arc::new(verifier.clone().client_config());
    let nonce = new_nonce();
    let (status, body) = get(addr, host, &format!("/api/instance?nonce={}", b64(&nonce)), config).await?;
    if status != 200 {
        return Err(Error::Refused(format!("{addr} answered {status} for its hello")));
    }
    let answer: InstanceAnswer = serde_json::from_slice(&body)?;
    let leaf = verifier.last_leaf().ok_or_else(|| Error::Refused("no certificate seen".into()))?;
    let seen = spki_sha256(&leaf)?;
    let check = HelloCheck {
        nonce: Some(&nonce),
        connected_url: None,
        seen_leaf_sha256: Some(&seen),
        expected_key,
        expected_instance_id,
    };
    let v = verify_hello(&answer.hello, &check).map_err(|e| Error::Refused(format!("hello from {addr}: {e}")))?;
    Ok((answer, v))
}

/// Fetches a hello without checking it (the duplicate-host check verifies
/// it against the host's own key instead). Still pinned to `pin`.
pub async fn fetch_hello_unchecked(addr: SocketAddr, host: &str, pin: CaPin) -> Result<InstanceAnswer> {
    let verifier = Arc::new(PinnedVerifier::new(pin));
    let (status, body) =
        get(addr, host, &format!("/api/instance?nonce={}", b64(&new_nonce())), Arc::new(verifier.client_config()))
            .await?;
    if status != 200 {
        return Err(Error::Refused(format!("{addr} answered {status} for its hello")));
    }
    Ok(serde_json::from_slice(&body)?)
}

/// For a typed address: which root CA does it present? The app shows
/// `pin.display()` for the person to compare with the host's Sharing panel
/// or `crewline tls show-ca`, and pins only after they confirm. A host that
/// sends no root (only an intermediate) is refused.
pub async fn probe_ca(addr: SocketAddr, host: &str) -> Result<CaPin> {
    let probe = Arc::new(ProbeVerifier::default());
    let config = Arc::new(probe.clone().client_config());
    let fut = async {
        let tcp = TcpStream::connect(addr).await?;
        let mut tls = TlsConnector::from(config).connect(server_name(host)?, tcp).await?;
        let _ = tls.shutdown().await;
        Ok::<_, Error>(())
    };
    let r = tokio::time::timeout(TIMEOUT, fut)
        .await
        .map_err(|_| Error::Refused(format!("{addr} did not answer in time")))?;
    match (probe.found(), r) {
        (Some((pin, _)), _) => Ok(pin),
        (None, _) if probe.intermediate_only() => Err(Error::Refused(format!(
            "{addr} sends an intermediate certificate but not its root CA, so there is no root fingerprint to \
             compare. Pinning the intermediate would stop working when it renews."
        ))),
        (None, Err(e)) => Err(e),
        (None, Ok(())) => Err(Error::Refused("the host presented no usable CA".into())),
    }
}
