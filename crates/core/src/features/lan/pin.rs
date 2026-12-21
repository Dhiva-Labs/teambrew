//! The CA pin (D16, 2.7): what a joiner keeps for a team on the local
//! network, and the rustls verifier that checks a server against it.
//!
//! The pin is the SHA-256 of the CA certificate's whole SubjectPublicKeyInfo
//! (the DER SEQUENCE, as `openssl pkey -pubin -outform der` writes it). The
//! invite link carries all 32 bytes (base64url); people compare the first
//! 80 bits, shown as four groups of four base32 characters; mDNS adverts
//! carry the first 16 hex digits.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use data_encoding::{BASE32_NOPAD, BASE64URL_NOPAD, HEXLOWER};
use ring::digest;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};

use crate::error::{Error, Result, invalid};

/// The crypto provider every LAN TLS object uses (the listener and every
/// pinned client), passed explicitly so nothing depends on a process-wide
/// default: aws-lc-rs, with the hybrid post-quantum key exchange
/// X25519MLKEM768 offered first and plain X25519 (then P-256, P-384) kept
/// for peers without it. docs/SECURITY-PQ.md says what this does and does
/// not protect.
pub fn provider() -> Arc<CryptoProvider> {
    use rustls::crypto::aws_lc_rs::{self as aws, kx_group};
    let mut p = aws::default_provider();
    p.kx_groups = vec![kx_group::X25519MLKEM768, kx_group::X25519, kx_group::SECP256R1, kx_group::SECP384R1];
    Arc::new(p)
}

/// The key exchange groups the LAN listener and clients offer, by name, in
/// order (for `teambrew tls show-ca` and the tests).
pub fn kx_names() -> Vec<String> {
    provider().kx_groups.iter().map(|g| format!("{:?}", g.name())).collect()
}

/// SHA-256 of a CA's SubjectPublicKeyInfo.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct CaPin(pub [u8; 32]);

impl CaPin {
    /// The pin of an SPKI given as full DER.
    pub fn of_spki(spki_der: &[u8]) -> CaPin {
        let d = digest::digest(&digest::SHA256, spki_der);
        let mut out = [0u8; 32];
        out.copy_from_slice(d.as_ref());
        CaPin(out)
    }

    /// The pin of a certificate's public key.
    pub fn of_cert(cert: &CertificateDer<'_>) -> Result<CaPin> {
        Ok(CaPin::of_spki(spki_of_cert(cert)?.as_ref()))
    }

    /// base64url without padding, as the invite link's `ca=`.
    pub fn to_b64url(&self) -> String {
        BASE64URL_NOPAD.encode(&self.0)
    }

    pub fn from_b64url(s: &str) -> Result<CaPin> {
        let v =
            BASE64URL_NOPAD.decode(s.trim().as_bytes()).map_err(|_| invalid("the CA fingerprint is not base64url"))?;
        let arr: [u8; 32] = v.try_into().map_err(|_| invalid("the CA fingerprint must be 32 bytes"))?;
        Ok(CaPin(arr))
    }

    /// Hex of all 32 bytes (for `teambrew tls show-ca`).
    pub fn to_hex(&self) -> String {
        HEXLOWER.encode(&self.0)
    }

    /// The first 16 hex digits, as mDNS TXT records carry it.
    pub fn hex16(&self) -> String {
        self.to_hex()[..16].to_string()
    }

    /// What people compare: four groups of four base32 characters, 80 bits.
    pub fn display(&self) -> String {
        let b32 = BASE32_NOPAD.encode(&self.0[..10]);
        debug_assert_eq!(b32.len(), 16);
        b32.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap_or("")).collect::<Vec<_>>().join("-")
    }

    /// Does a fingerprint a person typed (or read aloud) match? Case,
    /// spaces and dashes are ignored; all 16 characters must be there.
    pub fn display_matches(&self, typed: &str) -> bool {
        let norm: String =
            typed.chars().filter(|c| !c.is_whitespace() && *c != '-').map(|c| c.to_ascii_uppercase()).collect();
        let want: String = self.display().chars().filter(|c| *c != '-').collect();
        norm.len() == want.len() && bool::from(subtle::ConstantTimeEq::ct_eq(norm.as_bytes(), want.as_bytes()))
    }
}

impl fmt::Debug for CaPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CaPin({})", self.display())
    }
}

/// The full SubjectPublicKeyInfo DER of a certificate.
pub fn spki_of_cert(cert: &CertificateDer<'_>) -> Result<Vec<u8>> {
    let anchor = webpki::anchor_from_trusted_cert(cert).map_err(|e| invalid(format!("not a certificate: {e}")))?;
    Ok(webpki::spki_for_anchor(&anchor).as_ref().to_vec())
}

