//! The instance identity (D17): an Ed25519 instance key, the signed hello
//! `GET /api/instance` answers, the signed "moved to" notice, and the checks
//! a device and a host run on them.
//!
//! What is signed (D17): every signature starts with a fixed context string,
//! followed by fixed-length or length-prefixed fields. The two kinds use two
//! contexts, and each check rebuilds the message with its own context, so a
//! hello signature can never pass as a moved-to notice, or the other way.
//!
//! - hello: context, a 32-byte nonce, instance_id, epoch (counter and random
//!   part) and the address binding: public_url when there is one, and on a
//!   host with built-in TLS the SHA-256 of the leaf's public key.
//! - moved-to: context, instance_id, epoch and the new address.

use std::fs;
use std::path::Path;

use data_encoding::BASE64URL_NOPAD;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{self, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use serde::{Deserialize, Serialize};

use super::tls::{lan_dir, pem_decode, write_private};
use crate::error::{Error, Result, invalid};

pub const HELLO_CONTEXT: &str = "crewline hello v1";
pub const MOVED_TO_CONTEXT: &str = "crewline moved-to v1";
/// The version of the hello and instance answer.
pub const PROTOCOL: u32 = 1;
const KEY_FILE: &str = "instance.key.pem";

/// `instance.epoch` (D17): a counter plus a random part. The server slice
/// keeps it in `instance.epoch_counter` and `instance.epoch_nonce`; this
/// module only takes it as a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Epoch {
    pub counter: u64,
    pub nonce: String,
}

/// How one epoch compares with another for the same instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpochOrder {
    Higher,
    Lower,
    Same,
    /// Equal counters with different random parts: one backup restored on
    /// two computers ("Two computers claim <team>").
    TwoClaims,
}

impl Epoch {
    /// Where `self` stands against `other`.
    pub fn compare(&self, other: &Epoch) -> EpochOrder {
        use std::cmp::Ordering::*;
        match self.counter.cmp(&other.counter) {
            Greater => EpochOrder::Higher,
            Less => EpochOrder::Lower,
            Equal if self.nonce == other.nonce => EpochOrder::Same,
            Equal => EpochOrder::TwoClaims,
        }
    }

    /// A new random part, for a restore or "This computer is the host".
    pub fn random_nonce() -> String {
        let mut b = [0u8; 16];
        SystemRandom::new().fill(&mut b).expect("system random");
        data_encoding::HEXLOWER.encode(&b)
    }
}

/// A 32-byte challenge from the device asking for a hello.
pub fn new_nonce() -> [u8; 32] {
    let mut b = [0u8; 32];
    SystemRandom::new().fill(&mut b).expect("system random");
    b
}

pub fn b64(bytes: &[u8]) -> String {
    BASE64URL_NOPAD.encode(bytes)
}

pub fn unb64<const N: usize>(s: &str, what: &str) -> Result<[u8; N]> {
    let v = BASE64URL_NOPAD.decode(s.as_bytes()).map_err(|_| invalid(format!("{what} is not base64url")))?;
    v.try_into().map_err(|_| invalid(format!("{what} must be {N} bytes")))
}

/// The instance key.
pub struct InstanceKey {
    pair: Ed25519KeyPair,
    pkcs8: Vec<u8>,
}

impl std::fmt::Debug for InstanceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "InstanceKey({})", b64(&self.public_key()))
    }
}

