//! `teambrew setup-link`'s checks (plan, 9.2 step 6): does the public name
//! resolve, does an HTTPS request to the public address succeed, and what
//! kind of certificate answers. It cannot tell from inside whether ports 80
//! and 443 are open to the internet, and does not claim to.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Certificate {
    /// Trusted by browsers everywhere (Let's Encrypt through Caddy, certbot).
    PubliclyTrusted,
    /// Caddy's own CA: every device must trust Caddy's root.
    CaddyInternal,
    /// Some other certificate browsers will warn about.
    NotPubliclyTrusted,
    /// No certificate: plain http.
    PlainHttp,
}

impl Certificate {
    pub fn describe(&self) -> &'static str {
        match self {
            Certificate::PubliclyTrusted => "publicly trusted",
            Certificate::CaddyInternal => {
                "from Caddy's internal CA (not publicly trusted: each device must trust Caddy's root)"
            }
            Certificate::NotPubliclyTrusted => "not publicly trusted (browsers will warn)",
            Certificate::PlainHttp => "none: plain http",
        }
    }
}

#[derive(Debug, serde::Serialize)]
pub struct Report {
    pub host: String,
    pub addresses: Result<Vec<IpAddr>, String>,
    pub reached: Result<Certificate, String>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.addresses.is_ok() && self.reached.is_ok()
    }
}

pub const HINT: &str = "If the link doesn't open: run `docker compose ps` and `docker compose logs caddy` \
    (or your proxy's logs). Most failures are DNS not yet pointing at this server, or port 80 or 443 blocked. \
    This check can't tell from inside whether ports 80 and 443 are open to the internet.";

pub fn check(public_url: &str) -> Report {
    let Ok(u) = url::Url::parse(public_url) else {
        return Report {
            host: public_url.into(),
            addresses: Err("not a URL".into()),
            reached: Err("not a URL".into()),
        };
    };
    let host = u.host_str().unwrap_or("").trim_start_matches('[').trim_end_matches(']').to_string();
    let port = u.port_or_known_default().unwrap_or(443);
    let addresses = (host.as_str(), port)
        .to_socket_addrs()
        .map(|it| it.map(|a| a.ip()).collect::<Vec<_>>())
        .map_err(|e| format!("{host} does not resolve: {e}"))
        .and_then(|v| if v.is_empty() { Err(format!("{host} has no address")) } else { Ok(v) });
    let reached = match &addresses {
        Err(e) => Err(e.clone()),
        Ok(addrs) => {
            let addr = SocketAddr::new(addrs[0], port);
            if u.scheme() == "http" {
                http_get(addr, &u).map(|_| Certificate::PlainHttp)
            } else {
                https_kind(addr, &host, &u)
            }
        }
    };
    Report { host, addresses, reached }
}

fn request(u: &url::Url) -> String {
    let authority = match u.port() {
        Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
        None => u.host_str().unwrap_or("").to_string(),
    };
    format!(
        "GET /healthz HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nUser-Agent: teambrew-setup-link\r\n\r\n"
    )
}

fn status_ok(buf: &[u8]) -> Result<(), String> {
    let text = String::from_utf8_lossy(buf);
    let line = text.lines().next().unwrap_or("").to_string();
    if line.starts_with("HTTP/1.1 200") || line.starts_with("HTTP/1.0 200") {
        Ok(())
    } else {
        Err(format!("it answered {line:?}, not Teambrew's health check"))
    }
}

fn http_get(addr: SocketAddr, u: &url::Url) -> Result<(), String> {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|e| format!("could not connect to {addr}: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    s.write_all(request(u).as_bytes()).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    let _ = s.take(4096).read_to_end(&mut buf);
    status_ok(&buf)
}

#[allow(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn tls_get(addr: SocketAddr, host: &str, u: &url::Url, config: rustls::ClientConfig) -> Result<(), std::io::Error> {
    let name = ServerName::try_from(host.to_string()).map_err(|e| std::io::Error::other(e.to_string()))?;
    let conn = rustls::ClientConnection::new(Arc::new(config), name).map_err(std::io::Error::other)?;
    let sock = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    sock.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut tls = rustls::StreamOwned::new(conn, sock);
    tls.write_all(request(u).as_bytes())?;
    let mut buf = Vec::new();
    let _ = (&mut tls).take(4096).read_to_end(&mut buf);
    status_ok(&buf).map_err(std::io::Error::other)
}

fn https_kind(addr: SocketAddr, host: &str, u: &url::Url) -> Result<Certificate, String> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.into() };
    let config = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    match tls_get(addr, host, u, config) {
        Ok(()) => return Ok(Certificate::PubliclyTrusted),
        Err(e) => {
            let cert_problem = e
                .get_ref()
                .and_then(|i| i.downcast_ref::<rustls::Error>())
                .is_some_and(|r| matches!(r, rustls::Error::InvalidCertificate(_)));
            if !cert_problem {
                return Err(format!("no HTTPS answer from {addr}: {e}"));
            }
        }
    }
    // The certificate is not publicly trusted: look at who issued it.
    let seen = Arc::new(Mutex::new(Vec::new()));
    let config = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Collect { seen: seen.clone(), provider: provider() }))
        .with_no_client_auth();
    tls_get(addr, host, u, config).map_err(|e| format!("no HTTPS answer from {addr}: {e}"))?;
    let chain = seen.lock().map(|v| v.clone()).unwrap_or_default();
    let caddy = chain.iter().any(|der| der.windows(21).any(|w| w == b"Caddy Local Authority"));
    Ok(if caddy { Certificate::CaddyInternal } else { Certificate::NotPubliclyTrusted })
}

/// Accepts any certificate, keeping the chain to look at. Used only to name
/// an untrusted certificate's issuer, never to send anything secret.
#[derive(Debug)]
struct Collect {
    seen: Arc<Mutex<Vec<Vec<u8>>>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for Collect {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Ok(mut v) = self.seen.lock() {
            v.push(end_entity.as_ref().to_vec());
            v.extend(intermediates.iter().map(|c| c.as_ref().to_vec()));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}