/// SHA-256 of a certificate's SPKI: the leaf binding in the signed hello.
pub fn spki_sha256(cert: &CertificateDer<'_>) -> Result<[u8; 32]> {
    Ok(CaPin::of_cert(cert)?.0)
}

/// Checks a server's chain against a pinned CA key. It accepts the chain
/// only if the leaf verifies, through any intermediates the server sent, up
/// to a certificate whose public key hashes to the pin, is in date (leaf and
/// intermediates) and names the host or IP. A matching root hash alone is
/// never enough: the full webpki path, name and date checks run, with the
/// pinned certificate as the only trust anchor.
///
/// The CA certificate comes from the server's own chain (a LAN host sends
/// leaf plus CA), or from a copy stored at join time.
#[derive(Debug)]
pub struct PinnedVerifier {
    pin: CaPin,
    stored_ca: Option<CertificateDer<'static>>,
    provider: Arc<CryptoProvider>,
    /// The leaf of the last chain that passed, for the hello's binding.
    last_leaf: Mutex<Option<CertificateDer<'static>>>,
}

impl PinnedVerifier {
    pub fn new(pin: CaPin) -> PinnedVerifier {
        PinnedVerifier { pin, stored_ca: None, provider: provider(), last_leaf: Mutex::new(None) }
    }

    /// With a stored copy of the CA certificate, for servers that send only
    /// their leaf. The copy must match the pin.
    pub fn with_stored_ca(pin: CaPin, ca: CertificateDer<'static>) -> Result<PinnedVerifier> {
        if CaPin::of_cert(&ca)? != pin {
            return Err(Error::Refused("the stored CA certificate does not match the pin".into()));
        }
        Ok(PinnedVerifier { stored_ca: Some(ca), ..PinnedVerifier::new(pin) })
    }

    pub fn pin(&self) -> CaPin {
        self.pin
    }

    /// The leaf certificate of the last chain this verifier accepted.
    pub fn last_leaf(&self) -> Option<CertificateDer<'static>> {
        self.last_leaf.lock().ok().and_then(|g| g.clone())
    }

    /// A rustls client config that uses only this verifier.
    pub fn client_config(self: Arc<Self>) -> ClientConfig {
        let mut c = ClientConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()
            .expect("ring supports the default protocol versions")
            .dangerous()
            .with_custom_certificate_verifier(self)
            .with_no_client_auth();
        c.alpn_protocols = vec![b"http/1.1".to_vec()];
        c
    }

    fn anchor<'a>(&'a self, presented: &'a [CertificateDer<'a>]) -> Option<&'a CertificateDer<'a>> {
        self.stored_ca.iter().chain(presented.iter()).find(|c| {
            CaPin::of_cert(c).is_ok_and(|p| bool::from(subtle::ConstantTimeEq::ct_eq(&p.0[..], &self.pin.0[..])))
        })
    }
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let anchor = self
            .anchor(intermediates)
            .ok_or(rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer))?
            .clone()
            .into_owned();
        let mut roots = RootCertStore::empty();
        roots.add(anchor.clone()).map_err(|_| rustls::Error::InvalidCertificate(CertificateError::BadEncoding))?;
        let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), self.provider.clone())
            .build()
            .map_err(|e| rustls::Error::General(format!("verifier: {e}")))?;
        let rest: Vec<CertificateDer<'_>> =
            intermediates.iter().filter(|c| c.as_ref() != anchor.as_ref()).cloned().collect();
        let ok = inner.verify_server_cert(end_entity, &rest, server_name, ocsp_response, now)?;
        if let Ok(mut g) = self.last_leaf.lock() {
            *g = Some(end_entity.clone().into_owned());
        }
        Ok(ok)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// For a typed address (2.7, "Joining"): records which root CA the server
/// presents, so the app can show its fingerprint for the person to compare.
/// It follows the presented chain from the leaf's issuer, by subject, up to a
/// self-issued certificate, whatever order the server sent them in, and
/// still requires the chain to be valid for the host with that root as the
/// only trust anchor (the leaf in date, for this name). It never makes a pin
/// by itself. After the person confirms, the app pins the full hash and
/// connects again with [`PinnedVerifier`].
///
/// A chain that stops at an intermediate (Caddy's internal CA leaves its
/// root out) is refused and [`ProbeVerifier::intermediate_only`] says so:
/// the person compares the root's fingerprint, and a pin on an intermediate
/// would stop working when it renews (about weekly for Caddy).
#[derive(Debug)]
pub struct ProbeVerifier {
    provider: Arc<CryptoProvider>,
    found: Mutex<Option<(CaPin, CertificateDer<'static>)>>,
    intermediate_only: AtomicBool,
}

impl Default for ProbeVerifier {
    fn default() -> Self {
        ProbeVerifier { provider: provider(), found: Mutex::new(None), intermediate_only: AtomicBool::new(false) }
    }
}

impl ProbeVerifier {
    /// The root CA the server presented, once a handshake got that far.
    pub fn found(&self) -> Option<(CaPin, CertificateDer<'static>)> {
        self.found.lock().ok().and_then(|g| g.clone())
    }