impl InstanceKey {
    pub fn generate() -> Result<InstanceKey> {
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| Error::Refused("could not make an instance key".into()))?;
        Self::from_pkcs8(doc.as_ref())
    }

    pub fn from_pkcs8(der: &[u8]) -> Result<InstanceKey> {
        let pair =
            Ed25519KeyPair::from_pkcs8(der).map_err(|_| invalid("the instance key is not an Ed25519 PKCS#8 key"))?;
        Ok(InstanceKey { pair, pkcs8: der.to_vec() })
    }

    /// Reads `<data>/lan/instance.key.pem`, making it first if missing.
    pub fn load_or_create(data_dir: &Path) -> Result<InstanceKey> {
        let path = data_dir.join(super::tls::LAN_DIR).join(KEY_FILE);
        if path.exists() {
            return Self::load(data_dir);
        }
        Self::rotate(data_dir)
    }

    pub fn load(data_dir: &Path) -> Result<InstanceKey> {
        let pem = fs::read_to_string(data_dir.join(super::tls::LAN_DIR).join(KEY_FILE))?;
        Self::from_pkcs8(&pem_decode("PRIVATE KEY", &pem)?)
    }

    /// Makes a new key and stores it (0600), replacing any there.
    /// (`crewline tls rotate-instance-key`; after a lost or stolen host.)
    pub fn rotate(data_dir: &Path) -> Result<InstanceKey> {
        let dir = lan_dir(data_dir)?;
        let k = Self::generate()?;
        let b = data_encoding::BASE64.encode(&k.pkcs8);
        let mut pem = String::from("-----BEGIN PRIVATE KEY-----\n");
        for chunk in b.as_bytes().chunks(64) {
            pem.push_str(std::str::from_utf8(chunk).unwrap_or(""));
            pem.push('\n');
        }
        pem.push_str("-----END PRIVATE KEY-----\n");
        write_private(&dir.join(KEY_FILE), pem.as_bytes())?;
        Ok(k)
    }

    pub fn public_key(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out.copy_from_slice(self.pair.public_key().as_ref());
        out
    }

    /// Signs a hello for a device's nonce.
    pub fn sign_hello(&self, instance_id: &str, epoch: &Epoch, nonce: &[u8; 32], binding: &Binding) -> SignedHello {
        let msg = hello_message(HELLO_CONTEXT, nonce, instance_id, epoch, binding);
        SignedHello {
            context: HELLO_CONTEXT.into(),
            instance_id: instance_id.into(),
            epoch: epoch.clone(),
            nonce: b64(nonce),
            public_url: binding.public_url.clone(),
            leaf_key_sha256: binding.leaf_key_sha256.map(|k| b64(&k)),
            public_key: b64(&self.public_key()),
            signature: b64(self.pair.sign(&msg).as_ref()),
        }
    }

    /// Signs the "moved to" notice a sealed or retired host shows (2.6).
    pub fn sign_moved_to(&self, instance_id: &str, epoch: &Epoch, new_address: &str) -> MovedToNotice {
        let msg = moved_to_message(MOVED_TO_CONTEXT, instance_id, epoch, new_address);
        MovedToNotice {
            context: MOVED_TO_CONTEXT.into(),
            instance_id: instance_id.into(),
            epoch: epoch.clone(),
            new_address: new_address.into(),
            public_key: b64(&self.public_key()),
            signature: b64(self.pair.sign(&msg).as_ref()),
        }
    }
}

/// What ties a hello to the address it was fetched from (D17).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Binding {
    /// On a server or LAN box: its public_url.
    pub public_url: Option<String>,
    /// On a host with built-in TLS: SHA-256 of the TLS leaf's public key.
    pub leaf_key_sha256: Option<[u8; 32]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedHello {
    pub context: String,
    pub instance_id: String,
    pub epoch: Epoch,
    /// The device's nonce, base64url.
    pub nonce: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
    /// base64url SHA-256 of the TLS leaf's SPKI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaf_key_sha256: Option<String>,
    /// The instance public key, base64url (32 bytes).
    pub public_key: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovedToNotice {
    pub context: String,
    pub instance_id: String,
    pub epoch: Epoch,
    pub new_address: String,
    pub public_key: String,
    pub signature: String,
}

fn lp(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn head(context: &str) -> Vec<u8> {
    let mut m = Vec::with_capacity(256);
    lp(&mut m, context.as_bytes());
    m
}

fn epoch_bytes(m: &mut Vec<u8>, e: &Epoch) {
    m.extend_from_slice(&e.counter.to_be_bytes());
    lp(m, e.nonce.as_bytes());
}

/// The exact bytes a hello signs.
pub fn hello_message(context: &str, nonce: &[u8; 32], instance_id: &str, epoch: &Epoch, b: &Binding) -> Vec<u8> {
    let mut m = head(context);
    m.extend_from_slice(nonce);
    lp(&mut m, instance_id.as_bytes());
    epoch_bytes(&mut m, epoch);
    match &b.public_url {
        Some(u) => {
            m.push(1);
            lp(&mut m, u.as_bytes());
        }
        None => m.push(0),
    }
    match &b.leaf_key_sha256 {
        Some(k) => {
            m.push(1);
            m.extend_from_slice(k);
        }
        None => m.push(0),
    }
    m
}

/// The exact bytes a moved-to notice signs.
pub fn moved_to_message(context: &str, instance_id: &str, epoch: &Epoch, new_address: &str) -> Vec<u8> {
    let mut m = head(context);
    lp(&mut m, instance_id.as_bytes());
    epoch_bytes(&mut m, epoch);
    lp(&mut m, new_address.as_bytes());
    m
}

/// Why a hello or notice was not accepted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    #[error("this is not a {0}")]
    WrongContext(&'static str),
    #[error("malformed: {0}")]
    Malformed(String),
    #[error("the signature does not verify")]
    BadSignature,
    #[error("signed by another instance key")]
    KeyMismatch,
    #[error("for another instance")]
    InstanceMismatch,
    #[error("not an answer to this request (nonce)")]
    StaleNonce,
    #[error("the signed address does not match where it came from")]
    BindingMismatch,
    #[error("nothing binds it to an address")]
    BindingMissing,
}

/// What a device checks a fresh hello against.
#[derive(Debug, Clone, Default)]
pub struct HelloCheck<'a> {
    /// The nonce the device sent.
    pub nonce: Option<&'a [u8; 32]>,
    /// The address the device connected to (scheme, host, port).
    pub connected_url: Option<&'a str>,
    /// On a LAN: SHA-256 of the leaf the TLS connection presented.
    pub seen_leaf_sha256: Option<&'a [u8; 32]>,
    /// The instance key stored at join time, when there is one.
    pub expected_key: Option<&'a [u8; 32]>,
    pub expected_instance_id: Option<&'a str>,
}

/// A hello whose signature, nonce and binding checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedHello {
    pub instance_id: String,
    pub epoch: Epoch,
    pub public_key: [u8; 32],
}

