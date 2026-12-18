//! Secrets and hashes: random tokens, SHA-256, argon2id passwords, TOTP
//! (RFC 6238) and recovery codes. Nothing here touches the database.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::error::{Error, Result, invalid};

/// Passwords are at least this long (plan, section 8).
pub const MIN_PASSWORD: usize = 12;
const MAX_PASSWORD: usize = 256;

/// `n` random bytes from the OS.
pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    OsRng.fill_bytes(&mut b);
    b
}

/// A random 256-bit token, URL-safe base64 (43 characters).
pub fn new_token() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes(32))
}

/// Lower-case hex SHA-256, the form every token is stored in.
pub fn sha256_hex(s: &str) -> String {
    hex(&Sha256::digest(s.as_bytes()))
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Constant-time string comparison.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

/// A token as it arrives: refuses anything that can't be one of ours, so a
/// probe never reaches the database with junk.
pub fn token_shape_ok(t: &str) -> bool {
    (20..=128).contains(&t.len()) && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn argon() -> Argon2<'static> {
    // OWASP's argon2id baseline: 19 MiB, 2 passes, 1 lane.
    Argon2::new(Algorithm::Argon2id, Version::V0x13, Params::new(19 * 1024, 2, 1, None).expect("params"))
}

pub fn check_password_rules(pw: &str) -> Result<()> {
    let n = pw.chars().count();
    if n < MIN_PASSWORD {
        return Err(invalid(format!("Use a password of at least {MIN_PASSWORD} characters.")));
    }
    if n > MAX_PASSWORD {
        return Err(invalid(format!("Use a password of at most {MAX_PASSWORD} characters.")));
    }
    Ok(())
}

/// Hashes a password with argon2id. Slow on purpose: call it off the async
/// threads, behind the hashing cap.
pub fn hash_password(pw: &str) -> Result<String> {
    check_password_rules(pw)?;
    let salt = SaltString::generate(&mut OsRng);
    argon()
        .hash_password(pw.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| Error::Refused(format!("could not hash the password: {e}")))
}

pub fn verify_password(pw: &str, phc: &str) -> bool {
    if pw.len() > MAX_PASSWORD * 4 {
        return false;
    }
    match PasswordHash::new(phc) {
        Ok(h) => argon().verify_password(pw.as_bytes(), &h).is_ok(),
        Err(_) => false,
    }
}

/// A hash to verify against when the account does not exist, so a wrong
/// email costs the same time as a wrong password.
pub fn dummy_hash() -> &'static str {
    static H: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    H.get_or_init(|| {
        let salt = SaltString::generate(&mut OsRng);
        argon().hash_password(b"not a real password at all", &salt).map(|h| h.to_string()).unwrap_or_default()
    })
}

// --- TOTP (RFC 6238: HMAC-SHA1, 6 digits, 30-second steps) ---

const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn base32(data: &[u8]) -> String {
    let mut out = String::new();
    let mut buf: u32 = 0;
    let mut bits = 0;
    for &b in data {
        buf = (buf << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            out.push(B32[((buf >> (bits - 5)) & 31) as usize] as char);
            bits -= 5;
        }
    }
    if bits > 0 {
        out.push(B32[((buf << (5 - bits)) & 31) as usize] as char);
    }
    out
}

pub fn unbase32(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf: u32 = 0;
    let mut bits = 0;
    for c in s.chars().filter(|c| !c.is_whitespace() && *c != '=') {
        let v = B32.iter().position(|&x| x as char == c.to_ascii_uppercase())? as u32;
        buf = (buf << 5) | v;
        bits += 5;
        if bits >= 8 {
            out.push((buf >> (bits - 8)) as u8);
            bits -= 8;
        }
    }
    Some(out)
}

/// A new TOTP secret: 20 random bytes.
pub fn new_totp_secret() -> Vec<u8> {
    random_bytes(20)
}

pub fn totp_at(secret: &[u8], step: i64) -> String {
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(secret).expect("any key length");
    mac.update(&(step as u64).to_be_bytes());
    let h = mac.finalize().into_bytes();
    let off = (h[19] & 0x0f) as usize;
    let n =
        ((h[off] as u32 & 0x7f) << 24) | ((h[off + 1] as u32) << 16) | ((h[off + 2] as u32) << 8) | h[off + 3] as u32;
    format!("{:06}", n % 1_000_000)
}

pub fn totp_step(unix: i64) -> i64 {
    unix.div_euclid(30)
}

/// The step `code` matches, within one step either way of `unix`, if any
/// and if it is later than `last_step` (a code works once).
pub fn totp_check(secret: &[u8], code: &str, unix: i64, last_step: Option<i64>) -> Option<i64> {
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let now = totp_step(unix);
    (now - 1..=now + 1).find(|&s| last_step.is_none_or(|l| s > l) && same(&totp_at(secret, s), &code))
}

pub fn otpauth_uri(issuer: &str, account: &str, secret: &[u8]) -> String {
    let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>().replace('+', "%20");
    format!(
        "otpauth://totp/{}:{}?secret={}&issuer={}&algorithm=SHA1&digits=6&period=30",
        enc(issuer),
        enc(account),
        base32(secret),
        enc(issuer)
    )
}

/// Ten recovery codes like `k7qd-3mzp-xw2a`, each usable once.
pub fn new_recovery_codes() -> Vec<String> {
    const ALPHA: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    (0..10)
        .map(|_| {
            let b = random_bytes(12);
            let s: String = b.iter().map(|x| ALPHA[*x as usize % ALPHA.len()] as char).collect();
            format!("{}-{}-{}", &s[0..4], &s[4..8], &s[8..12])
        })
        .collect()
}

/// Recovery codes are compared without case, spaces or dashes.
pub fn recovery_hash(code: &str) -> String {
    let norm: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
    sha256_hex(&norm)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6238_vectors() {
        // RFC 6238, appendix B (SHA-1), last six digits.
        let key = b"12345678901234567890";
        assert_eq!(totp_at(key, 59 / 30), "287082");
        assert_eq!(totp_at(key, 1111111109 / 30), "081804");
        assert_eq!(totp_at(key, 1234567890 / 30), "005924");
        assert_eq!(totp_at(key, 2000000000 / 30), "279037");
    }

    #[test]
    fn a_code_works_once_and_only_near_now() {
        let key = new_totp_secret();
        let now = 1_800_000_000;
        let code = totp_at(&key, totp_step(now));
        let step = totp_check(&key, &code, now, None).unwrap();
        assert_eq!(totp_check(&key, &code, now, Some(step)), None);
        assert_eq!(totp_check(&key, &code, now + 300, None), None);
        assert_eq!(totp_check(&key, "12345", now, None), None);
    }

    #[test]
    fn base32_round_trip() {
        for n in 0..25 {
            let b = random_bytes(n);
            assert_eq!(unbase32(&base32(&b)).unwrap(), b);
        }
        assert_eq!(base32(b"foobar"), "MZXW6YTBOI");
    }

    #[test]
    fn passwords_hash_and_verify() {
        assert!(hash_password("short").is_err());
        let h = hash_password("correct horse battery").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password("correct horse battery", &h));
        assert!(!verify_password("correct horse batterY", &h));
    }

    #[test]
    fn recovery_codes_ignore_case_and_dashes() {
        let c = &new_recovery_codes()[0];
        assert_eq!(recovery_hash(c), recovery_hash(&c.to_uppercase().replace('-', " ")));
    }
}
