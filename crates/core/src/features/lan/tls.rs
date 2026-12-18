//! The TLS manager for the LAN listener (D16, section 10): a private CA per
//! instance, a leaf for the host's private addresses and `<hostname>.local`,
//! reissued when the addresses change, and the rustls server config.
//!
//! Keys and certificates live in `<data>/lan/` (0700, files 0600). The plan
//! puts the CA and instance keys in the secrets file, which does not exist
//! yet; wave 2 folds them in, and into backups (9.6).
//!
//! Both keys are ECDSA P-256 (Chromium and every TLS stack take it). The CA
//! carries name constraints (spike: docs/spikes/L1-name-constraints.md): its
//! own `.local` name and the private ranges, so a leaked CA key cannot sign
//! a public site for a device that installed it.

use std::fs;
use std::io::Write;
use std::net::IpAddr;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use chrono::{Datelike, Duration, NaiveDate, Utc};
use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose, NameConstraints, PublicKeyData, SanType, SerialNumber,
};
use ring::rand::{SecureRandom, SystemRandom};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use serde::{Deserialize, Serialize};

use super::pin::{self, CaPin};
use crate::error::{Error, Result, invalid};

/// The folder under the data folder that holds the LAN keys.
pub const LAN_DIR: &str = "lan";
const CA_KEY: &str = "ca.key.pem";
const CA_CERT: &str = "ca.cert.pem";
const LEAF_KEY: &str = "leaf.key.pem";
const LEAF_CERT: &str = "leaf.cert.pem";
const META: &str = "tls.json";

/// A leaf lasts 397 days, the shortest limit any client applies.
pub const LEAF_DAYS: i64 = 397;
/// The CA lasts ten years; `crewline tls rotate-ca` replaces it sooner.
pub const CA_DAYS: i64 = 3650;
/// A leaf this close to its end is reissued at the next check.
pub const RENEW_BEFORE_DAYS: i64 = 30;
/// The DNS subtree a CA permits when the host has no `.local` name: a name
/// that can never resolve (RFC 6761), so a leaked key signs no DNS name.
pub const NO_DNS_NAME: &str = "crewline.invalid";

/// The private ranges a constrained CA may sign for (2.7, step 9): 10/8,
/// 172.16/12, 192.168/16, IPv6 unique-local, and 100.64/10 (CGNAT, which
/// Tailscale uses; binding there is opt-in, but the CA covers it so turning
/// that on needs no new CA). Link-local and loopback are never signed.
pub fn private_subtrees() -> Vec<GeneralSubtree> {
    vec![
        GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix([10, 0, 0, 0], 8)),
        GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix([172, 16, 0, 0], 12)),
        GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix([192, 168, 0, 0], 16)),
        GeneralSubtree::IpAddress(CidrSubnet::from_v4_prefix([100, 64, 0, 0], 10)),
        GeneralSubtree::IpAddress(CidrSubnet::from_v6_prefix([0xfc, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 7)),
    ]
}

/// How a new CA is made.
#[derive(Debug, Clone)]
pub struct CaOptions {
    /// `<hostname>.local`, the one DNS name the CA may sign.
    pub local_name: Option<String>,
    /// Add name constraints (the spike passed for rustls, OpenSSL and Node).
    pub name_constraints: bool,
}

impl Default for CaOptions {
    fn default() -> Self {
        CaOptions { local_name: local_hostname(), name_constraints: true }
    }
}

/// `<hostname>.local` for this machine, lower-cased; None when the host
/// name is not a single DNS label.
pub fn local_hostname() -> Option<String> {
    let raw = fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
    let h = raw.trim().trim_end_matches(".local").to_ascii_lowercase();
    let ok = !h.is_empty()
        && h.len() <= 63
        && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !h.starts_with('-')
        && !h.ends_with('-');
    ok.then(|| format!("{h}.local"))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Meta {
    ca_cn: String,
    ca_not_after: String,
    constrained: bool,
    permitted_dns: Option<String>,
    leaf_names: Vec<String>,
    leaf_not_after: String,
    /// SHA-256 of the leaf certificate these names and dates describe
    /// (hex). tls.json is written last, so a leaf on disk that does not
    /// match it was left by a crash part-way through a reissue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    leaf_sha256: Option<String>,
}

fn cert_sha256(der: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(ring::digest::digest(&ring::digest::SHA256, der).as_ref())
}

/// The leaf the listener presents now.
#[derive(Debug)]
struct Resolver {
    current: RwLock<Option<Arc<CertifiedKey>>>,
}

impl ResolvesServerCert for Resolver {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.current.read().ok().and_then(|g| g.clone())
    }
}

