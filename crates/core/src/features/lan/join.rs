//! Joining a team on the local network (2.7, "Joining"): the invite link
//! and its QR code, the address QR code, and the typed-address fingerprint
//! check.
//!
//! The invite link carries everything after `#`, so it never reaches a
//! proxy or a log:
//!
//! ```text
//! https://<ip>:<port>/invite#t=<token>&ca=<CA SHA-256, base64url>&id=<instance_id>&alt=<other addresses>&n=<hostname>.local
//! ```

use std::net::IpAddr;

use qrcodegen::{QrCode, QrCodeEcc};

use super::pin::CaPin;
use crate::error::{Result, invalid};

/// A parsed or to-be-made invite link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteLink {
    /// The address teammates try first: an IP (or a configured name).
    pub host: String,
    pub port: u16,
    /// The single-use invite token (made and stored as a hash by the server
    /// slice). Empty for an address-only link.
    pub token: String,
    pub ca: CaPin,
    pub instance_id: String,
    /// The host's other addresses, tried in order.
    pub alt: Vec<String>,
    /// `<hostname>.local`, when the host has one.
    pub local_name: Option<String>,
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
pub fn pct(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

pub fn unpct(s: &str) -> Result<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = s.get(i + 1..i + 3).ok_or_else(|| invalid("bad percent escape"))?;
            out.push(u8::from_str_radix(h, 16).map_err(|_| invalid("bad percent escape"))?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| invalid("the link is not UTF-8"))
}

/// `host` as it goes in a URL: IPv6 in brackets.
pub fn url_host(host: &str) -> String {
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V6(v6)) => format!("[{v6}]"),
        _ => host.to_string(),
    }
}

/// The plain address link, for people who already have an account (the
/// Sharing panel's address QR code).
pub fn address_url(host: &str, port: u16) -> String {
    format!("https://{}:{port}/", url_host(host))
}

impl InviteLink {
    pub fn to_url(&self) -> String {
        let mut frag = vec![
            format!("t={}", pct(&self.token)),
            format!("ca={}", self.ca.to_b64url()),
            format!("id={}", pct(&self.instance_id)),
        ];
        if !self.alt.is_empty() {
            frag.push(format!("alt={}", self.alt.iter().map(|a| pct(a)).collect::<Vec<_>>().join(",")));
        }
        if let Some(n) = &self.local_name {
            frag.push(format!("n={}", pct(n)));
        }
        format!("https://{}:{}/invite#{}", url_host(&self.host), self.port, frag.join("&"))
    }

    /// Parses an invite link (pasted or scanned). Refuses anything but
    /// https, and a link without the CA fingerprint or the instance id.
    pub fn parse(url: &str) -> Result<InviteLink> {
        let url = url.trim();
        let rest = url.strip_prefix("https://").ok_or_else(|| invalid("an invite link starts with https://"))?;
        let (before, frag) = rest.split_once('#').ok_or_else(|| invalid("the link has lost its part after #"))?;
        let authority = before.split('/').next().unwrap_or("");
        let (host, port) = if let Some(r) = authority.strip_prefix('[') {
            let (h, p) = r.split_once("]:").ok_or_else(|| invalid("the link has no port"))?;
            (h.to_string(), p)
        } else {
            let (h, p) = authority.rsplit_once(':').ok_or_else(|| invalid("the link has no port"))?;
            (h.to_string(), p)
        };
        let port: u16 = port.parse().map_err(|_| invalid("the link's port is not a number"))?;
        if host.is_empty() {
            return Err(invalid("the link has no address"));
        }
        let mut token = String::new();
        let mut ca = None;
        let mut id = None;
        let mut alt = Vec::new();
        let mut n = None;
        for kv in frag.split('&').filter(|s| !s.is_empty()) {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            match k {
                "t" => token = unpct(v)?,
                "ca" => ca = Some(CaPin::from_b64url(v)?),
                "id" => id = Some(unpct(v)?),
                "alt" => alt = v.split(',').filter(|s| !s.is_empty()).map(unpct).collect::<Result<_>>()?,
                "n" => n = Some(unpct(v)?),
                _ => {}
            }
        }
        Ok(InviteLink {
            host,
            port,
            token,
            ca: ca.ok_or_else(|| invalid("the link has no CA fingerprint (ca=)"))?,
            instance_id: id.ok_or_else(|| invalid("the link has no instance id (id=)"))?,
            alt,
            local_name: n,
        })
    }

    /// Every address to try, in order: the main one, the alternatives, then
    /// `<hostname>.local`.
    pub fn candidates(&self) -> Vec<String> {
        let mut v = vec![self.host.clone()];
        v.extend(self.alt.iter().cloned());
        v.extend(self.local_name.iter().cloned());
        v.dedup();
        v
    }
}

/// A QR code as a standalone SVG (medium error correction, four-module
/// quiet zone, one path).
pub fn qr_svg(text: &str) -> Result<String> {
    let qr = QrCode::encode_text(text, QrCodeEcc::Medium).map_err(|_| invalid("too long for a QR code"))?;
    let border = 4;
    let size = qr.size() + border * 2;
    let mut path = String::new();
    for y in 0..qr.size() {
        for x in 0..qr.size() {
            if qr.get_module(x, y) {
                path.push_str(&format!("M{},{}h1v1h-1z", x + border, y + border));
            }
        }
    }
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" shape-rendering=\"crispEdges\">\
<rect width=\"100%\" height=\"100%\" fill=\"#ffffff\"/><path d=\"{path}\" fill=\"#000000\"/></svg>"
    ))
}

/// The typed-address check: after the person compares the fingerprint the
/// app shows with the host's Sharing panel (or `crewline tls show-ca` on a
/// LAN box), they confirm, or type what the host shows. The app pins the
/// full hash only on a match.
pub fn confirm_typed_fingerprint(probed: CaPin, typed: Option<&str>, confirmed: bool) -> Result<CaPin> {
    if let Some(t) = typed {
        if probed.display_matches(t) {
            return Ok(probed);
        }
        return Err(invalid(format!(
            "The fingerprint does not match: this address shows {}. Do not join; check the address.",
            probed.display()
        )));
    }
    if confirmed { Ok(probed) } else { Err(invalid("Compare the fingerprint with the host first.")) }
}
