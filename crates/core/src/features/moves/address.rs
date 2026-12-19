//! Server and team addresses, parsed strictly by hand: https only, except
//! plain http on this computer's own loopback (a test server, or a server
//! on the same machine). No user names or passwords in an address.

use crate::error::{Result, invalid};

/// A checked address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    /// scheme://host[:port], lower case, default port dropped.
    pub origin: String,
    /// The origin with the path, query and fragment as typed (an invite link
    /// keeps its `#token=`).
    pub url: String,
}

fn is_loopback(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "[::1]"
}

fn host_ok(host: &str) -> bool {
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return !inner.is_empty() && inner.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.');
    }
    !host.is_empty()
        && host.len() <= 253
        && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['-'])
        && !host.contains("..")
}

/// Parses an address as people type it: `plan.example.com`,
/// `https://plan.example.com/`, or an invite link.
pub fn parse(input: &str) -> Result<Address> {
    let s = input.trim();
    if s.is_empty() {
        return Err(invalid("Type the server's address, for example plan.example.com"));
    }
    if s.len() > 2048 || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid("That address has spaces or other characters an address cannot have"));
    }
    let (scheme, rest) = match s.split_once("://") {
        Some((sc, rest)) => (sc.to_ascii_lowercase(), rest),
        None => ("https".to_string(), s),
    };
    if scheme != "https" && scheme != "http" {
        return Err(invalid("A team address starts with https://"));
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if authority.contains('@') {
        return Err(invalid("An address cannot hold a user name or password"));
    }
    let (host, port) = match authority.rfind(':') {
        Some(i) if !authority[i..].contains(']') => (&authority[..i], Some(&authority[i + 1..])),
        _ => (authority, None),
    };
    let host = host.to_ascii_lowercase();
    if !host_ok(&host) {
        return Err(invalid("That is not a server address"));
    }
    let port = match port {
        None => None,
        Some(p) => match p.parse::<u16>() {
            Ok(n) if n > 0 && p.chars().all(|c| c.is_ascii_digit()) => Some(n),
            _ => return Err(invalid("The port in that address is not a number from 1 to 65535")),
        },
    };
    if scheme == "http" && !is_loopback(&host) {
        return Err(invalid(
            "Crewline joins teams only over https://. Plain http:// works only for a server on this computer.",
        ));
    }
    let default_port = if scheme == "https" { 443 } else { 80 };
    let origin = match port {
        Some(p) if p != default_port => format!("{scheme}://{host}:{p}"),
        _ => format!("{scheme}://{host}"),
    };
    let tail = if tail.is_empty() { "/" } else { tail };
    let tail = if tail.starts_with('/') { tail.to_string() } else { format!("/{tail}") };
    Ok(Address { url: format!("{origin}{tail}"), origin })
}

/// The address shown in "Kept on" and messages: the host, without the scheme.
pub fn display_host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    rest.trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_addresses_become_https_origins() {
        let a = parse("Plan.Example.com").unwrap();
        assert_eq!(a.origin, "https://plan.example.com");
        assert_eq!(a.url, "https://plan.example.com/");
        let a = parse("https://plan.example.com:443/invite#token=abc").unwrap();
        assert_eq!(a.origin, "https://plan.example.com");
        assert_eq!(a.url, "https://plan.example.com/invite#token=abc");
        assert_eq!(parse("https://10.0.0.5:8443").unwrap().origin, "https://10.0.0.5:8443");
        assert_eq!(parse("http://127.0.0.1:27125/").unwrap().origin, "http://127.0.0.1:27125");
        assert_eq!(parse("https://[fd00::1]:9000/x").unwrap().origin, "https://[fd00::1]:9000");
    }

    #[test]
    fn bad_addresses_are_refused() {
        for bad in [
            "",
            "http://plan.example.com",
            "ftp://plan.example.com",
            "javascript:alert(1)",
            "https://user:pw@plan.example.com",
            "https://plan example.com",
            "https://-bad.example",
            "https://a..b",
            "https://plan.example.com:0",
            "https://plan.example.com:99999",
            "https://plan.example.com:x",
            "file:///etc/passwd",
            "https://",
        ] {
            assert!(parse(bad).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn display_drops_the_scheme() {
        assert_eq!(display_host("https://plan.example.com"), "plan.example.com");
        assert_eq!(display_host("http://127.0.0.1:27125/"), "127.0.0.1:27125");
    }
}
