//! Small helpers: random secrets, hashes, encodings, dates.

use chrono::NaiveDate;
use data_encoding::{BASE32HEX_NOPAD, BASE64URL_NOPAD, HEXLOWER};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};

/// `n` random bytes from the operating system.
pub fn random_bytes(n: usize) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; n];
    getrandom::fill(&mut buf).map_err(|e| Error::Refused(format!("no randomness: {e}")))?;
    Ok(buf)
}

/// A 256-bit secret, base64url without padding (43 characters).
pub fn new_secret() -> Result<String> {
    Ok(BASE64URL_NOPAD.encode(&random_bytes(32)?))
}

pub fn sha256(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

pub fn sha256_hex(s: &str) -> String {
    HEXLOWER.encode(&sha256(s.as_bytes()))
}

pub fn b64url(data: &[u8]) -> String {
    BASE64URL_NOPAD.encode(data)
}

pub fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    BASE64URL_NOPAD.decode(s.trim_end_matches('=').as_bytes()).ok()
}

/// A Google Calendar event id for a task: the task's UUID bytes in
/// lowercase base32hex (RFC 4648), so a retry never makes a duplicate and
/// the id uses only the characters Google allows (a to v, 0 to 9).
pub fn event_id_for_task(task_id: &str) -> String {
    match uuid::Uuid::parse_str(task_id) {
        Ok(u) => BASE32HEX_NOPAD.encode(u.as_bytes()).to_ascii_lowercase(),
        // Not a UUID (never in Crewline's own data): hash it instead.
        Err(_) => BASE32HEX_NOPAD.encode(&sha256(task_id.as_bytes())[..20]).to_ascii_lowercase(),
    }
}

pub fn date(s: &str) -> Option<NaiveDate> {
    if s.len() < 10 {
        return None;
    }
    NaiveDate::parse_from_str(&s[..10], "%Y-%m-%d").ok()
}

/// Today where this computer is (as the task service decides done dates).
pub fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

/// A CSV cell that a spreadsheet will never run as a formula.
pub fn safe_cell(s: &str) -> String {
    match s.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t' | '\r') => format!("'{s}"),
        _ => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_ids_are_base32hex_and_stable() {
        let id = "01936f4e-8a2b-7c3d-9e4f-5a6b7c8d9e0f";
        let a = event_id_for_task(id);
        assert_eq!(a, event_id_for_task(id));
        assert_eq!(a.len(), 26);
        assert!(a.chars().all(|c| c.is_ascii_digit() || ('a'..='v').contains(&c)), "{a}");
    }

    #[test]
    fn formulas_are_neutralised() {
        assert_eq!(safe_cell("=SUM(A1)"), "'=SUM(A1)");
        assert_eq!(safe_cell("-1"), "'-1");
        assert_eq!(safe_cell("Plain"), "Plain");
    }
}
