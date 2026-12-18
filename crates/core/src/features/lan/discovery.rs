//! Discovery (L2, 2.7): mdns-sd advertises `_crewline._tcp` with a short
//! instance id, the first 16 hex digits of the CA's SHA-256 and the
//! protocol version in TXT (the workspace name only if the owner allows
//! it, because the whole LAN reads TXT records). "Find teams on this
//! network" browses for it. Discovery never proves who a host is: the full
//! fingerprint is checked once TLS opens.
//!
//! Duplicate hosts: a host that sees another advertiser with its own
//! instance id asks it for a signed hello. Only a hello signed by this
//! host's own instance key with a higher epoch stops sharing; anything
//! unverified only shows "Another device on this network claims to be
//! <team> at <address>".

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use ring::digest;
use serde::Serialize;

use super::identity::{Epoch, EpochOrder, ProofOutcome, SignedHello, check_proof};
use crate::error::{Error, Result};

pub const SERVICE_TYPE: &str = "_crewline._tcp.local.";
pub const TXT_ID: &str = "id";
pub const TXT_CA: &str = "ca";
pub const TXT_VERSION: &str = "v";
pub const TXT_NAME: &str = "name";

/// The short instance id adverts carry: the first 12 hex digits of the
/// SHA-256 of the instance_id (UUIDv7's leading digits are a timestamp, so
/// a prefix of the id itself would collide for instances made together).
pub fn short_id(instance_id: &str) -> String {
    let d = digest::digest(&digest::SHA256, instance_id.as_bytes());
    data_encoding::HEXLOWER.encode(&d.as_ref()[..6])
}

/// One advert, ours or found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Advert {
    pub short_id: String,
    pub ca_hex16: String,
    pub version: u32,
    pub name: Option<String>,
    /// The mDNS host name, e.g. `asha-laptop.local.`.
    pub host: String,
    pub port: u16,
    pub addresses: Vec<IpAddr>,
}

impl Advert {
    pub fn txt(&self) -> Vec<(String, String)> {
        let mut t = vec![
            (TXT_ID.to_string(), self.short_id.clone()),
            (TXT_CA.to_string(), self.ca_hex16.clone()),
            (TXT_VERSION.to_string(), self.version.to_string()),
        ];
        if let Some(n) = &self.name {
            t.push((TXT_NAME.to_string(), n.chars().take(63).collect()));
        }
        t
    }

    /// Reads an advert from TXT entries; None when a required key is
    /// missing or malformed.
    pub fn from_txt(txt: &HashMap<String, String>, host: &str, port: u16, addresses: Vec<IpAddr>) -> Option<Advert> {
        let id = txt.get(TXT_ID)?;
        let ca = txt.get(TXT_CA)?;
        let hexok = |s: &str, n: usize| s.len() == n && s.chars().all(|c| c.is_ascii_hexdigit());
        if !hexok(id, 12) || !hexok(ca, 16) {
            return None;
        }
        Some(Advert {
            short_id: id.to_ascii_lowercase(),
            ca_hex16: ca.to_ascii_lowercase(),
            version: txt.get(TXT_VERSION).and_then(|v| v.parse().ok()).unwrap_or(0),
            name: txt.get(TXT_NAME).cloned(),
            host: host.to_string(),
            port,
            addresses,
        })
    }

    /// The service instance name: unique per host and instance.
    pub fn instance_name(&self) -> String {
        let h = self.host.trim_end_matches('.').trim_end_matches(".local");
        format!("crewline-{}-{}", self.short_id, h)
    }
}

/// Advertises this host while sharing. Dropping it unregisters.
pub struct Advertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

fn mdns_err(e: mdns_sd::Error) -> Error {
    Error::Refused(format!("mDNS: {e}"))
}

/// A daemon limited to `interfaces` (the approved network's), or every
/// interface when empty.
fn daemon(interfaces: &[String]) -> Result<ServiceDaemon> {
    let d = ServiceDaemon::new().map_err(mdns_err)?;
    if !interfaces.is_empty() {
        d.disable_interface(IfKind::All).map_err(mdns_err)?;
        for i in interfaces {
            d.enable_interface(IfKind::Name(i.clone())).map_err(mdns_err)?;
        }
    }
    Ok(d)
}

impl Advertiser {
    pub fn start(advert: &Advert, interfaces: &[String]) -> Result<Advertiser> {
        let d = daemon(interfaces)?;
        let txt: HashMap<String, String> = advert.txt().into_iter().collect();
        let info = ServiceInfo::new(
            SERVICE_TYPE,
            &advert.instance_name(),
            &advert.host,
            &advert.addresses[..],
            advert.port,
            txt,
        )
        .map_err(mdns_err)?;
        let fullname = info.get_fullname().to_string();
        d.register(info).map_err(mdns_err)?;
        Ok(Advertiser { daemon: d, fullname })
    }