fn malformed(e: Error) -> IdentityError {
    IdentityError::Malformed(e.to_string())
}

fn binding_of(h: &SignedHello) -> Result<Binding, IdentityError> {
    Ok(Binding {
        public_url: h.public_url.clone(),
        leaf_key_sha256: h
            .leaf_key_sha256
            .as_deref()
            .map(|s| unb64::<32>(s, "leaf_key_sha256"))
            .transpose()
            .map_err(malformed)?,
    })
}

fn check_sig(key: &[u8; 32], msg: &[u8], sig_b64: &str) -> Result<(), IdentityError> {
    let sig = BASE64URL_NOPAD.decode(sig_b64.as_bytes()).map_err(|_| IdentityError::Malformed("signature".into()))?;
    UnparsedPublicKey::new(&signature::ED25519, key).verify(msg, &sig).map_err(|_| IdentityError::BadSignature)
}

/// Checks the signature of a hello against `key`, rebuilding the message
/// with the hello context. Nothing else.
fn hello_signature_ok(h: &SignedHello, key: &[u8; 32]) -> Result<(), IdentityError> {
    if h.context != HELLO_CONTEXT {
        return Err(IdentityError::WrongContext("hello"));
    }
    let nonce = unb64::<32>(&h.nonce, "nonce").map_err(malformed)?;
    let msg = hello_message(HELLO_CONTEXT, &nonce, &h.instance_id, &h.epoch, &binding_of(h)?);
    check_sig(key, &msg, &h.signature)
}

/// Compares URLs as origins: scheme and host lower-cased, a trailing slash
/// ignored, default ports dropped.
pub fn same_origin(a: &str, b: &str) -> bool {
    fn norm(u: &str) -> String {
        let u = u.trim().trim_end_matches('/').to_ascii_lowercase();
        u.strip_suffix(":443").filter(|_| u.starts_with("https://")).map(str::to_string).unwrap_or(u)
    }
    norm(a) == norm(b)
}