/// One instance's CA and leaf.
pub struct TlsManager {
    dir: PathBuf,
    ca_key: KeyPair,
    ca_params: CertificateParams,
    ca_der: CertificateDer<'static>,
    meta: RwLock<Meta>,
    resolver: Arc<Resolver>,
    leaf_der: RwLock<CertificateDer<'static>>,
}

impl std::fmt::Debug for TlsManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsManager").field("dir", &self.dir).field("ca", &self.ca_pin()).finish()
    }
}

/// A leaf certificate and its PKCS#8 key.
pub struct IssuedLeaf {
    pub cert: CertificateDer<'static>,
    pub key_pkcs8: Vec<u8>,
}

fn today() -> NaiveDate {
    Utc::now().date_naive()
}

fn set_dates(p: &mut CertificateParams, not_before: NaiveDate, not_after: NaiveDate) {
    p.not_before = rcgen::date_time_ymd(not_before.year(), not_before.month() as u8, not_before.day() as u8);
    p.not_after = rcgen::date_time_ymd(not_after.year(), not_after.month() as u8, not_after.day() as u8);
}

fn random_serial() -> SerialNumber {
    let mut b = [0u8; 16];
    SystemRandom::new().fill(&mut b).expect("system random");
    b[0] &= 0x7f;
    b[0] |= 0x01;
    SerialNumber::from_slice(&b)
}

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    SystemRandom::new().fill(&mut b).expect("system random");
    data_encoding::HEXLOWER.encode(&b)
}

fn ca_params(cn: &str, not_before: NaiveDate, not_after: NaiveDate, nc: Option<NameConstraints>) -> CertificateParams {
    let mut p = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::OrganizationName, "Crewline");
    dn.push(DnType::CommonName, cn);
    p.distinguished_name = dn;
    p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
    set_dates(&mut p, not_before, not_after);
    p.serial_number = Some(random_serial());
    p.name_constraints = nc;
    p
}

fn name_constraints(local_name: Option<&str>) -> NameConstraints {
    let dns = local_name.unwrap_or(NO_DNS_NAME).to_string();
    let mut permitted = vec![GeneralSubtree::DnsName(dns)];
    permitted.extend(private_subtrees());
    NameConstraints { permitted_subtrees: permitted, excluded_subtrees: vec![] }
}

fn rcgen_err(e: rcgen::Error) -> Error {
    Error::Refused(format!("certificate: {e}"))
}

/// Writes a file readable only by its owner, replacing it atomically.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = fs::remove_file(&tmp);
    let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

/// `<data>/lan`, created 0700.
pub(crate) fn lan_dir(data_dir: &Path) -> Result<PathBuf> {
    let d = data_dir.join(LAN_DIR);
    fs::create_dir_all(&d)?;
    fs::set_permissions(&d, fs::Permissions::from_mode(0o700))?;
    Ok(d)
}

fn pem_cert(der: &[u8]) -> String {
    pem_block("CERTIFICATE", der)
}

fn pem_block(label: &str, der: &[u8]) -> String {
    let b64 = data_encoding::BASE64.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).unwrap_or(""));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

/// The DER inside the first PEM block with this label.
pub fn pem_decode(label: &str, pem: &str) -> Result<Vec<u8>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = pem.find(&begin).ok_or_else(|| invalid(format!("no {label} block")))? + begin.len();
    let stop = pem[start..].find(&end).ok_or_else(|| invalid(format!("unterminated {label} block")))? + start;
    let b64: String = pem[start..stop].chars().filter(|c| !c.is_whitespace()).collect();
    data_encoding::BASE64.decode(b64.as_bytes()).map_err(|_| invalid(format!("bad base64 in {label}")))
}

