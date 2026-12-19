//! A deliberately strict URL reader for the three kinds of URL the engine
//! handles: client ids (client metadata document URLs), redirect URIs, and
//! this server's own public address. It accepts only plain ASCII http(s)
//! URLs and refuses anything unusual (user info, fragments, backslashes,
//! bad percent-escapes, odd hosts), rather than guessing what a browser or
//! resolver would make of it.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

/// The longest URL any of these may be.
pub const MAX_URL: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Host {
    /// A DNS name, lowercased.
    Domain(String),
    V4(Ipv4Addr),
    V6(Ipv6Addr),
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Host::Domain(d) => f.write_str(d),
            Host::V4(ip) => write!(f, "{ip}"),
            Host::V6(ip) => write!(f, "[{ip}]"),
        }
    }
}

/// An http or https URL that passed [`WebUrl::parse`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebUrl {
    raw: String,
    https: bool,
    host: Host,
    port: Option<u16>,
    path: String,
    query: Option<String>,
}

impl WebUrl {
    /// Reads an absolute http or https URL. The scheme and host may be in
    /// any case (they are kept lowercased); everything else is kept as is.
    pub fn parse(s: &str) -> Result<WebUrl, String> {
        if s.is_empty() || s.len() > MAX_URL {
            return Err(format!("a URL is 1 to {MAX_URL} characters"));
        }
        if !s.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("the URL has spaces, control or non-ASCII characters".into());
        }
        if s.contains('#') {
            return Err("the URL has a fragment".into());
        }
        if s.contains('\\') {
            return Err("the URL has a backslash".into());
        }
        let lower = s.to_ascii_lowercase();
        let (https, rest) = if lower.starts_with("https://") {
            (true, &s[8..])
        } else if lower.starts_with("http://") {
            (false, &s[7..])
        } else {
            return Err("the URL is not http or https".into());
        };
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        if authority.contains('@') {
            return Err("the URL has a user name or password".into());
        }
        let (host, port) = parse_authority(authority)?;
        let (path, query) = match tail.find('?') {
            Some(i) => (&tail[..i], Some(tail[i + 1..].to_string())),
            None => (tail, None),
        };
        check_escapes(path)?;
        if let Some(q) = &query {
            check_escapes(q)?;
        }
        Ok(WebUrl { raw: s.to_string(), https, host, port, path: path.to_string(), query })
    }

    /// The URL exactly as given.
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    pub fn is_https(&self) -> bool {
        self.https
    }

    pub fn host(&self) -> &Host {
        &self.host
    }

    /// The port as written, if any.
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// The port to connect to.
    pub fn effective_port(&self) -> u16 {
        self.port.unwrap_or(if self.https { 443 } else { 80 })
    }

    /// The path, possibly empty; it starts with "/" otherwise.
    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// What an HTTP request line asks for: the path (or "/") and the query.
    pub fn request_target(&self) -> String {
        let path = if self.path.is_empty() { "/" } else { &self.path };
        match &self.query {
            Some(q) => format!("{path}?{q}"),
            None => path.to_string(),
        }
    }

    /// scheme://host[:port], lowercased, with the default port left out.
    pub fn origin(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        match self.port {
            Some(p) if p != if self.https { 443 } else { 80 } => format!("{scheme}://{}:{p}", self.host),
            _ => format!("{scheme}://{}", self.host),
        }
    }

    /// The URL with its scheme and host lowercased and a default port
    /// dropped, for comparing resource indicators (MCP accepts either case).
    pub fn normalized(&self) -> String {
        format!("{}{}", self.origin(), self.request_target_or_empty())
    }

    fn request_target_or_empty(&self) -> String {
        match &self.query {
            Some(q) => format!("{}?{q}", self.path),
            None => self.path.clone(),
        }
    }

    /// The host as people read it: "claude.ai", "127.0.0.1", "[::1]".
    pub fn host_text(&self) -> String {
        self.host.to_string()
    }

    /// A loopback redirect of a native app (RFC 8252, 7.3 and 8.3): plain
    /// http to localhost, 127.0.0.1 or [::1].
    pub fn is_loopback_http(&self) -> bool {
        !self.https
            && match &self.host {
                Host::Domain(d) => d == "localhost",
                Host::V4(ip) => *ip == Ipv4Addr::LOCALHOST,
                Host::V6(ip) => *ip == Ipv6Addr::LOCALHOST,
            }
    }

    /// Has a "." or ".." path segment, escaped or not.
    pub fn has_dot_segments(&self) -> bool {
        self.path.split('/').any(|seg| {
            let s = seg.to_ascii_lowercase().replace("%2e", ".");
            s == "." || s == ".."
        })
    }
}

