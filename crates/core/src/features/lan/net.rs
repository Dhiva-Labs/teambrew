//! Network detection for sharing (2.7): the interfaces and their addresses,
//! which of them are private, the default gateway and its hardware address
//! (how an approved network is recognised), and a watcher that reports any
//! change of address or network so sharing can pause.
//!
//! Rules (2.7, step 9), taken at face value:
//! - shareable: 10/8, 172.16/12, 192.168/16 and IPv6 unique-local fc00::/7;
//!   100.64/10 (CGNAT, Tailscale) only when the owner opts in.
//! - never: loopback, link-local (169.254/16, fe80::/10; the plan lists
//!   neither), public addresses.
//! - only on the interface that holds the default route, when its gateway's
//!   address and hardware address match an approved network; VPN, virtual
//!   and container adapters are left out unless the owner adds them.
//!
//! Linux reads `/proc/net/route`, `/proc/net/arp`, `getifaddrs` and
//! `/sys/class/net`. On Windows the crate builds, but network detection is
//! not built (L1 spike 17): sharing from a Windows desktop fails closed with
//! a message. Joining a team from Windows does not use this module.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// Is this address one sharing may bind to?
pub fn is_private(ip: IpAddr, allow_cgnat: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 10
                || (o[0] == 172 && (16..=31).contains(&o[1]))
                || (o[0] == 192 && o[1] == 168)
                || (allow_cgnat && o[0] == 100 && (64..=127).contains(&o[1]))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private(IpAddr::V4(v4), allow_cgnat);
            }
            (v6.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

/// Why an address is left out.
pub fn left_out_reason(ip: IpAddr, allow_cgnat: bool) -> Option<&'static str> {
    if is_private(ip, allow_cgnat) {
        return None;
    }
    Some(match ip {
        IpAddr::V4(v4) if v4.is_loopback() => "loopback",
        IpAddr::V6(v6) if v6.is_loopback() => "loopback",
        IpAddr::V4(v4) if v4.is_link_local() => "link-local",
        IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80 => "link-local",
        IpAddr::V4(v4) if v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1]) => "CGNAT (opt-in)",
        _ => "not a private address",
    })
}

/// What kind of adapter an interface is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IfaceKind {
    Physical,
    Loopback,
    /// tun, tap, WireGuard, Tailscale, PPP.
    Vpn,
    /// Bridges, Docker, LXD, libvirt, veth: anything the kernel calls virtual.
    Virtual,
}

/// Classifies by name, and by whether `/sys/class/net/<name>` resolves
/// under `/sys/devices/virtual/` (`sysfs_virtual`).
pub fn classify(name: &str, sysfs_virtual: bool) -> IfaceKind {
    const VPN: &[&str] = &["tun", "tap", "wg", "tailscale", "ppp", "utun", "zt", "nordlynx", "proton", "ipsec"];
    const VIRT: &[&str] = &[
        "docker", "br-", "veth", "virbr", "lxdbr", "lxcbr", "vmnet", "vboxnet", "cni", "flannel", "podman", "vnet",
        "kube",
    ];
    if name == "lo" {
        return IfaceKind::Loopback;
    }
    if VPN.iter().any(|p| name.starts_with(p)) {
        return IfaceKind::Vpn;
    }
    if sysfs_virtual || VIRT.iter().any(|p| name.starts_with(p)) {
        return IfaceKind::Virtual;
    }
    IfaceKind::Physical
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IfAddr {
    pub ip: IpAddr,
    pub prefix: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interface {
    pub name: String,
    pub kind: IfaceKind,
    pub up: bool,
    pub addrs: Vec<IfAddr>,
}

/// The IPv4 default gateway and its hardware address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gateway {
    pub iface: String,
    pub ip: Ipv4Addr,
    /// Lower-case `aa:bb:cc:dd:ee:ff`; None until the ARP table has it.
    pub mac: Option<String>,
}

/// One look at the network.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkSnapshot {
    pub interfaces: Vec<Interface>,
    pub gateway: Option<Gateway>,
}

/// A network the owner approved (stored as JSON in
/// `instance.approved_networks`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedNetwork {
    pub gateway_ip: Ipv4Addr,
    pub gateway_mac: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub approved_at: Option<String>,
}

/// The owner's choices for what sharing may bind to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareOptions {
    /// Allow 100.64/10 (Tailscale and other CGNAT ranges).
    #[serde(default)]
    pub allow_cgnat: bool,
    /// VPN, virtual or container adapters the owner added.
    #[serde(default)]
    pub extra_interfaces: Vec<String>,
}

