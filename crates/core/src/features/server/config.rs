//! Server configuration (plan, 9.2 and 9.4): the required public address,
//! the bind address, trusted proxies and the plain-http override. Settings
//! that could lock you out live here, never in the web UI.

use std::net::{IpAddr, SocketAddr};

use crate::error::{Error, Result};

/// One trusted proxy: an address or a CIDR range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Net {
    pub addr: IpAddr,
    pub prefix: u8,
}

impl Net {
    pub fn parse(s: &str) -> Result<Net> {
        let s = s.trim();
        let (a, p) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let addr: IpAddr = a.parse().map_err(|_| Error::Invalid(format!("{s:?} is not an IP address or range")))?;
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match p {
            Some(p) => p
                .parse::<u8>()
                .ok()
                .filter(|n| *n <= max)
                .ok_or_else(|| Error::Invalid(format!("{s:?}: the prefix length must be 0 to {max}")))?,
            None => max,
        };
        Ok(Net { addr, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = canonical(ip);
        match (self.addr, ip) {
            (IpAddr::V4(n), IpAddr::V4(a)) => {
                let mask = if self.prefix == 0 { 0 } else { u32::MAX << (32 - self.prefix as u32) };
                (u32::from(n) & mask) == (u32::from(a) & mask)
            }
            (IpAddr::V6(n), IpAddr::V6(a)) => {
                let mask = if self.prefix == 0 { 0 } else { u128::MAX << (128 - self.prefix as u32) };
                (u128::from(n) & mask) == (u128::from(a) & mask)
            }
            _ => false,
        }
    }
}

/// An IPv4 address mapped into IPv6 compares as IPv4.
pub fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// As given, without a trailing slash: `https://plan.example.com`.
    pub public_url: String,
    pub https: bool,
    /// The Host header every request must carry: `plan.example.com` or
    /// `127.0.0.1:8080` (the port only when it is not the scheme's default).
    pub authority: String,
    /// `scheme://authority`, the only Origin accepted.
    pub origin: String,
    pub host: String,
    pub bind: SocketAddr,
    pub trusted_proxies: Vec<Net>,
    pub allow_insecure_http: bool,
    /// The hour (UTC) of the nightly backup.
    pub backup_hour: u32,
}

pub struct Input<'a> {
    pub public_url: Option<&'a str>,
    pub bind: Option<&'a str>,
    pub trusted_proxies: Option<&'a str>,
    pub allow_insecure_http: bool,
    pub backup_hour: Option<u32>,
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    h.eq_ignore_ascii_case("localhost") || h.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Checks the public address the way the server starts (plan, 9.3 step 1):
/// required; https, or http only on loopback or with the override.
pub fn parse_public_url(raw: Option<&str>, allow_insecure_http: bool) -> Result<(String, bool, String, String)> {
    let raw = raw.map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| {
        Error::Refused(
            "A team server needs its public address. Set TEAMBREW_PUBLIC_URL (or --public-url), \
             for example https://plan.example.com"
                .into(),
        )
    })?;
    let u =
        url::Url::parse(raw).map_err(|e| Error::Refused(format!("The public address {raw:?} is not a URL: {e}")))?;
    let https = match u.scheme() {
        "https" => true,
        "http" => false,
        s => return Err(Error::Refused(format!("The public address must start with https:// (got {s}://)"))),
    };
    if u.path() != "/" || u.query().is_some() || u.fragment().is_some() || !u.username().is_empty() {
        return Err(Error::Refused(
            "The public address is just the scheme and host, like https://plan.example.com (no path)".into(),
        ));
    }
    let host = u.host_str().ok_or_else(|| Error::Refused("The public address has no host".into()))?.to_string();
    if !https && !is_loopback_host(&host) && !allow_insecure_http {
        return Err(Error::Refused(format!(
            "The public address {raw} is plain http. Passwords and cookies would cross the network \
             unencrypted. Use https://, or http on 127.0.0.1 or localhost for one person on this machine, \
             or set TEAMBREW_ALLOW_INSECURE_HTTP=true for a LAN you trust."
        )));
    }
    let authority = match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.clone(),
    };
    let origin = format!("{}://{authority}", u.scheme());
    Ok((origin.clone(), https, authority, host))
}

impl ServerConfig {
    pub fn from_input(i: &Input<'_>) -> Result<ServerConfig> {
        let (public_url, https, authority, host) = parse_public_url(i.public_url, i.allow_insecure_http)?;
        let bind_raw = i.bind.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("127.0.0.1:8080");
        let bind: SocketAddr = bind_raw.parse().map_err(|_| {
            Error::Refused(format!("The bind address {bind_raw:?} is not host:port, like 0.0.0.0:8080"))
        })?;
        let trusted_proxies = i
            .trusted_proxies
            .unwrap_or("")
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .map(Net::parse)
            .collect::<Result<Vec<_>>>()?;
        let backup_hour = i.backup_hour.unwrap_or(3);
        if backup_hour > 23 {
            return Err(Error::Refused("The backup hour is 0 to 23 (UTC)".into()));
        }
        Ok(ServerConfig {
            origin: public_url.clone(),
            public_url,
            https,
            authority,
            host,
            bind,
            trusted_proxies,
            allow_insecure_http: i.allow_insecure_http,
            backup_hour,
        })
    }