    /// The server's chain was valid up to an intermediate but did not
    /// include the root, so there is no root fingerprint to show.
    pub fn intermediate_only(&self) -> bool {
        self.intermediate_only.load(Ordering::Relaxed)
    }

    pub fn client_config(self: Arc<Self>) -> ClientConfig {
        let mut c = ClientConfig::builder_with_provider(self.provider.clone())
            .with_safe_default_protocol_versions()
            .expect("ring supports the default protocol versions")
            .dangerous()
            .with_custom_certificate_verifier(self)
            .with_no_client_auth();
        c.alpn_protocols = vec![b"http/1.1".to_vec()];
        c
    }
}

impl ServerCertVerifier for ProbeVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let verify_with = |anchor: &CertificateDer<'_>| -> std::result::Result<CaPin, rustls::Error> {
            let pin =
                CaPin::of_cert(anchor).map_err(|_| rustls::Error::InvalidCertificate(CertificateError::BadEncoding))?;
            let v = PinnedVerifier { provider: self.provider.clone(), ..PinnedVerifier::new(pin) };
            v.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)?;
            Ok(pin)
        };
        match chain_top(end_entity, intermediates) {
            Some(Top::Root(root)) => {
                let pin = verify_with(root)?;
                if let Ok(mut g) = self.found.lock() {
                    *g = Some((pin, root.clone().into_owned()));
                }
                Ok(ServerCertVerified::assertion())
            }
            Some(Top::Intermediate(top)) => {
                // Only flag it when the chain up to there is sound, so a
                // broken chain is not reported as a missing root.
                if verify_with(top).is_ok() {
                    self.intermediate_only.store(true, Ordering::Relaxed);
                }
                Err(rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer))
            }
            None => Err(rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer)),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// Where a presented chain ends.
enum Top<'a> {
    /// A self-issued certificate: the root.
    Root(&'a CertificateDer<'a>),
    /// The last certificate reached, whose issuer was not sent.
    Intermediate(&'a CertificateDer<'a>),
}

/// Follows the presented certificates from the leaf's issuer, matching each
/// issuer to a subject (byte for byte, as webpki does), to the top. None when
/// the server sent nothing that issued the leaf.
fn chain_top<'a>(end_entity: &CertificateDer<'_>, presented: &'a [CertificateDer<'a>]) -> Option<Top<'a>> {
    let (leaf_issuer, _) = issuer_and_subject(end_entity)?;
    let mut want: Vec<u8> = leaf_issuer.to_vec();
    let mut top = None;
    // Each step moves to another presented certificate, so a loop of
    // certificates naming each other ends here.
    for _ in 0..presented.len() {
        let Some(next) = presented.iter().find(|c| issuer_and_subject(c).is_some_and(|(_, s)| s == want)) else {
            break;
        };
        let (issuer, subject) = issuer_and_subject(next)?;
        if issuer == subject {
            return Some(Top::Root(next));
        }
        top = Some(Top::Intermediate(next));
        want = issuer.to_vec();
    }
    top
}

/// One DER element: its contents, the whole element, and what follows.
fn der_element(b: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let first = *b.get(1)? as usize;
    let (len, header) = if first < 0x80 {
        (first, 2)
    } else {
        let n = first & 0x7f;
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | *b.get(2 + i)? as usize;
        }
        (len, 2 + n)
    };
    let end = header.checked_add(len)?;
    let whole = b.get(..end)?;
    Some((&whole[header..], whole, &b[end..]))
}

/// The issuer and subject Names of a certificate, as whole DER elements.
fn issuer_and_subject(cert: &[u8]) -> Option<(&[u8], &[u8])> {
    let (cert, _, _) = der_element(cert)?; // Certificate
    let (tbs, _, _) = der_element(cert)?; // TBSCertificate
    let mut rest = tbs;
    if rest.first() == Some(&0xa0) {
        rest = der_element(rest)?.2; // [0] version
    }
    rest = der_element(rest)?.2; // serialNumber
    rest = der_element(rest)?.2; // signature algorithm
    let (_, issuer, rest) = der_element(rest)?;
    let (_, _, rest) = der_element(rest)?; // validity
    let (_, subject, _) = der_element(rest)?;
    Some((issuer, subject))
}
