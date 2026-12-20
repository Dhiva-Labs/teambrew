//! The secrets file (plan, 9.4): `<data>/secrets.json`, readable only by the
//! service. It holds the key that encrypts two-factor secrets and the SMTP
//! password; later milestones add the Google and instance keys. It travels
//! in backups, never in the database.

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use serde::{Deserialize, Serialize};

use super::crypto::random_bytes;
use crate::error::{Error, Result};

pub const FILE: &str = "secrets.json";

#[derive(Clone, Serialize, Deserialize)]
pub struct Secrets {
    pub version: u32,
    /// 32 bytes, base64: encrypts two-factor secrets.
    pub two_factor_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smtp_password: Option<String>,
    /// Keys later milestones add are kept as they are.
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secrets(..)")
    }
}

pub fn path(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

static FILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Reads the secrets file, making it on first start.
pub fn load_or_create(dir: &Path) -> Result<Secrets> {
    let _g = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_or_create_unlocked(dir)
}

fn load_or_create_unlocked(dir: &Path) -> Result<Secrets> {
    let p = path(dir);
    if p.exists() {
        return load(dir);
    }
    let s = Secrets {
        version: 1,
        two_factor_key: STANDARD.encode(random_bytes(32)),
        smtp_password: None,
        other: Default::default(),
    };
    save_unlocked(dir, &s)?;
    Ok(s)
}

pub fn load(dir: &Path) -> Result<Secrets> {
    let p = path(dir);
    let bytes = std::fs::read(&p)?;
    let s: Secrets = serde_json::from_slice(&bytes)
        .map_err(|e| Error::Refused(format!("{} is not a Crewline secrets file: {e}", p.display())))?;
    if STANDARD.decode(&s.two_factor_key).map(|k| k.len()) != Ok(32) {
        return Err(Error::Refused(format!("{}: two_factor_key is not 32 bytes of base64", p.display())));
    }
    Ok(s)
}

/// Writes atomically, readable only by this user, preserving any extra keys
/// written to `other` on disk by other slices (e.g. calendar or oauth).
pub fn save(dir: &Path, s: &Secrets) -> Result<()> {
    let _g = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut merged = s.clone();
    if let Ok(disk) = load(dir) {
        for (k, v) in disk.other {
            merged.other.entry(k).or_insert(v);
        }
    }
    save_unlocked(dir, &merged)
}

/// Atomically updates keys inside `Secrets.other` under the shared file lock,
/// creating a valid `secrets.json` if it does not exist yet.
pub fn update_other<T>(
    dir: &Path,
    f: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>) -> Result<T>,
) -> Result<T> {
    let _g = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = load_or_create_unlocked(dir)?;
    let out = f(&mut s.other)?;
    save_unlocked(dir, &s)?;
    Ok(out)
}

fn save_unlocked(dir: &Path, s: &Secrets) -> Result<()> {
    let p = path(dir);
    let tmp = dir.join(format!("{FILE}.{}.tmp", std::process::id()));
    {
        use crate::platform::OpenModeExt;
        use std::io::Write;
        let mut f =
            std::fs::OpenOptions::new().create(true).write(true).truncate(true).private_mode(0o600).open(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(s)?)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &p)?;
    crate::config::tighten_file(&p)?;
    Ok(())
}

fn cipher(s: &Secrets) -> ChaCha20Poly1305 {
    let key = STANDARD.decode(&s.two_factor_key).expect("checked at load");
    ChaCha20Poly1305::new(Key::from_slice(&key))
}

/// Encrypts a two-factor secret: `v1:` and base64 of nonce and ciphertext.
pub fn seal(s: &Secrets, plain: &[u8]) -> String {
    let nonce = random_bytes(12);
    let ct = cipher(s).encrypt(Nonce::from_slice(&nonce), plain).expect("encrypt");
    let mut all = nonce;
    all.extend(ct);
    format!("v1:{}", STANDARD.encode(all))
}

pub fn open(s: &Secrets, sealed: &str) -> Result<Vec<u8>> {
    let bad = || Error::Refused("A two-factor secret could not be read with this server's secrets file.".into());
    let raw = STANDARD.decode(sealed.strip_prefix("v1:").ok_or_else(bad)?).map_err(|_| bad())?;
    if raw.len() < 13 {
        return Err(bad());
    }
    cipher(s).decrypt(Nonce::from_slice(&raw[..12]), &raw[12..]).map_err(|_| bad())
}

#[cfg(test)]
mod tests {
    #[test]
    fn seals_and_opens_and_survives_a_reload() {
        let d = tempfile::tempdir().unwrap();
        let s = super::load_or_create(d.path()).unwrap();
        let sealed = super::seal(&s, b"top secret");
        let again = super::load_or_create(d.path()).unwrap();
        assert_eq!(super::open(&again, &sealed).unwrap(), b"top secret");
        let other = tempfile::tempdir().unwrap();
        let s2 = super::load_or_create(other.path()).unwrap();
        assert!(super::open(&s2, &sealed).is_err());
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(super::path(d.path())).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
