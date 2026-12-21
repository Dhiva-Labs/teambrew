//! Encrypting the backups Teambrew keeps in Google Drive (docs/GOOGLE.md).
//!
//! A backup holds the whole workspace, so it never leaves this computer in
//! the clear. It is encrypted with the backup key, 256 random bits kept in
//! the secrets file (`drive_backup_key`, never the key that protects Google
//! tokens), and never uploaded. Restoring on another computer needs that key:
//! "Export backup key" writes it to a file, optionally wrapped with a
//! passphrase (Argon2id, then XChaCha20-Poly1305).
//!
//! The file: `CRWLBAK1`, a 4-byte big-endian header length, the header (JSON:
//! format, chunk size, a 19-byte nonce prefix, the key's id), then the
//! chunks. Each chunk is XChaCha20-Poly1305 with the header as associated
//! data and the nonce `prefix || counter (4 bytes) || last (1 byte)`, so a
//! chunk can't be moved, dropped or cut off without the check failing.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde_json::{Value, json};

use crate::error::{Error, Result};
use crate::features::calendar::util;

pub const MAGIC: &[u8; 8] = b"CRWLBAK1";
const CHUNK: usize = 1 << 20;
const KEY_FIELD: &str = "drive_backup_key";
pub const KEY_FORMAT: &str = "crewline-backup-key";

/// The backup key, made on first use inside the secrets file.
pub fn backup_key(dir: &Path) -> Result<[u8; 32]> {
    crate::features::server::secrets::update_other(dir, |other| {
        if let Some(k) =
            other.get(KEY_FIELD).and_then(Value::as_str).and_then(|k| data_encoding::HEXLOWER.decode(k.as_bytes()).ok())
            && k.len() == 32
        {
            let mut out = [0u8; 32];
            out.copy_from_slice(&k);
            return Ok(out);
        }
        let k = util::random_bytes(32)?;
        other.insert(KEY_FIELD.into(), Value::String(data_encoding::HEXLOWER.encode(&k)));
        let mut out = [0u8; 32];
        out.copy_from_slice(&k);
        Ok(out)
    })
}

/// A short public id of a key, so a restore can say "another computer's key"
/// before trying it.
pub fn key_id(key: &[u8; 32]) -> String {
    data_encoding::HEXLOWER.encode(&util::sha256(&[b"crewline-backup-key-id:".as_slice(), key].concat())[..8])
}

fn nonce(prefix: &[u8], counter: u32, last: bool) -> [u8; 24] {
    let mut n = [0u8; 24];
    n[..19].copy_from_slice(prefix);
    n[19..23].copy_from_slice(&counter.to_be_bytes());
    n[23] = last as u8;
    n
}

fn read_full(f: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        let r = f.read(&mut buf[n..])?;
        if r == 0 {
            break;
        }
        n += r;
    }
    Ok(n)
}

/// Encrypts `src` into `dst`.
pub fn encrypt_file(key: &[u8; 32], src: &Path, dst: &Path) -> Result<()> {
    let prefix = util::random_bytes(19)?;
    let header = serde_json::to_vec(&json!({
        "format": 1,
        "cipher": "xchacha20poly1305-stream",
        "chunk": CHUNK,
        "nonce": data_encoding::HEXLOWER.encode(&prefix),
        "key_id": key_id(key),
    }))?;
    let cipher = XChaCha20Poly1305::new(key.into());
    let mut input = File::open(src)?;
    let mut out = File::create(dst)?;
    crate::config::tighten_file(dst)?;
    out.write_all(MAGIC)?;
    out.write_all(&(header.len() as u32).to_be_bytes())?;
    out.write_all(&header)?;
    let mut cur = vec![0u8; CHUNK];
    let mut next = vec![0u8; CHUNK];
    let mut n = read_full(&mut input, &mut cur)?;
    let mut counter: u32 = 0;
    loop {
        let m = if n == CHUNK { read_full(&mut input, &mut next)? } else { 0 };
        let last = m == 0;
        let ct = cipher
            .encrypt(XNonce::from_slice(&nonce(&prefix, counter, last)), Payload { msg: &cur[..n], aad: &header })
            .map_err(|_| Error::Refused("could not encrypt the backup".into()))?;
        out.write_all(&ct)?;
        if last {
            break;
        }
        std::mem::swap(&mut cur, &mut next);
        n = m;
        counter = counter.checked_add(1).ok_or_else(|| Error::Refused("the backup is too large".into()))?;
    }
    out.sync_all()?;
    Ok(())
}

/// Reads an encrypted backup's header: its key id.
pub fn header_key_id(src: &Path) -> Result<String> {
    let (_, header) = read_header(&mut File::open(src)?)?;
    Ok(header["key_id"].as_str().unwrap_or_default().to_string())
}

