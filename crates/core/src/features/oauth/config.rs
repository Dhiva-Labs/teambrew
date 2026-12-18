//! What the engine needs to know about the server it runs on, and the
//! refusal that keeps it off anything but a server on public HTTPS (D9:
//! a LAN host's /mcp keeps personal tokens only).

use std::net::IpAddr;
use std::time::Duration;

use super::ssrf::{is_private_name, is_public_ip};
use super::url::{Host, WebUrl};
use crate::error::{Error, Result};

/// The path of the protected resource on this server.
pub const MCP_PATH: &str = "/mcp";

/// The scopes this server knows. "write" implies "read".
pub const SCOPE_READ: &str = "read";
pub const SCOPE_WRITE: &str = "write";
/// Accepted in a request and ignored: refresh tokens are always issued.
pub const SCOPE_OFFLINE: &str = "offline_access";

#[derive(Clone, Debug)]
pub struct OAuthConfig {
    /// The server's public origin, "https://plan.example.com": the issuer.
    pub issuer: String,
    /// The protected resource, issuer + "/mcp". Tokens are bound to it.
    pub mcp_url: String,
    /// How long an authorization code lives.
    pub code_ttl: Duration,
    /// How long a consent page stays answerable.
    pub request_ttl: Duration,
    /// How long an access token lives.
    pub access_ttl: Duration,
    /// How long a refresh token lives unused; each refresh starts it again.
    pub refresh_ttl: Duration,
    /// A refresh token presented again this soon after it was rotated, by
    /// the same client and before its successor was used, is the client
    /// racing itself (two workers refreshing at once, or a retry): it is
    /// refused, but the grant is not revoked. Any other reuse revokes the
    /// grant. Zero turns the window off.
    pub refresh_reuse_grace: Duration,
    /// A non-loopback redirect URI must share the client id's origin
    /// (claude.ai's document is on claude.ai and sends people back to
    /// claude.ai). On by default.
    pub same_origin_redirects: bool,
    /// When set, only client ids on these hosts are fetched at all
    /// ("claude.ai", for example). None takes any public https client id.
    pub client_hosts: Option<Vec<String>>,
}

impl OAuthConfig {
    /// The engine's settings for the server whose public address is
    /// `public_url`. Refused unless it is an https origin on a public name
    /// or address: OAuth is for servers on public HTTPS (plan 11.4, D9).
    pub fn new(public_url: &str) -> Result<OAuthConfig> {
        let refuse = |why: &str| {
            Error::Refused(format!(
                "OAuth for /mcp needs the server's public https address ({why}). \
                 A LAN host or a server on plain http keeps personal tokens only."
            ))
        };
        let trimmed = public_url.trim().trim_end_matches('/');
        let u = WebUrl::parse(trimmed).map_err(|e| refuse(&e))?;
        if !u.is_https() {
            return Err(refuse("it is not https"));
        }
        if !u.path().is_empty() || u.query().is_some() {
            return Err(refuse("give the origin only, such as https://plan.example.com, with no path"));
        }
        match u.host() {
            Host::Domain(d) if is_private_name(d) => return Err(refuse("it is a local or private name")),
            Host::V4(ip) if !is_public_ip(IpAddr::V4(*ip)) => return Err(refuse("it is a private address")),
            Host::V6(ip) if !is_public_ip(IpAddr::V6(*ip)) => return Err(refuse("it is a private address")),
            _ => {}
        }
        let issuer = u.origin();
        Ok(OAuthConfig {
            mcp_url: format!("{issuer}{MCP_PATH}"),
            issuer,
            code_ttl: Duration::from_secs(120),
            request_ttl: Duration::from_secs(600),
            access_ttl: Duration::from_secs(3600),
            refresh_ttl: Duration::from_secs(30 * 24 * 3600),
            refresh_reuse_grace: Duration::from_secs(30),
            same_origin_redirects: true,
            client_hosts: None,
        })
    }

    pub fn authorization_endpoint(&self) -> String {
        format!("{}/oauth/authorize", self.issuer)
    }

    pub fn token_endpoint(&self) -> String {
        format!("{}/oauth/token", self.issuer)
    }

    pub fn revocation_endpoint(&self) -> String {
        format!("{}/oauth/revoke", self.issuer)
    }