/// A device's check of a fresh hello (D17, section 10): context, signature,
/// nonce, instance, and the address binding. The signed leaf key must equal
/// the leaf the device saw (when it passes one), and the signed public_url
/// must equal the address it connected to (when it passes one). A LAN box
/// reached at another of its addresses than its public_url is checked by
/// its leaf alone: pass `connected_url: None` there.
pub fn verify_hello(h: &SignedHello, check: &HelloCheck<'_>) -> Result<VerifiedHello, IdentityError> {
    let key = unb64::<32>(&h.public_key, "public_key").map_err(malformed)?;
    if let Some(want) = check.expected_key
        && !bool::from(subtle::ConstantTimeEq::ct_eq(&want[..], &key[..]))
    {
        return Err(IdentityError::KeyMismatch);
    }
    hello_signature_ok(h, &key)?;
    if let Some(n) = check.nonce
        && unb64::<32>(&h.nonce, "nonce").map_err(malformed)? != *n
    {
        return Err(IdentityError::StaleNonce);
    }
    if let Some(id) = check.expected_instance_id
        && id != h.instance_id
    {
        return Err(IdentityError::InstanceMismatch);
    }
    let b = binding_of(h)?;
    if check.seen_leaf_sha256.is_none() && check.connected_url.is_none() {
        return Err(IdentityError::BindingMissing);
    }
    if let Some(seen) = check.seen_leaf_sha256 {
        match b.leaf_key_sha256 {
            Some(k) if k == *seen => {}
            Some(_) => return Err(IdentityError::BindingMismatch),
            None => return Err(IdentityError::BindingMissing),
        }
    }
    if let Some(url) = check.connected_url {
        match &b.public_url {
            Some(u) if same_origin(u, url) => {}
            Some(_) => return Err(IdentityError::BindingMismatch),
            // A desktop host has no public_url: its leaf key is the binding.
            None if check.seen_leaf_sha256.is_some() => {}
            None => return Err(IdentityError::BindingMissing),
        }
    }
    Ok(VerifiedHello { instance_id: h.instance_id.clone(), epoch: h.epoch.clone(), public_key: key })
}

/// A device's check of a moved-to notice: its own context, the stored
/// instance key, the instance.
pub fn verify_moved_to(n: &MovedToNotice, expected_key: &[u8; 32], instance_id: &str) -> Result<(), IdentityError> {
    if n.context != MOVED_TO_CONTEXT {
        return Err(IdentityError::WrongContext("moved-to notice"));
    }
    let key = unb64::<32>(&n.public_key, "public_key").map_err(malformed)?;
    if key != *expected_key {
        return Err(IdentityError::KeyMismatch);
    }
    if n.instance_id != instance_id {
        return Err(IdentityError::InstanceMismatch);
    }
    let msg = moved_to_message(MOVED_TO_CONTEXT, &n.instance_id, &n.epoch, &n.new_address);
    check_sig(&key, &msg, &n.signature)
}

/// What a host does with a hello shown to it as proof that its instance
/// lives elsewhere now (fencing, 2.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProofOutcome {
    /// Verified, for this instance, with a higher epoch: stop sharing and lock.
    Superseded(VerifiedHello),
    /// Verified, but not newer than this host.
    NotNewer,
    /// Verified, equal counter, different random part: two computers claim it.
    TwoClaims,
    /// Not signed by this host's own instance key, or not a hello for this
    /// instance: ignored (only "Another device claims..." is shown).
    Invalid(IdentityError),
}

/// The host's check of a proof. The signature must verify under the host's
/// own instance key (no other LAN device can forge it without the keys).
/// Nonce and address binding are not checked: they bind the hello to the
/// new host's connection, not this one.
pub fn check_proof(own_key: &[u8; 32], own_instance_id: &str, own_epoch: &Epoch, proof: &SignedHello) -> ProofOutcome {
    let key = match unb64::<32>(&proof.public_key, "public_key") {
        Ok(k) => k,
        Err(e) => return ProofOutcome::Invalid(malformed(e)),
    };
    if key != *own_key {
        return ProofOutcome::Invalid(IdentityError::KeyMismatch);
    }
    if let Err(e) = hello_signature_ok(proof, own_key) {
        return ProofOutcome::Invalid(e);
    }
    if proof.instance_id != own_instance_id {
        return ProofOutcome::Invalid(IdentityError::InstanceMismatch);
    }
    match proof.epoch.compare(own_epoch) {
        EpochOrder::Higher => ProofOutcome::Superseded(VerifiedHello {
            instance_id: proof.instance_id.clone(),
            epoch: proof.epoch.clone(),
            public_key: key,
        }),
        EpochOrder::TwoClaims => ProofOutcome::TwoClaims,
        EpochOrder::Same | EpochOrder::Lower => ProofOutcome::NotNewer,
    }
}

/// The body of `GET /api/instance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceAnswer {
    pub protocol: u32,
    pub instance_id: String,
    pub epoch: Epoch,
    pub public_key: String,
    /// The CA fingerprint as people compare it. A page served over the LAN
    /// cannot vouch for its own certificate: this is informational only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_display: Option<String>,
    pub hello: SignedHello,
}