fn read_header(f: &mut File) -> Result<(Vec<u8>, Value)> {
    let bad = || Error::Refused("This is not a backup Teambrew encrypted for Google Drive.".into());
    let mut magic = [0u8; 8];
    if read_full(f, &mut magic)? != 8 || &magic != MAGIC {
        return Err(bad());
    }
    let mut len = [0u8; 4];
    if read_full(f, &mut len)? != 4 {
        return Err(bad());
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > 4096 {
        return Err(bad());
    }
    let mut header = vec![0u8; len];
    if read_full(f, &mut header)? != len {
        return Err(bad());
    }
    let v: Value = serde_json::from_slice(&header).map_err(|_| bad())?;
    if v["format"] != 1 || v["chunk"].as_u64() != Some(CHUNK as u64) {
        return Err(Error::Refused("This backup was made by a newer Teambrew.".into()));
    }
    Ok((header, v))
}

/// Decrypts `src` into `dst`. A wrong key, or a file changed or cut short,
/// is refused and leaves nothing at `dst`.
pub fn decrypt_file(key: &[u8; 32], src: &Path, dst: &Path) -> Result<()> {
    let r = decrypt_inner(key, src, dst);
    if r.is_err() {
        let _ = std::fs::remove_file(dst);
    }
    r
}

fn decrypt_inner(key: &[u8; 32], src: &Path, dst: &Path) -> Result<()> {
    let mut input = File::open(src)?;
    let (header, v) = read_header(&mut input)?;
    if v["key_id"].as_str() != Some(key_id(key).as_str()) {
        return Err(Error::Refused(
            "This backup was encrypted with another backup key (another computer's). Give the backup key file exported there.".into(),
        ));
    }
    let prefix = v["nonce"]
        .as_str()
        .and_then(|h| data_encoding::HEXLOWER.decode(h.as_bytes()).ok())
        .filter(|p| p.len() == 19)
        .ok_or_else(|| Error::Refused("The backup's header is damaged.".into()))?;
    let cipher = XChaCha20Poly1305::new(key.into());
    let mut out = File::create(dst)?;
    crate::config::tighten_file(dst)?;
    let mut buf = vec![0u8; CHUNK + 16];
    let mut counter: u32 = 0;
    let damaged = || Error::Refused("The backup is damaged or was changed: it failed its check.".into());
    loop {
        let n = read_full(&mut input, &mut buf)?;
        if n < 16 {
            return Err(damaged());
        }
        // A full chunk may still be the last one: try "not last" first.
        let mut plain = None;
        if n == CHUNK + 16 {
            plain = cipher
                .decrypt(XNonce::from_slice(&nonce(&prefix, counter, false)), Payload { msg: &buf[..n], aad: &header })
                .ok()
                .map(|p| (p, false));
        }
        if plain.is_none() {
            plain = cipher
                .decrypt(XNonce::from_slice(&nonce(&prefix, counter, true)), Payload { msg: &buf[..n], aad: &header })
                .ok()
                .map(|p| (p, true));
        }
        let (p, last) = plain.ok_or_else(damaged)?;
        out.write_all(&p)?;
        if last {
            let mut extra = [0u8; 1];
            if read_full(&mut input, &mut extra)? != 0 {
                return Err(damaged());
            }
            break;
        }
        counter = counter.checked_add(1).ok_or_else(damaged)?;
    }
    out.sync_all()?;
    Ok(())
}

fn argon(pass: &str, salt: &[u8], m: u32, t: u32, p: u32) -> Result<[u8; 32]> {
    let params = argon2::Params::new(m, t, p, Some(32)).map_err(|e| Error::Refused(e.to_string()))?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = [0u8; 32];
    a.hash_password_into(pass.as_bytes(), salt, &mut out).map_err(|e| Error::Refused(e.to_string()))?;
    Ok(out)
}

const ARGON_M: u32 = 64 * 1024;
const ARGON_T: u32 = 3;

/// The backup key as a file to keep somewhere safe: plain, or wrapped with
/// a passphrase.
pub fn export_key(key: &[u8; 32], passphrase: Option<&str>, workspace: &str) -> Result<String> {
    let mut v = json!({
        "format": KEY_FORMAT,
        "version": 1,
        "workspace": workspace,
        "key_id": key_id(key),
        "note": "The key to Teambrew's encrypted backups in Google Drive. Anyone with this file (and its passphrase, if it has one) can read those backups.",
    });
    match passphrase.filter(|p| !p.is_empty()) {
        Some(pass) => {
            if pass.chars().count() < 8 {
                return Err(crate::error::invalid("Use a passphrase of at least 8 characters"));
            }
            let salt = util::random_bytes(16)?;
            let wrap = argon(pass, &salt, ARGON_M, ARGON_T, 1)?;
            let n = util::random_bytes(24)?;
            let ct = XChaCha20Poly1305::new((&wrap).into())
                .encrypt(XNonce::from_slice(&n), Payload { msg: key, aad: KEY_FORMAT.as_bytes() })
                .map_err(|_| Error::Refused("could not wrap the key".into()))?;
            v["kdf"] = json!({ "name": "argon2id", "m": ARGON_M, "t": ARGON_T, "p": 1, "salt": util::b64url(&salt) });
            v["nonce"] = json!(util::b64url(&n));
            v["wrapped_key"] = json!(util::b64url(&ct));
        }
        None => {
            v["key"] = json!(data_encoding::HEXLOWER.encode(key));
        }
    }
    Ok(serde_json::to_string_pretty(&v)?)
}

/// Reads a key file "Export backup key" wrote.
pub fn import_key(raw: &str, passphrase: Option<&str>) -> Result<[u8; 32]> {
    let bad = || Error::Refused("That is not a Teambrew backup key file.".into());
    let v: Value = serde_json::from_str(raw).map_err(|_| bad())?;
    if v["format"] != KEY_FORMAT {
        return Err(bad());
    }
    let bytes = if let Some(k) = v["key"].as_str() {
        data_encoding::HEXLOWER.decode(k.as_bytes()).map_err(|_| bad())?
    } else {
        let pass = passphrase
            .filter(|p| !p.is_empty())
            .ok_or_else(|| Error::Refused("This backup key file has a passphrase. Type it in too.".into()))?;
        let kdf = &v["kdf"];
        let (m, t, p) = (kdf["m"].as_u64(), kdf["t"].as_u64(), kdf["p"].as_u64());
        let (Some(m), Some(t), Some(p)) = (m, t, p) else { return Err(bad()) };
        // Refuse costs that would freeze this computer.
        if kdf["name"] != "argon2id" || m > 1 << 21 || t > 20 || p > 8 {
            return Err(bad());
        }
        let salt = kdf["salt"].as_str().and_then(util::b64url_decode).ok_or_else(bad)?;
        let n = v["nonce"].as_str().and_then(util::b64url_decode).filter(|n| n.len() == 24).ok_or_else(bad)?;
        let ct = v["wrapped_key"].as_str().and_then(util::b64url_decode).ok_or_else(bad)?;
        let wrap = argon(pass, &salt, m as u32, t as u32, p as u32)?;
        XChaCha20Poly1305::new((&wrap).into())
            .decrypt(XNonce::from_slice(&n), Payload { msg: &ct, aad: KEY_FORMAT.as_bytes() })
            .map_err(|_| Error::Refused("That passphrase doesn't open this backup key file.".into()))?
    };
    if bytes.len() != 32 {
        return Err(bad());
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_every_size_and_refuses_changes() {
        let d = tempfile::tempdir().unwrap();
        let key = [9u8; 32];
        for size in [0usize, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK] {
            let src = d.path().join("plain");
            let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            std::fs::write(&src, &data).unwrap();
            let enc = d.path().join("enc");
            encrypt_file(&key, &src, &enc).unwrap();
            let back = d.path().join("back");
            decrypt_file(&key, &enc, &back).unwrap();
            assert_eq!(std::fs::read(&back).unwrap(), data, "size {size}");
            // Cut off, flipped, or another key: refused, nothing left behind.
            let raw = std::fs::read(&enc).unwrap();
            if size >= CHUNK {
                std::fs::write(&enc, &raw[..raw.len() - (raw.len() - 12) / 2]).unwrap();
                assert!(decrypt_file(&key, &enc, &back).is_err(), "cut {size}");
                assert!(!back.exists());
            }
            let mut flipped = raw.clone();
            let last = flipped.len() - 1;
            flipped[last] ^= 1;
            std::fs::write(&enc, &flipped).unwrap();
            assert!(decrypt_file(&key, &enc, &back).is_err(), "flipped {size}");
            std::fs::write(&enc, &raw).unwrap();
            let e = decrypt_file(&[1u8; 32], &enc, &back).unwrap_err().to_string();
            assert!(e.contains("another backup key"), "{e}");
        }
    }

    #[test]
    fn key_files_plain_and_with_a_passphrase() {
        let key = [3u8; 32];
        let plain = export_key(&key, None, "Northwind").unwrap();
        assert_eq!(import_key(&plain, None).unwrap(), key);
        let wrapped = export_key(&key, Some("correct horse"), "Northwind").unwrap();
        assert!(!wrapped.contains(&data_encoding::HEXLOWER.encode(&key)));
        assert_eq!(import_key(&wrapped, Some("correct horse")).unwrap(), key);
        assert!(import_key(&wrapped, Some("wrong horse")).is_err());
        assert!(import_key(&wrapped, None).unwrap_err().to_string().contains("passphrase"));
        assert!(export_key(&key, Some("short"), "N").is_err());
    }
}