    /// Where the protected resource metadata lives (RFC 9728, 3.1: the
    /// well-known name inserted before the resource's path).
    pub fn resource_metadata_url(&self) -> String {
        format!("{}/.well-known/oauth-protected-resource{MCP_PATH}", self.issuer)
    }

    /// The host people see for this server.
    pub fn host(&self) -> &str {
        self.issuer.trim_start_matches("https://")
    }

    /// Is `resource` this server's /mcp? Scheme and host in any case, as MCP
    /// asks servers to accept; the path exactly.
    pub fn is_our_resource(&self, resource: &str) -> bool {
        WebUrl::parse(resource).is_ok_and(|u| u.is_https() && u.normalized() == self.mcp_url)
    }
}

/// The scope a client asked for, as one of the two levels this server has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Read,
    ReadWrite,
}

impl Level {
    pub fn scope(self) -> &'static str {
        match self {
            Level::Read => "read",
            Level::ReadWrite => "read write",
        }
    }

    /// The access an ApiToken row would have.
    pub fn access(self) -> &'static str {
        match self {
            Level::Read => "read_only",
            Level::ReadWrite => "read_write",
        }
    }

    pub fn from_scope(s: &str) -> Option<Level> {
        match s {
            "read" => Some(Level::Read),
            "read write" => Some(Level::ReadWrite),
            _ => None,
        }
    }
}

/// Reads a scope parameter. None (absent) asks for everything this server
/// offers, as MCP clients do with `scopes_supported`; "write" includes
/// read; "offline_access" is ignored. An unknown scope is an error.
pub fn parse_scope(scope: Option<&str>) -> std::result::Result<Level, String> {
    let Some(s) = scope else {
        return Ok(Level::ReadWrite);
    };
    let mut read = false;
    let mut write = false;
    for part in s.split(' ').filter(|p| !p.is_empty()) {
        match part {
            SCOPE_READ => read = true,
            SCOPE_WRITE => write = true,
            SCOPE_OFFLINE => {}
            other => return Err(format!("unknown scope \"{}\"", other.chars().take(40).collect::<String>())),
        }
    }
    Ok(match (read, write) {
        (_, true) => Level::ReadWrite,
        (true, false) => Level::Read,
        // Only offline_access, or blank: as if no scope was given.
        (false, false) => Level::ReadWrite,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_https_only() {
        let c = OAuthConfig::new("https://plan.example.com/").unwrap();
        assert_eq!(c.issuer, "https://plan.example.com");
        assert_eq!(c.mcp_url, "https://plan.example.com/mcp");
        assert_eq!(c.resource_metadata_url(), "https://plan.example.com/.well-known/oauth-protected-resource/mcp");
        assert_eq!(OAuthConfig::new("HTTPS://Plan.Example.com:443").unwrap().issuer, "https://plan.example.com");
        assert_eq!(
            OAuthConfig::new("https://plan.example.com:8443").unwrap().mcp_url,
            "https://plan.example.com:8443/mcp"
        );
        for bad in [
            "http://plan.example.com",
            "https://192.168.1.20:47100",
            "https://10.0.0.5",
            "https://[fd00::5]",
            "https://127.0.0.1:8443",
            "https://crewbox.local",
            "https://localhost",
            "https://crewbox",
            "https://plan.example.com/crewline",
            "https://plan.example.com?x=1",
            "plan.example.com",
        ] {
            assert!(OAuthConfig::new(bad).is_err(), "{bad} must be refused");
        }
        assert!(c.is_our_resource("https://plan.example.com/mcp"));
        assert!(c.is_our_resource("HTTPS://PLAN.example.com/mcp"));
        assert!(!c.is_our_resource("https://plan.example.com/mcp/"));
        assert!(!c.is_our_resource("https://plan.example.com/MCP"));
        assert!(!c.is_our_resource("https://evil.example.com/mcp"));
        assert!(!c.is_our_resource("http://plan.example.com/mcp"));
    }

    #[test]
    fn scopes() {
        assert_eq!(parse_scope(None), Ok(Level::ReadWrite));
        assert_eq!(parse_scope(Some("read")), Ok(Level::Read));
        assert_eq!(parse_scope(Some("read write offline_access")), Ok(Level::ReadWrite));
        assert_eq!(parse_scope(Some("write")), Ok(Level::ReadWrite));
        assert_eq!(parse_scope(Some("offline_access")), Ok(Level::ReadWrite));
        assert!(parse_scope(Some("read admin")).is_err());
    }
}