/// One route line of `/proc/net/route`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub iface: String,
    pub dest: Ipv4Addr,
    pub gateway: Ipv4Addr,
    pub mask: Ipv4Addr,
    pub metric: u32,
    pub flags: u32,
}

fn hex_le_ipv4(s: &str) -> Option<Ipv4Addr> {
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Ipv4Addr::from(v.to_le_bytes()))
}

/// Parses `/proc/net/route` (addresses are little-endian hex).
pub fn parse_route(text: &str) -> Vec<Route> {
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 8 {
                return None;
            }
            Some(Route {
                iface: f[0].to_string(),
                dest: hex_le_ipv4(f[1])?,
                gateway: hex_le_ipv4(f[2])?,
                flags: u32::from_str_radix(f[3], 16).ok()?,
                metric: f[6].parse().ok()?,
                mask: hex_le_ipv4(f[7])?,
            })
        })
        .collect()
}

/// The default route with the lowest metric that is up and has a gateway.
pub fn default_route(routes: &[Route]) -> Option<&Route> {
    const RTF_UP: u32 = 0x1;
    const RTF_GATEWAY: u32 = 0x2;
    routes
        .iter()
        .filter(|r| r.dest.is_unspecified() && r.mask.is_unspecified())
        .filter(|r| r.flags & RTF_UP != 0 && r.flags & RTF_GATEWAY != 0 && !r.gateway.is_unspecified())
        .min_by_key(|r| r.metric)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArpEntry {
    pub ip: Ipv4Addr,
    pub mac: String,
    pub iface: String,
    pub complete: bool,
}

/// Parses `/proc/net/arp`.
pub fn parse_arp(text: &str) -> Vec<ArpEntry> {
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 6 {
                return None;
            }
            let flags = u32::from_str_radix(f[2].trim_start_matches("0x"), 16).ok()?;
            Some(ArpEntry {
                ip: f[0].parse().ok()?,
                mac: f[3].to_ascii_lowercase(),
                iface: f[5].to_string(),
                complete: flags & 0x2 != 0 && f[3] != "00:00:00:00:00:00",
            })
        })
        .collect()
}

/// Builds the gateway from route and ARP text.
pub fn gateway_from(route_text: &str, arp_text: &str) -> Option<Gateway> {
    let routes = parse_route(route_text);
    let r = default_route(&routes)?;
    let mac =
        parse_arp(arp_text).into_iter().find(|a| a.ip == r.gateway && a.iface == r.iface && a.complete).map(|a| a.mac);
    Some(Gateway { iface: r.iface.clone(), ip: r.gateway, mac })
}