    pub fn fullname(&self) -> &str {
        &self.fullname
    }

    /// Unregisters (sends the goodbye) and stops the daemon.
    pub fn stop(self) {
        if let Ok(rx) = self.daemon.unregister(&self.fullname) {
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
        if let Ok(rx) = self.daemon.shutdown() {
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
    }
}

/// "Find teams on this network": browses for `timeout` and returns each
/// advert found, newest data per service. Blocking; call it from
/// `spawn_blocking`.
pub fn browse(timeout: Duration, interfaces: &[String]) -> Result<Vec<Advert>> {
    let d = daemon(interfaces)?;
    let rx = d.browse(SERVICE_TYPE).map_err(mdns_err)?;
    let end = Instant::now() + timeout;
    let mut found: HashMap<String, Advert> = HashMap::new();
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(ServiceEvent::ServiceResolved(s)) => {
                let txt: HashMap<String, String> =
                    s.txt_properties.iter().map(|p| (p.key().to_string(), p.val_str().to_string())).collect();
                let mut addrs: Vec<IpAddr> = s.addresses.iter().map(|a| a.to_ip_addr()).collect();
                addrs.sort();
                if let Some(a) = Advert::from_txt(&txt, &s.host, s.port, addrs) {
                    found.insert(s.fullname.clone(), a);
                }
            }
            Ok(ServiceEvent::ServiceRemoved(_, full)) => {
                found.remove(&full);
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = d.stop_browse(SERVICE_TYPE);
    if let Ok(rx) = d.shutdown() {
        let _ = rx.recv_timeout(Duration::from_secs(2));
    }
    let mut out: Vec<Advert> = found.into_values().collect();
    out.sort_by(|a, b| (&a.short_id, &a.host).cmp(&(&b.short_id, &b.host)));
    Ok(out)
}

/// What a host makes of an advert it sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sighting {
    /// Another team.
    OtherTeam,
    /// Our own advert (our addresses and port).
    Ourselves,
    /// Another device advertising our instance id: ask it for a signed hello.
    SameInstanceElsewhere { addresses: Vec<IpAddr>, port: u16 },
}

pub fn classify(own_short_id: &str, own_addrs: &[IpAddr], own_port: u16, advert: &Advert) -> Sighting {
    if advert.short_id != own_short_id {
        return Sighting::OtherTeam;
    }
    let ours = advert.port == own_port
        && !advert.addresses.is_empty()
        && advert.addresses.iter().all(|a| own_addrs.contains(a));
    if ours {
        Sighting::Ourselves
    } else {
        Sighting::SameInstanceElsewhere { addresses: advert.addresses.clone(), port: advert.port }
    }
}

/// What the host does about a duplicate advertiser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum DuplicateOutcome {
    /// A verified hello, signed by our own key, with a higher epoch: stop
    /// sharing and lock ("This computer's copy of <team> was replaced by a
    /// restore"). Keep the proof.
    StopSharing { proof: SignedHello },
    /// Verified, and not a stale copy: the same counter with a different
    /// random part (one backup restored on two computers), or the very same
    /// epoch at another address (a copied data folder, a cloned machine).
    /// "Two computers claim <team>; the owner picks one." Sharing goes on.
    TwoClaims { address: String },
    /// Verified and older than us: the other copy is the stale one. Wave 2
    /// may show it our newer hello so it fences itself.
    OlderCopy { address: String },
    /// Unverified (no answer, another key, a bad signature): only "Another
    /// device on this network claims to be <team> at <address>".
    Warn { address: String, reason: String },
}

/// Judges the hello fetched from a duplicate advertiser (or the error
/// fetching it). Only a verified higher epoch stops sharing.
pub fn judge_duplicate(
    own_key: &[u8; 32],
    own_instance_id: &str,
    own_epoch: &Epoch,
    address: &str,
    fetched: std::result::Result<SignedHello, String>,
) -> DuplicateOutcome {
    let hello = match fetched {
        Ok(h) => h,
        Err(reason) => return DuplicateOutcome::Warn { address: address.into(), reason },
    };
    match check_proof(own_key, own_instance_id, own_epoch, &hello) {
        ProofOutcome::Superseded(_) => DuplicateOutcome::StopSharing { proof: hello },
        ProofOutcome::TwoClaims => DuplicateOutcome::TwoClaims { address: address.into() },
        // Our own epoch, from another address: an identical copy, which no
        // fencing settles (each would call the other the stale one).
        ProofOutcome::NotNewer if hello.epoch.compare(own_epoch) == EpochOrder::Same => {
            DuplicateOutcome::TwoClaims { address: address.into() }
        }
        ProofOutcome::NotNewer => DuplicateOutcome::OlderCopy { address: address.into() },
        ProofOutcome::Invalid(e) => DuplicateOutcome::Warn { address: address.into(), reason: e.to_string() },
    }
}
