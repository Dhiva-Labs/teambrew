//! The admin key of an office LAN box (docs/OFFICE-SERVER.md): the setup
//! token's form for a box reached by IP. `crewline init --lan` prints it
//! once; the owner pastes it into the desktop app's "Join a team, I'm
//! setting up this server" (or a browser's /setup-server#token=...).
//!
//! - kept as a SHA-256 hash in `<data>/admin-key`, never in plain text
//! - works once: creating the owner removes it
//! - expires [`TTL_DAYS`] after it was made
//! - a new one (`crewline admin-key`) replaces the old one, and removes any
//!   plain setup token, so only one way in is live at a time

use std::path::Path;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use super::crypto;
use crate::config;
use crate::error::Result;

pub const FILE: &str = "admin-key";
pub const TTL_DAYS: i64 = 7;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Stored {
    sha256: String,
    created_at: String,
    expires_at: String,
}

/// A newly made admin key: shown once, then only its hash is kept.
#[derive(Debug, Clone)]
pub struct Issued {
    pub key: String,
    pub expires_at: String,
}

/// Why a given key does not open setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// No admin key is live here (never made, or already used).
    None,
    /// A key is live, but this is not it.
    Wrong,
    /// The key was right but ran out at this time.
    Expired(String),
}

impl Refusal {
    /// What a person sees. `owner_ready`: the server already has an owner.
    pub fn message(&self, owner_ready: bool) -> String {
        if owner_ready {
            return "This admin key was already used: the server has an owner. Sign in instead, or ask the owner \
                    for an invite link."
                .into();
        }
        match self {
            Refusal::None => "This server has no admin key waiting. On the server, run `crewline admin-key` for a \
                              new one."
                .into(),
            Refusal::Wrong => "That admin key is not right. Check it was pasted whole, or run `crewline admin-key` \
                               on the server for a new one."
                .into(),
            Refusal::Expired(at) => {
                format!("This admin key expired at {at}. On the server, run `crewline admin-key` for a new one.")
            }
        }
    }
}

fn read(dir: &Path) -> Option<Stored> {
    let s = std::fs::read_to_string(dir.join(FILE)).ok()?;
    serde_json::from_str(&s).ok()
}

fn iso(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Makes a new admin key, replacing any older one and any plain setup token.
pub fn issue(dir: &Path) -> Result<Issued> {
    issue_at(dir, Utc::now())
}

pub fn issue_at(dir: &Path, now: DateTime<Utc>) -> Result<Issued> {
    let key = crypto::new_token();
    let expires_at = iso(now + Duration::days(TTL_DAYS));
    let stored = Stored { sha256: crypto::sha256_hex(&key), created_at: iso(now), expires_at: expires_at.clone() };
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec_pretty(&stored)?)?;
    config::tighten_file(&tmp)?;
    std::fs::rename(&tmp, dir.join(FILE))?;
    super::serve::remove_setup_token(dir);
    Ok(Issued { key, expires_at })
}

/// Does `given` open setup now?
pub fn check(dir: &Path, given: &str) -> std::result::Result<(), Refusal> {
    check_at(dir, given, Utc::now())
}

pub fn check_at(dir: &Path, given: &str, now: DateTime<Utc>) -> std::result::Result<(), Refusal> {
    let Some(s) = read(dir) else { return Err(Refusal::None) };
    let given = given.trim();
    if !crypto::token_shape_ok(given) || !crypto::same(&crypto::sha256_hex(given), &s.sha256) {
        return Err(Refusal::Wrong);
    }
    match DateTime::parse_from_rfc3339(&s.expires_at) {
        Ok(t) if now < t.with_timezone(&Utc) => Ok(()),
        _ => Err(Refusal::Expired(s.expires_at)),
    }
}

/// Is a key waiting (made, not used, not expired)? Answers its expiry.
pub fn live(dir: &Path) -> Option<String> {
    let s = read(dir)?;
    let t = DateTime::parse_from_rfc3339(&s.expires_at).ok()?;
    (Utc::now() < t.with_timezone(&Utc)).then_some(s.expires_at)
}

/// SHA-256 of some bytes (a certificate's DER, for the browser check).
pub fn sha256(b: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    sha2::Sha256::digest(b).to_vec()
}

/// Removes the key: it has been used.
pub fn consume(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(FILE));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashed_at_rest_and_checked() {
        let d = tempfile::tempdir().unwrap();
        let k = issue(d.path()).unwrap();
        let on_disk = std::fs::read_to_string(d.path().join(FILE)).unwrap();
        assert!(!on_disk.contains(&k.key), "the key itself is never stored");
        assert!(on_disk.contains(&crypto::sha256_hex(&k.key)));
        assert_eq!(check(d.path(), &k.key), Ok(()));
        assert_eq!(check(d.path(), &format!(" {} ", k.key)), Ok(()), "pasted with spaces");
        assert_eq!(check(d.path(), "not-the-right-admin-key-at-all"), Err(Refusal::Wrong));
        assert_eq!(check(d.path(), ""), Err(Refusal::Wrong));
        assert!(live(d.path()).is_some());
    }

    #[test]
    fn expires_after_seven_days() {
        let d = tempfile::tempdir().unwrap();
        let t0 = Utc::now();
        let k = issue_at(d.path(), t0).unwrap();
        assert_eq!(check_at(d.path(), &k.key, t0 + Duration::days(6)), Ok(()));
        assert!(matches!(check_at(d.path(), &k.key, t0 + Duration::days(7)), Err(Refusal::Expired(_))));
        let old = issue_at(d.path(), t0 - Duration::days(8)).unwrap();
        assert!(live(d.path()).is_none());
        let msg = check(d.path(), &old.key).unwrap_err().message(false);
        assert!(msg.contains("expired") && msg.contains("crewline admin-key"), "{msg}");
    }

    #[test]
    fn a_new_key_replaces_the_old_and_the_setup_token() {
        let d = tempfile::tempdir().unwrap();
        super::super::serve::setup_token(d.path(), false).unwrap();
        let first = issue(d.path()).unwrap();
        assert!(super::super::serve::read_setup_token(d.path()).is_none(), "the plain setup token is gone");
        let second = issue(d.path()).unwrap();
        assert_ne!(first.key, second.key);
        assert_eq!(check(d.path(), &first.key), Err(Refusal::Wrong));
        assert_eq!(check(d.path(), &second.key), Ok(()));
    }

    #[test]
    fn single_use() {
        let d = tempfile::tempdir().unwrap();
        let k = issue(d.path()).unwrap();
        consume(d.path());
        assert_eq!(check(d.path(), &k.key), Err(Refusal::None));
        assert!(Refusal::None.message(true).contains("already used"));
        assert!(live(d.path()).is_none());
    }
}