fn check_escapes(s: &str) -> Result<(), String> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if !(b.get(i + 1).is_some_and(u8::is_ascii_hexdigit) && b.get(i + 2).is_some_and(u8::is_ascii_hexdigit)) {
                return Err("the URL has a broken %-escape".into());
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    Ok(())
}

fn parse_authority(a: &str) -> Result<(Host, Option<u16>), String> {
    if a.is_empty() {
        return Err("the URL has no host".into());
    }
    let (host_part, port_part) = if let Some(rest) = a.strip_prefix('[') {
        let close = rest.find(']').ok_or("the URL has an unclosed [ in its host")?;
        let inside = &rest[..close];
        let after = &rest[close + 1..];
        let ip: Ipv6Addr = inside.parse().map_err(|_| "the URL's [host] is not an IPv6 address".to_string())?;
        let port = match after {
            "" => None,
            p => Some(p.strip_prefix(':').ok_or("the URL has junk after its [host]")?),
        };
        return Ok((Host::V6(ip), parse_port(port)?));
    } else {
        match a.rfind(':') {
            Some(i) => (&a[..i], Some(&a[i + 1..])),
            None => (a, None),
        }
    };
    let port = parse_port(port_part)?;
    let host = host_part.to_ascii_lowercase();
    if host.contains(':') {
        return Err("write an IPv6 host in brackets".into());
    }
    // Digits and dots only: it must be a plain dotted-quad IPv4 address.
    // Short and octal forms ("127.1", "0177.0.0.1") are refused rather than
    // read the way a resolver might.
    if host.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        let ip: Ipv4Addr = host.parse().map_err(|_| "the URL's host is not a valid IPv4 address".to_string())?;
        if ip.to_string() != host {
            return Err("the URL's IPv4 host is not in plain dotted form".into());
        }
        return Ok((Host::V4(ip), port));
    }
    check_domain(&host)?;
    Ok((Host::Domain(host), port))
}

fn parse_port(p: Option<&str>) -> Result<Option<u16>, String> {
    match p {
        None => Ok(None),
        Some(p) => {
            if p.is_empty() || p.len() > 5 || !p.bytes().all(|c| c.is_ascii_digit()) {
                return Err("the URL's port is not a number".into());
            }
            let n: u32 = p.parse().map_err(|_| "the URL's port is not a number".to_string())?;
            if n == 0 || n > 65535 {
                return Err("the URL's port is out of range".into());
            }
            Ok(Some(n as u16))
        }
    }
}

/// A DNS name of letters, digits and hyphens, each label 1 to 63
/// characters, not starting or ending with a hyphen, 253 at most, with no
/// trailing dot, and a last label that starts with a letter (so nothing a
/// resolver could read as a number, such as "0x7f.1").
fn check_domain(host: &str) -> Result<(), String> {
    if host.len() > 253 {
        return Err("the URL's host name is too long".into());
    }
    let labels: Vec<&str> = host.split('.').collect();
    for l in &labels {
        if l.is_empty() || l.len() > 63 {
            return Err("the URL's host name has an empty or overlong part".into());
        }
        if !l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') || l.starts_with('-') || l.ends_with('-') {
            return Err("the URL's host name has characters a host name cannot have".into());
        }
    }
    let last = labels.last().expect("split yields one part");
    if !last.as_bytes()[0].is_ascii_alphabetic() {
        return Err("the URL's host name does not end in a name".into());
    }
    Ok(())
}

/// A client id: the URL of the client's metadata document (CIMD, section 3):
/// https, a path, no dot segments, no fragment, no user name or password.
pub fn check_client_id(s: &str) -> Result<WebUrl, String> {
    let u = WebUrl::parse(s)?;
    if !u.is_https() {
        return Err("a client_id URL must use https".into());
    }
    if u.path.len() < 2 {
        return Err("a client_id URL must have a path".into());
    }
    if u.has_dot_segments() {
        return Err("a client_id URL must not have . or .. segments".into());
    }
    Ok(u)
}

/// A redirect URI a client may list: https, or plain http to a loopback
/// address (MCP: "either localhost or HTTPS").
pub fn check_redirect_uri(s: &str) -> Result<WebUrl, String> {
    let u = WebUrl::parse(s)?;
    if !u.is_https() && !u.is_loopback_http() {
        return Err("a redirect URI must use https, or http to localhost, 127.0.0.1 or [::1]".into());
    }
    if u.path.is_empty() {
        return Err("a redirect URI must have a path".into());
    }
    if u.has_dot_segments() {
        return Err("a redirect URI must not have . or .. segments".into());
    }
    Ok(u)
}