impl NetworkSnapshot {
    /// The approved network this snapshot is on, if any: the default
    /// route's gateway address and hardware address both match.
    pub fn approved<'a>(&self, approved: &'a [ApprovedNetwork]) -> Option<&'a ApprovedNetwork> {
        let g = self.gateway.as_ref()?;
        let mac = g.mac.as_deref()?;
        approved.iter().find(|a| a.gateway_ip == g.ip && a.gateway_mac.eq_ignore_ascii_case(mac))
    }

    /// The network as it would be approved now ("Share here too?").
    pub fn current_network(&self) -> Option<ApprovedNetwork> {
        let g = self.gateway.as_ref()?;
        Some(ApprovedNetwork { gateway_ip: g.ip, gateway_mac: g.mac.clone()?, label: None, approved_at: None })
    }

    /// The addresses sharing may bind now, as (interface, address); empty
    /// when this is not an approved network.
    pub fn shareable(&self, approved: &[ApprovedNetwork], opts: &ShareOptions) -> Vec<(String, IpAddr)> {
        if self.approved(approved).is_none() {
            return vec![];
        }
        let main = self.gateway.as_ref().map(|g| g.iface.as_str()).unwrap_or("");
        let mut out = Vec::new();
        for i in &self.interfaces {
            let wanted = i.name == main || opts.extra_interfaces.iter().any(|e| e == &i.name);
            if !wanted || !i.up || i.kind == IfaceKind::Loopback {
                continue;
            }
            for a in &i.addrs {
                if is_private(a.ip, opts.allow_cgnat) {
                    out.push((i.name.clone(), a.ip));
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Every address not shared, with why (the Sharing panel's "interfaces
    /// left out").
    pub fn left_out(&self, approved: &[ApprovedNetwork], opts: &ShareOptions) -> Vec<(String, IpAddr, String)> {
        let shared: BTreeSet<(String, IpAddr)> = self.shareable(approved, opts).into_iter().collect();
        let on_approved = self.approved(approved).is_some();
        let main = self.gateway.as_ref().map(|g| g.iface.as_str()).unwrap_or("");
        let mut out = Vec::new();
        for i in &self.interfaces {
            for a in &i.addrs {
                if shared.contains(&(i.name.clone(), a.ip)) {
                    continue;
                }
                let why = if let Some(r) = left_out_reason(a.ip, opts.allow_cgnat) {
                    r.to_string()
                } else if !on_approved {
                    "not an approved network".to_string()
                } else if !i.up {
                    "interface down".to_string()
                } else if i.name != main {
                    match i.kind {
                        IfaceKind::Vpn => "VPN adapter".to_string(),
                        IfaceKind::Virtual => "virtual or container adapter".to_string(),
                        _ => "not the network's interface".to_string(),
                    }
                } else {
                    "left out".to_string()
                };
                out.push((i.name.clone(), a.ip, why));
            }
        }
        out
    }

    /// Every address, for change detection.
    pub fn all_addrs(&self) -> BTreeSet<(String, IpAddr)> {
        self.interfaces.iter().flat_map(|i| i.addrs.iter().map(move |a| (i.name.clone(), a.ip))).collect()
    }
}

/// What changed between two looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetChange {
    /// Another gateway (or gateway hardware address): maybe another network.
    Network,
    /// Same network, different addresses: reissue the leaf.
    Addresses,
}

pub fn diff(old: &NetworkSnapshot, new: &NetworkSnapshot) -> Option<NetChange> {
    let gw = |s: &NetworkSnapshot| s.gateway.as_ref().map(|g| (g.ip, g.mac.clone(), g.iface.clone()));
    if gw(old) != gw(new) {
        return Some(NetChange::Network);
    }
    if old.all_addrs() != new.all_addrs() || old.interfaces.iter().map(|i| i.up).ne(new.interfaces.iter().map(|i| i.up))
    {
        return Some(NetChange::Addresses);
    }
    None
}

/// Where snapshots come from (the OS, or a test).
pub trait NetSource: Send + Sync + 'static {
    fn snapshot(&self) -> std::io::Result<NetworkSnapshot>;
    /// Whether the OS marks the active network as Public (Windows network
    /// profile, L1 spike 17). Sharing refuses to bind on a Public network.
    fn is_public_network(&self) -> bool {
        false
    }
}

/// The message shown when sharing is refused on a Windows Public network.
pub const PUBLIC_NETWORK_MESSAGE: &str = "This network is set to Public. Crewline will not share on a Public \
    network (such as café or airport Wi-Fi). On Windows, open Settings -> Network & internet -> Properties and \
    switch the network profile to Private to share here.";

/// The firewall guidance for non-admin Windows users and blocked connections.
pub const FIREWALL_MESSAGE: &str = "If teammates can see this team but cannot connect, check that your firewall \
    allows Crewline on Private networks. On Windows without administrator rights, an administrator must allow \
    Crewline through Windows Defender Firewall for Private networks.";

/// This machine's network.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemNet;

impl NetSource for SystemNet {
    fn snapshot(&self) -> std::io::Result<NetworkSnapshot> {
        system_snapshot()
    }

    fn is_public_network(&self) -> bool {
        #[cfg(windows)]
        {
            // Fail closed on Windows if profile detection reports Public or fails.
            windows_profile_is_public().unwrap_or(true)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

/// A change the watcher saw, with the snapshot after it.
#[derive(Debug, Clone)]
pub struct NetEvent {
    pub change: NetChange,
    pub snapshot: NetworkSnapshot,
}

/// Polls the network every `every` and publishes each new snapshot with the
/// change it brought. Polling, not netlink: a change is seen within one
/// interval (2 s by default from the runner), which is enough to pause.
pub fn watch_network(
    source: Arc<dyn NetSource>,
    every: Duration,
) -> (watch::Receiver<NetworkSnapshot>, tokio::sync::mpsc::Receiver<NetEvent>, tokio::task::JoinHandle<()>) {
    let first = source.snapshot().unwrap_or_default();
    let (tx, rx) = watch::channel(first.clone());
    let (etx, erx) = tokio::sync::mpsc::channel(16);
    let h = tokio::spawn(async move {
        let mut last = first;
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let src = source.clone();
            let Ok(Ok(now)) = tokio::task::spawn_blocking(move || src.snapshot()).await else { continue };
            if let Some(change) = diff(&last, &now) {
                last = now.clone();
                let _ = tx.send(now.clone());
                if etx.send(NetEvent { change, snapshot: now }).await.is_err() && tx.is_closed() {
                    return;
                }
            }
        }
    });
    (rx, erx, h)
}

#[cfg(target_os = "linux")]
fn system_snapshot() -> std::io::Result<NetworkSnapshot> {
    let route = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
    let arp = std::fs::read_to_string("/proc/net/arp").unwrap_or_default();
    Ok(NetworkSnapshot { interfaces: linux::interfaces()?, gateway: gateway_from(&route, &arp) })
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    fn sysfs_virtual(name: &str) -> bool {
        std::fs::canonicalize(format!("/sys/class/net/{name}"))
            .map(|p| p.starts_with("/sys/devices/virtual"))
            .unwrap_or(false)
    }

    fn prefix_of(mask: &[u8]) -> u8 {
        mask.iter().map(|b| b.count_ones() as u8).sum()
    }

    /// Interfaces and addresses from getifaddrs(3).
    pub fn interfaces() -> std::io::Result<Vec<Interface>> {
        let mut list: Vec<Interface> = Vec::new();
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        // SAFETY: getifaddrs fills `head` with a list we free below.
        if unsafe { libc::getifaddrs(&mut head) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut cur = head;
        while !cur.is_null() {
            // SAFETY: cur is a node of the list getifaddrs returned.
            let ifa = unsafe { &*cur };
            cur = ifa.ifa_next;
            if ifa.ifa_name.is_null() {
                continue;
            }
            // SAFETY: ifa_name is a NUL-terminated string owned by the list.
            let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }.to_string_lossy().into_owned();
            let up = ifa.ifa_flags & (libc::IFF_UP as u32) != 0 && ifa.ifa_flags & (libc::IFF_RUNNING as u32) != 0;
            let idx = match list.iter().position(|i| i.name == name) {
                Some(i) => i,
                None => {
                    list.push(Interface {
                        kind: classify(&name, sysfs_virtual(&name)),
                        name: name.clone(),
                        up,
                        addrs: vec![],
                    });
                    list.len() - 1
                }
            };
            if ifa.ifa_addr.is_null() {
                continue;
            }
            // SAFETY: ifa_addr points at a sockaddr of the family it names.
            let family = unsafe { (*ifa.ifa_addr).sa_family } as i32;
            let addr = match family {
                libc::AF_INET => {
                    let sa = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
                    let ip = Ipv4Addr::from(u32::from_be(sa.sin_addr.s_addr));
                    let prefix = if ifa.ifa_netmask.is_null() {
                        32
                    } else {
                        let m = unsafe { &*(ifa.ifa_netmask as *const libc::sockaddr_in) };
                        prefix_of(&m.sin_addr.s_addr.to_ne_bytes())
                    };
                    Some(IfAddr { ip: IpAddr::V4(ip), prefix })
                }
                libc::AF_INET6 => {
                    let sa = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in6) };
                    let ip = Ipv6Addr::from(sa.sin6_addr.s6_addr);
                    let prefix = if ifa.ifa_netmask.is_null() {
                        128
                    } else {
                        let m = unsafe { &*(ifa.ifa_netmask as *const libc::sockaddr_in6) };
                        prefix_of(&m.sin6_addr.s6_addr)
                    };
                    Some(IfAddr { ip: IpAddr::V6(ip), prefix })
                }
                _ => None,
            };
            if let Some(a) = addr {
                list[idx].up = up;
                list[idx].addrs.push(a);
            }
        }
        // SAFETY: head came from getifaddrs and is freed once.
        unsafe { libc::freeifaddrs(head) };
        Ok(list)
    }
}

/// Windows: NOT VERIFIED and not compiled here. The plan's route is
/// GetAdaptersAddresses for interfaces, GetIpForwardTable2 and
/// GetIpNetTable2 for the gateway and its hardware address (likely readable
/// without admin rights), and INetworkListManager for each network's
/// profile (Public refuses; spike 17). Until that is built and tried on a
/// Windows machine, sharing there reports this error.
#[cfg(windows)]
fn system_snapshot() -> std::io::Result<NetworkSnapshot> {
    Err(std::io::Error::other("network detection on Windows is not built yet (L1 spike 17, not verified)"))
}

/// The Windows network profile of the active network (L1 spike 17).
#[cfg(windows)]
pub fn windows_profile_is_public() -> std::io::Result<bool> {
    Err(std::io::Error::other("Windows network profile detection is not built yet (not verified)"))
}

#[cfg(not(any(target_os = "linux", windows)))]
fn system_snapshot() -> std::io::Result<NetworkSnapshot> {
    Err(std::io::Error::other("network detection is built for Linux only"))
}