/// The leaf and its key for rustls. Refuses a key that is not the
/// certificate's: rustls would load the pair and fail every handshake.
fn certified_key(chain: Vec<CertificateDer<'static>>, key_pkcs8: &[u8]) -> Result<Arc<CertifiedKey>> {
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pkcs8.to_vec()));
    let signing =
        pin::provider().key_provider.load_private_key(key).map_err(|e| Error::Refused(format!("leaf key: {e}")))?;
    let ck = CertifiedKey::new(chain, signing);
    ck.keys_match().map_err(|e| Error::Refused(format!("the leaf key does not match its certificate: {e}")))?;
    Ok(Arc::new(ck))
}

/// The leaf on disk, or None when either file is missing or unreadable.
fn read_leaf(dir: &Path) -> Option<IssuedLeaf> {
    let cert = fs::read_to_string(dir.join(LEAF_CERT)).ok()?;
    let key = fs::read_to_string(dir.join(LEAF_KEY)).ok()?;
    Some(IssuedLeaf {
        cert: CertificateDer::from(pem_decode("CERTIFICATE", &cert).ok()?),
        key_pkcs8: pem_decode("PRIVATE KEY", &key).ok()?,
    })
}

/// Normalises names for the leaf: IPs canonical, DNS lower-case, sorted,
/// without duplicates.
pub fn normalise_names(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = names
        .iter()
        .map(|n| match n.trim().trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
            Ok(ip) => ip.to_string(),
            Err(_) => n.trim().trim_end_matches('.').to_ascii_lowercase(),
        })
        .filter(|n| !n.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

impl TlsManager {
    /// Is there a CA in this data folder?
    pub fn exists(data_dir: &Path) -> bool {
        data_dir.join(LAN_DIR).join(CA_KEY).exists() && data_dir.join(LAN_DIR).join(META).exists()
    }

    /// Opens the CA and leaf, making them first if there are none.
    pub fn open_or_create(data_dir: &Path, opts: &CaOptions) -> Result<TlsManager> {
        if Self::exists(data_dir) { Self::open(data_dir) } else { Self::create(data_dir, opts) }
    }

    /// Makes a new CA (and a leaf with no names yet beyond the `.local`
    /// one), replacing any there. Every pin made before stops working.
    pub fn create(data_dir: &Path, opts: &CaOptions) -> Result<TlsManager> {
        let dir = lan_dir(data_dir)?;
        let ca_key = KeyPair::generate().map_err(rcgen_err)?;
        let cn = format!("Crewline team CA {}", random_hex(4));
        let nb = today() - Duration::days(1);
        let na = today() + Duration::days(CA_DAYS);
        let local = opts.local_name.as_deref().map(|s| s.to_ascii_lowercase());
        let nc = opts.name_constraints.then(|| name_constraints(local.as_deref()));
        let params = ca_params(&cn, nb, na, nc);
        let ca_cert = params.self_signed(&ca_key).map_err(rcgen_err)?;
        let meta = Meta {
            ca_cn: cn,
            ca_not_after: na.to_string(),
            constrained: opts.name_constraints,
            permitted_dns: if opts.name_constraints { Some(local.clone().unwrap_or(NO_DNS_NAME.into())) } else { None },
            leaf_names: vec![],
            leaf_not_after: String::new(),
            leaf_sha256: None,
        };
        // The leaf and meta go first, so a crash leaves no CA without them.
        let _ = fs::remove_file(dir.join(META));
        write_private(&dir.join(CA_KEY), ca_key.serialize_pem().as_bytes())?;
        write_private(&dir.join(CA_CERT), pem_cert(ca_cert.der()).as_bytes())?;
        let ca_der = ca_cert.der().clone();
        let names: Vec<String> = local.into_iter().collect();
        let mgr = Self::assemble(dir, ca_key, params, ca_der, meta);
        mgr.reissue(&names)?;
        Ok(mgr)
    }

    /// Opens an existing CA and leaf.
    pub fn open(data_dir: &Path) -> Result<TlsManager> {
        let dir = data_dir.join(LAN_DIR);
        let meta: Meta = serde_json::from_slice(&fs::read(dir.join(META))?)?;
        let ca_key = KeyPair::from_pem(&fs::read_to_string(dir.join(CA_KEY))?).map_err(rcgen_err)?;
        let ca_der = CertificateDer::from(pem_decode("CERTIFICATE", &fs::read_to_string(dir.join(CA_CERT))?)?);
        if CaPin::of_cert(&ca_der)? != CaPin::of_spki(&ca_key.subject_public_key_info()) {
            return Err(Error::Refused("the LAN CA certificate does not match its key".into()));
        }
        // Issuing needs only the CA's name, key usages and key id method,
        // which are fixed; the dates and constraints are in the certificate.
        let params = ca_params(&meta.ca_cn, today(), today(), None);
        // `reissue` writes the key, then the certificate, then tls.json. A
        // crash between them leaves a key beside a certificate it does not
        // match, or a certificate tls.json does not describe (so
        // `ensure_leaf` would trust the wrong names and dates). Such a leaf,
        // or one that will not load, is made again here: served, it could
        // fail every handshake while sharing looked on.
        let leaf = read_leaf(&dir).filter(|l| meta.leaf_sha256.as_ref().is_none_or(|h| *h == cert_sha256(&l.cert)));
        let names = meta.leaf_names.clone();
        let mgr = Self::assemble(dir, ca_key, params, ca_der, meta);
        if !leaf.is_some_and(|l| mgr.install(l).is_ok()) {
            mgr.reissue(&names)?;
        }
        Ok(mgr)
    }

    fn assemble(
        dir: PathBuf,
        ca_key: KeyPair,
        ca_params: CertificateParams,
        ca_der: CertificateDer<'static>,
        meta: Meta,
    ) -> TlsManager {
        TlsManager {
            dir,
            ca_key,
            ca_params,
            ca_der,
            meta: RwLock::new(meta),
            resolver: Arc::new(Resolver { current: RwLock::new(None) }),
            leaf_der: RwLock::new(CertificateDer::from(Vec::new())),
        }
    }

    fn install(&self, leaf: IssuedLeaf) -> Result<()> {
        let ck = certified_key(vec![leaf.cert.clone(), self.ca_der.clone()], &leaf.key_pkcs8)?;
        if let Ok(mut g) = self.resolver.current.write() {
            *g = Some(ck);
        }
        if let Ok(mut g) = self.leaf_der.write() {
            *g = leaf.cert;
        }
        Ok(())
    }

    /// The CA certificate, DER.
    pub fn ca_der(&self) -> &CertificateDer<'static> {
        &self.ca_der
    }

    /// The CA certificate, PEM (`crewline tls export-ca`, NODE_EXTRA_CA_CERTS).
    pub fn ca_pem(&self) -> String {
        pem_cert(&self.ca_der)
    }

    pub fn ca_pin(&self) -> CaPin {
        CaPin::of_spki(&self.ca_key.subject_public_key_info())
    }

    /// The one DNS name the CA may sign, when it is constrained.
    pub fn permitted_dns(&self) -> Option<String> {
        self.meta.read().ok().and_then(|m| m.permitted_dns.clone())
    }

    pub fn is_constrained(&self) -> bool {
        self.meta.read().map(|m| m.constrained).unwrap_or(false)
    }

    pub fn ca_not_after(&self) -> String {
        self.meta.read().map(|m| m.ca_not_after.clone()).unwrap_or_default()
    }

    /// The names in the current leaf.
    pub fn leaf_names(&self) -> Vec<String> {
        self.meta.read().map(|m| m.leaf_names.clone()).unwrap_or_default()
    }

    pub fn leaf_not_after(&self) -> String {
        self.meta.read().map(|m| m.leaf_not_after.clone()).unwrap_or_default()
    }

    /// The current leaf certificate.
    pub fn leaf_der(&self) -> CertificateDer<'static> {
        self.leaf_der.read().map(|l| l.clone()).unwrap_or_else(|_| CertificateDer::from(Vec::new()))
    }

    /// SHA-256 of the current leaf's public key: the signed hello's address
    /// binding on a host with built-in TLS (D17).
    pub fn leaf_spki_sha256(&self) -> Result<[u8; 32]> {
        pin::spki_sha256(&self.leaf_der())
    }

    /// Reissues the leaf if its names differ from `names` or it is near its
    /// end. Returns whether it did. The listener picks the new leaf up for
    /// the next handshake; pins (on the CA) all hold.
    pub fn ensure_leaf(&self, names: &[String]) -> Result<bool> {
        let want = self.allowed_names(names);
        let (same, not_after) = {
            let m = self.meta.read().map_err(|_| Error::Refused("TLS state poisoned".into()))?;
            (m.leaf_names == want, NaiveDate::parse_from_str(&m.leaf_not_after, "%Y-%m-%d").ok())
        };
        let fresh = not_after.is_some_and(|d| d - today() > Duration::days(RENEW_BEFORE_DAYS));
        if same && fresh && !self.leaf_der().is_empty() {
            return Ok(false);
        }
        self.reissue(&want)?;
        Ok(true)
    }

    /// Drops names a constrained CA may not sign (another `.local` name after
    /// a rename, a public or link-local IP); those need `rotate-ca`.
    pub fn allowed_names(&self, names: &[String]) -> Vec<String> {
        let names = normalise_names(names);
        let m = match self.meta.read() {
            Ok(m) => m.clone(),
            Err(_) => return names,
        };
        if !m.constrained {
            return names;
        }
        names
            .into_iter()
            .filter(|n| match n.parse::<IpAddr>() {
                Ok(ip) => super::net::is_private(ip, true),
                Err(_) => m.permitted_dns.as_deref().is_some_and(|d| n == d || n.ends_with(&format!(".{d}"))),
            })
            .collect()
    }

    fn reissue(&self, names: &[String]) -> Result<()> {
        let names = normalise_names(names);
        let nb = today() - Duration::days(1);
        let na = today() + Duration::days(LEAF_DAYS);
        let leaf = self.issue_leaf_dated(&names, nb, na)?;
        write_private(&self.dir.join(LEAF_KEY), pem_block("PRIVATE KEY", &leaf.key_pkcs8).as_bytes())?;
        write_private(&self.dir.join(LEAF_CERT), pem_cert(&leaf.cert).as_bytes())?;
        let meta = {
            let mut m = self.meta.write().map_err(|_| Error::Refused("TLS state poisoned".into()))?;
            m.leaf_names = names;
            m.leaf_not_after = na.to_string();
            m.leaf_sha256 = Some(cert_sha256(&leaf.cert));
            m.clone()
        };
        write_private(&self.dir.join(META), &serde_json::to_vec_pretty(&meta)?)?;
        self.install(leaf)
    }

    /// Issues a leaf with the given names and dates, without installing it.
    /// Used by `ensure_leaf`, and by tests for expired and wrong-host leaves.
    pub fn issue_leaf_dated(
        &self,
        names: &[String],
        not_before: NaiveDate,
        not_after: NaiveDate,
    ) -> Result<IssuedLeaf> {
        let key = KeyPair::generate().map_err(rcgen_err)?;
        let mut p = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        // Not a DNS name, so no client reads it as one.
        dn.push(DnType::CommonName, "Crewline LAN host");
        p.distinguished_name = dn;
        p.subject_alt_names = names
            .iter()
            .map(|n| match n.parse::<IpAddr>() {
                Ok(ip) => Ok(SanType::IpAddress(ip)),
                Err(_) => n.clone().try_into().map(SanType::DnsName).map_err(rcgen_err),
            })
            .collect::<Result<Vec<_>>>()?;
        p.is_ca = IsCa::ExplicitNoCa;
        p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        p.use_authority_key_identifier_extension = true;
        set_dates(&mut p, not_before, not_after);
        p.serial_number = Some(random_serial());
        let issuer = Issuer::from_params(&self.ca_params, &self.ca_key);
        let cert = p.signed_by(&key, &issuer).map_err(rcgen_err)?;
        Ok(IssuedLeaf { cert: cert.der().clone(), key_pkcs8: key.serialize_der() })
    }

    /// The chain the listener sends: leaf, then the CA, so a joiner holding
    /// only the pin finds the CA certificate in it.
    pub fn chain(&self) -> Vec<CertificateDer<'static>> {
        vec![self.leaf_der(), self.ca_der.clone()]
    }

    /// The rustls config for the LAN listener. It follows leaf reissues.
    pub fn server_config(&self) -> Arc<ServerConfig> {
        let mut c = ServerConfig::builder_with_provider(pin::provider())
            .with_safe_default_protocol_versions()
            .expect("ring supports the default protocol versions")
            .with_no_client_auth()
            .with_cert_resolver(self.resolver.clone());
        c.alpn_protocols = vec![b"http/1.1".to_vec()];
        Arc::new(c)
    }
}