/// Does a requested redirect URI match a registered one? Exactly, by simple
/// string comparison, except that a loopback http URI matches on any port
/// (RFC 8252, 7.3; Claude Code lists http://localhost/callback and
/// http://127.0.0.1/callback and picks a port per session). The host and
/// the path and query must still match exactly.
pub fn redirect_matches(registered: &WebUrl, requested: &WebUrl) -> bool {
    if registered.as_str() == requested.as_str() {
        return true;
    }
    registered.is_loopback_http()
        && requested.is_loopback_http()
        && registered.host == requested.host
        && registered.path == requested.path
        && registered.query == requested.query
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_plain_urls() {
        let u = WebUrl::parse("https://Claude.AI/oauth/mcp-oauth-client-metadata").unwrap();
        assert_eq!(u.host(), &Host::Domain("claude.ai".into()));
        assert_eq!(u.origin(), "https://claude.ai");
        assert_eq!(u.request_target(), "/oauth/mcp-oauth-client-metadata");
        let u = WebUrl::parse("http://127.0.0.1:3118/callback?x=1").unwrap();
        assert!(u.is_loopback_http());
        assert_eq!(u.effective_port(), 3118);
        assert_eq!(u.query(), Some("x=1"));
        let u = WebUrl::parse("http://[::1]:80/cb").unwrap();
        assert_eq!(u.origin(), "http://[::1]");
        assert!(u.is_loopback_http());
        assert_eq!(
            WebUrl::parse("HTTPS://Plan.Example.com:443/mcp").unwrap().normalized(),
            "https://plan.example.com/mcp"
        );
    }

    #[test]
    fn refuses_tricks() {
        for bad in [
            "https://user:pw@claude.ai/x",
            "https://claude.ai@evil.example/x",
            "https://claude.ai/x#frag",
            "https://claude.ai\\@evil.example/x",
            "https://claude.ai/x y",
            "https://cläude.ai/x",
            "ftp://claude.ai/x",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https:///x",
            "https://:443/x",
            "https://claude.ai:/x",
            "https://claude.ai:0/x",
            "https://claude.ai:65536/x",
            "https://claude.ai:+443/x",
            "https://127.1/x",
            "https://0177.0.0.1/x",
            "https://0x7f.0.0.1/x",
            "https://2130706433/x",
            "https://claude.ai./x",
            "https://-claude.ai/x",
            "https://claude..ai/x",
            "https://claude_ai.com/x",
            "https://[::1/x",
            "https://[::1]x/x",
            "https://::1/x",
            "https://claude.ai/%zz",
            "https://claude.ai/%2",
        ] {
            assert!(WebUrl::parse(bad).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn client_ids() {
        assert!(check_client_id("https://claude.ai/oauth/claude-code-client-metadata").is_ok());
        assert!(check_client_id("http://claude.ai/oauth/x").is_err());
        assert!(check_client_id("https://claude.ai").is_err());
        assert!(check_client_id("https://claude.ai/").is_err());
        assert!(check_client_id("https://claude.ai/a/../b").is_err());
        assert!(check_client_id("https://claude.ai/a/%2e%2E/b").is_err());
        assert!(check_client_id("https://claude.ai/./b").is_err());
    }

    #[test]
    fn redirect_uris_and_matching() {
        assert!(check_redirect_uri("http://evil.example/cb").is_err());
        assert!(check_redirect_uri("http://localhost.evil.example/cb").is_err());
        assert!(check_redirect_uri("http://127.0.0.2/cb").is_err());
        assert!(check_redirect_uri("myapp://cb").is_err());
        assert!(check_redirect_uri("https://claude.ai/api/mcp/auth_callback").is_ok());
        let reg = check_redirect_uri("http://localhost/callback").unwrap();
        let ok = check_redirect_uri("http://localhost:3118/callback").unwrap();
        assert!(redirect_matches(&reg, &ok));
        for bad in [
            "http://localhost:3118/callback2",
            "http://localhost:3118/callback/",
            "http://localhost:3118/callback?x=1",
            "http://127.0.0.1:3118/callback",
            "https://localhost:3118/callback",
        ] {
            let req = check_redirect_uri(bad).unwrap();
            assert!(!redirect_matches(&reg, &req), "{bad} should not match {}", reg.as_str());
        }
        let reg = check_redirect_uri("https://claude.ai/api/mcp/auth_callback").unwrap();
        for bad in [
            "https://claude.ai/api/mcp/auth_callback/",
            "https://claude.ai:8443/api/mcp/auth_callback",
            "https://claude.ai/api/mcp/auth_callback?x",
        ] {
            assert!(!redirect_matches(&reg, &check_redirect_uri(bad).unwrap()), "{bad}");
        }
        assert!(redirect_matches(&reg, &check_redirect_uri("https://claude.ai/api/mcp/auth_callback").unwrap()));
    }
}