    /// A config for tests and tools: loopback http on `port`.
    pub fn loopback(port: u16) -> ServerConfig {
        ServerConfig::from_input(&Input {
            public_url: Some(&format!("http://127.0.0.1:{port}")),
            bind: Some(&format!("127.0.0.1:{port}")),
            trusted_proxies: None,
            allow_insecure_http: false,
            backup_hour: None,
        })
        .expect("loopback config")
    }

    pub fn is_trusted(&self, ip: IpAddr) -> bool {
        self.trusted_proxies.iter().any(|n| n.contains(ip))
    }

    /// Plain http that is not just this machine: admins see a lasting warning.
    pub fn insecure(&self) -> bool {
        !self.https && !is_loopback_host(&self.host)
    }

    pub fn link(&self, path_and_fragment: &str) -> String {
        format!("{}{path_and_fragment}", self.public_url)
    }
}

/// The client's address: the peer, or, when the peer is a trusted proxy,
/// the rightmost address in X-Forwarded-For that is not a trusted proxy.
/// Returns the address and whether it came through a trusted proxy.
pub fn client_ip(cfg: &ServerConfig, peer: Option<IpAddr>, xff: Option<&str>) -> (Option<IpAddr>, bool) {
    let Some(peer) = peer.map(canonical) else { return (None, false) };
    if !cfg.is_trusted(peer) {
        return (Some(peer), false);
    }
    let Some(xff) = xff else { return (Some(peer), false) };
    let mut last = peer;
    for part in xff.rsplit(',') {
        let Ok(ip) = part.trim().parse::<IpAddr>().map(canonical) else { break };
        last = ip;
        if !cfg.is_trusted(ip) {
            return (Some(ip), true);
        }
    }
    (Some(last), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(url: &str, insecure: bool, proxies: &str) -> Result<ServerConfig> {
        ServerConfig::from_input(&Input {
            public_url: Some(url),
            bind: None,
            trusted_proxies: Some(proxies),
            allow_insecure_http: insecure,
            backup_hour: None,
        })
    }

    #[test]
    fn the_public_address_is_required_and_https() {
        assert!(parse_public_url(None, false).is_err());
        assert!(parse_public_url(Some(""), false).is_err());
        let c = cfg("https://plan.example.com", false, "").unwrap();
        assert_eq!((c.authority.as_str(), c.origin.as_str()), ("plan.example.com", "https://plan.example.com"));
        let c = cfg("https://plan.example.com:8443/", false, "").unwrap();
        assert_eq!(c.authority, "plan.example.com:8443");
        assert!(cfg("http://plan.example.com", false, "").is_err());
        assert!(cfg("http://plan.example.com", true, "").unwrap().insecure());
        assert!(!cfg("http://127.0.0.1:8080", false, "").unwrap().insecure());
        assert!(cfg("http://localhost:8080", false, "").is_ok());
        assert!(cfg("http://[::1]:8080", false, "").is_ok());
        assert!(cfg("https://plan.example.com/teambrew", false, "").is_err());
        assert!(cfg("ftp://plan.example.com", false, "").is_err());
    }

    #[test]
    fn forwarded_addresses_are_trusted_only_from_proxies() {
        let c = cfg("https://p.example.com", false, "172.30.157.10, 10.0.0.0/8").unwrap();
        let proxy: IpAddr = "172.30.157.10".parse().unwrap();
        let stranger: IpAddr = "203.0.113.9".parse().unwrap();
        assert_eq!(client_ip(&c, Some(stranger), Some("1.2.3.4")), (Some(stranger), false));
        assert_eq!(client_ip(&c, Some(proxy), Some("1.2.3.4")), (Some("1.2.3.4".parse().unwrap()), true));
        // A client-supplied first entry is never believed past an untrusted hop.
        assert_eq!(
            client_ip(&c, Some(proxy), Some("6.6.6.6, 1.2.3.4, 10.1.1.1")),
            (Some("1.2.3.4".parse().unwrap()), true)
        );
        assert_eq!(client_ip(&c, Some(proxy), None), (Some(proxy), false));
        let mapped: IpAddr = "::ffff:172.30.157.10".parse().unwrap();
        assert!(c.is_trusted(mapped));
        assert!(Net::parse("10.0.0.0/33").is_err());
    }
}
