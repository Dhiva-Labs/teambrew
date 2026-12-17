//! The release key's public half (plan, 9.7: "a dedicated release key, kept
//! offline and separate from the Android and Store keys").
//!
//! It verifies the update check's signed file and the `SHA256SUMS.sig`
//! published with every release. Until the owner makes the real key and
//! puts its public half here, builds have no key and the update check stays
//! off: it never falls back to the development key the tests use
//! (`crates/core/tests/data/release-dev.pub`), whose private half is in the
//! repository.
//!
//! To make the real key (docs/RELEASING.md), on an offline machine:
//!
//! ```text
//! scripts/release-keygen.sh ~/crewline-release-key
//! ```
//!
//! It prints the 64 hex characters to paste below, as
//! `Some("…")`. The public half is not a secret.

/// The release key's public half, 32 bytes as 64 hex characters.
pub const RELEASE_PUBLIC_KEY_HEX: Option<&str> = None;

/// The key this build trusts, if it has one.
pub fn public_key() -> Option<[u8; 32]> {
    RELEASE_PUBLIC_KEY_HEX.and_then(key_from_hex)
}

/// 64 hex characters as a 32-byte key.
pub fn key_from_hex(s: &str) -> Option<[u8; 32]> {
    let bytes = hex_decode(s.trim())?;
    bytes.try_into().ok()
}

pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| s.get(i..i + 2).and_then(|b| u8::from_str_radix(b, 16).ok())).collect()
}

pub fn hex_encode(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        assert_eq!(hex_decode("00ff10Ab"), Some(vec![0, 255, 16, 171]));
        assert_eq!(hex_encode(&[0, 255, 16, 171]), "00ff10ab");
        assert_eq!(hex_decode("abc"), None);
        assert_eq!(hex_decode("zz"), None);
        assert!(key_from_hex(&"ab".repeat(32)).is_some());
        assert!(key_from_hex(&"ab".repeat(31)).is_none());
    }
}
