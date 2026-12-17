//! The CA pin (D16, 2.7): what a joiner keeps for a team on the local
//! network, and the rustls verifier that checks a server against it.
//!
//! The pin is the SHA-256 of the CA certificate's whole SubjectPublicKeyInfo
//! (the DER SEQUENCE, as `openssl pkey -pubin -outform der` writes it). The
//! invite link carries all 32 bytes (base64url); people compare the first
//! 80 bits, shown as four groups of four base32 characters; mDNS adverts
//! carry the first 16 hex digits.

use std::fmt;
use std::sync::{Arc, Mutex};

use data_encoding::{BASE32_NOPAD, BASE64URL_NOPAD, HEXLOWER};
use ring::digest;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};

use crate::error::{Error, Result, invalid};

/// The crypto provider every LAN TLS object uses: ring, passed explicitly so
/// nothing depends on a process-wide default. rustls marks ring's provider
/// deprecated because it has no post-quantum key exchange; aws-lc-rs has
/// one but is a large C build. Revisit when ring gains ML-KEM.
#[allow(deprecated)]
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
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

    /// Hex of all 32 bytes (for `crewline tls show-ca`).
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

/// For a typed address (2.7, "Joining"): records which CA the server
/// presents, so the app can show its fingerprint for the person to compare.
/// It still requires the presented chain to be internally valid for the
/// host (some presented CA certificate verifies the leaf, in date, for this
/// name); it never makes a pin by itself. After the person confirms, the app
/// pins the full hash and connects again with [`PinnedVerifier`].
#[derive(Debug)]
pub struct ProbeVerifier {
    provider: Arc<CryptoProvider>,
    found: Mutex<Option<(CaPin, CertificateDer<'static>)>>,
}

impl Default for ProbeVerifier {
    fn default() -> Self {
        ProbeVerifier { provider: provider(), found: Mutex::new(None) }
    }
}

impl ProbeVerifier {
    /// The CA the server presented, once a handshake got that far.
    pub fn found(&self) -> Option<(CaPin, CertificateDer<'static>)> {
        self.found.lock().ok().and_then(|g| g.clone())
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
        for candidate in intermediates {
            let Ok(pin) = CaPin::of_cert(candidate) else { continue };
            let v = PinnedVerifier { provider: self.provider.clone(), ..PinnedVerifier::new(pin) };
            if v.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now).is_ok() {
                if let Ok(mut g) = self.found.lock() {
                    *g = Some((pin, candidate.clone().into_owned()));
                }
                return Ok(ServerCertVerified::assertion());
            }
        }
        Err(rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer))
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
