//! Network detection (2.7): private ranges, /proc parsing with sample
//! files, approved networks, what is shared and left out, change
//! detection, and the runner's decisions. Addresses and hardware
//! addresses here are synthetic.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use crewline_core::features::lan::net::{
    ApprovedNetwork, IfAddr, IfaceKind, Interface, NetChange, NetworkSnapshot, ShareOptions, classify, default_route,
    diff, gateway_from, is_private, left_out_reason, parse_arp, parse_route,
};
use crewline_core::features::lan::runner::{Decision, RunnerConfig, decide};

const ROUTE: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
wlan0\t00000000\t0100A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0
eth9\t00000000\t01010A0A\t0001\t0\t0\t10\t00000000\t0\t0\t0
docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0
wlan0\t0000A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0
";

const ARP: &str = "IP address       HW type     Flags       HW address            Mask     Device
192.168.0.1      0x1         0x2         02:11:22:33:44:55     *        wlan0
192.168.0.50     0x1         0x0         00:00:00:00:00:00     *        wlan0
172.17.0.2       0x1         0x2         02:42:ac:11:00:02     *        docker0
";

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn iface(name: &str, kind: IfaceKind, addrs: &[&str]) -> Interface {
    Interface {
        name: name.into(),
        kind,
        up: true,
        addrs: addrs.iter().map(|a| IfAddr { ip: ip(a), prefix: 24 }).collect(),
    }
}

fn home() -> ApprovedNetwork {
    ApprovedNetwork {
        gateway_ip: Ipv4Addr::new(192, 168, 0, 1),
        gateway_mac: "02:11:22:33:44:55".into(),
        label: None,
        approved_at: None,
    }
}

fn snapshot() -> NetworkSnapshot {
    NetworkSnapshot {
        interfaces: vec![
            iface("lo", IfaceKind::Loopback, &["127.0.0.1", "::1"]),
            iface("wlan0", IfaceKind::Physical, &["192.168.0.126", "fe80::1234", "fd00:1::126", "2001:db8::126"]),
            iface("docker0", IfaceKind::Virtual, &["172.17.0.1"]),
            iface("tailscale0", IfaceKind::Vpn, &["100.101.102.103"]),
        ],
        gateway: gateway_from(ROUTE, ARP),
    }
}

#[test]
fn private_ranges_follow_the_plan() {
    for a in ["10.0.0.1", "172.16.0.1", "172.31.255.254", "192.168.1.20", "fd12::1", "fc00::1"] {
        assert!(is_private(ip(a), false), "{a}");
    }
    for a in [
        "8.8.8.8",
        "172.32.0.1",
        "172.15.0.1",
        "192.169.0.1",
        "127.0.0.1",
        "169.254.1.1",
        "fe80::1",
        "::1",
        "2001:db8::1",
        "100.64.0.1",
        "0.0.0.0",
        "::",
    ] {
        assert!(!is_private(ip(a), false), "{a}");
    }
    assert!(is_private(ip("100.64.0.1"), true));
    assert!(is_private(ip("100.127.255.1"), true));
    assert!(!is_private(ip("100.128.0.1"), true));
    assert!(is_private(ip("::ffff:192.168.1.2"), false));
    assert_eq!(left_out_reason(ip("169.254.3.4"), false), Some("link-local"));
    assert_eq!(left_out_reason(ip("fe80::1"), false), Some("link-local"));
    assert_eq!(left_out_reason(ip("100.70.0.1"), false), Some("CGNAT (opt-in)"));
    assert_eq!(left_out_reason(ip("8.8.8.8"), false), Some("not a private address"));
}

#[test]
fn proc_files_parse() {
    let routes = parse_route(ROUTE);
    assert_eq!(routes.len(), 4);
    assert_eq!(routes[0].gateway, Ipv4Addr::new(192, 168, 0, 1));
    assert_eq!(routes[2].dest, Ipv4Addr::new(172, 17, 0, 0));
    assert_eq!(routes[2].mask, Ipv4Addr::new(255, 255, 0, 0));
    // eth9's default route has a lower metric but is not up with a gateway
    // flag (0001 lacks RTF_GATEWAY), so wlan0's wins.
    let d = default_route(&routes).unwrap();
    assert_eq!(d.iface, "wlan0");
    let arp = parse_arp(ARP);
    assert_eq!(arp.len(), 3);
    assert!(arp[0].complete && !arp[1].complete);
    let g = gateway_from(ROUTE, ARP).unwrap();
    assert_eq!(
        (g.iface.as_str(), g.ip, g.mac.as_deref()),
        ("wlan0", Ipv4Addr::new(192, 168, 0, 1), Some("02:11:22:33:44:55"))
    );
    // A gateway not yet in the ARP table has no hardware address, so no
    // network can be recognised (and sharing pauses).
    let g = gateway_from(ROUTE, "IP address HW type Flags HW address Mask Device\n").unwrap();
    assert_eq!(g.mac, None);
    assert!(gateway_from("Iface\tDestination\n", ARP).is_none());
}

#[test]
fn interfaces_are_classified() {
    assert_eq!(classify("lo", true), IfaceKind::Loopback);
    assert_eq!(classify("wlp41s0", false), IfaceKind::Physical);
    assert_eq!(classify("enp3s0", false), IfaceKind::Physical);
    for v in ["docker0", "br-04c64802b412", "lxdbr0", "veth1a2b", "virbr0"] {
        assert_eq!(classify(v, false), IfaceKind::Virtual, "{v}");
    }
    for v in ["tun0", "wg0", "tailscale0", "ppp0"] {
        assert_eq!(classify(v, true), IfaceKind::Vpn, "{v}");
    }
    assert_eq!(classify("anything", true), IfaceKind::Virtual);
}

#[test]
fn only_the_approved_networks_interface_is_shared() {
    let s = snapshot();
    assert_eq!(s.approved(&[home()]), Some(&home()));
    let shared = s.shareable(&[home()], &ShareOptions::default());
    assert_eq!(shared, vec![("wlan0".to_string(), ip("192.168.0.126")), ("wlan0".to_string(), ip("fd00:1::126"))]);
    let out = s.left_out(&[home()], &ShareOptions::default());
    let why = |name: &str, a: &str| out.iter().find(|(n, x, _)| n == name && *x == ip(a)).map(|(_, _, w)| w.clone());
    assert_eq!(why("docker0", "172.17.0.1").as_deref(), Some("virtual or container adapter"));
    assert_eq!(why("tailscale0", "100.101.102.103").as_deref(), Some("CGNAT (opt-in)"));
    assert_eq!(why("wlan0", "fe80::1234").as_deref(), Some("link-local"));
    assert_eq!(why("wlan0", "2001:db8::126").as_deref(), Some("not a private address"));
    assert_eq!(why("lo", "127.0.0.1").as_deref(), Some("loopback"));

    // The owner adds Tailscale and opts into 100.64/10.
    let opts = ShareOptions { allow_cgnat: true, extra_interfaces: vec!["tailscale0".into()] };
    assert!(s.shareable(&[home()], &opts).contains(&("tailscale0".to_string(), ip("100.101.102.103"))));
}

#[test]
fn another_network_shares_nothing() {
    let s = snapshot();
    // Same gateway address, another router (a café that also uses .0.1).
    let cafe = ApprovedNetwork { gateway_mac: "02:99:99:99:99:99".into(), ..home() };
    assert!(s.approved(std::slice::from_ref(&cafe)).is_none());
    assert!(s.shareable(&[cafe], &ShareOptions::default()).is_empty());
    assert!(s.shareable(&[], &ShareOptions::default()).is_empty());
    let out = s.left_out(&[], &ShareOptions::default());
    assert!(out.iter().any(|(n, a, w)| n == "wlan0" && *a == ip("192.168.0.126") && w == "not an approved network"));
    // "Share here too?" offers the network as it is now.
    assert_eq!(s.current_network().unwrap().gateway_mac, "02:11:22:33:44:55");
}

#[test]
fn changes_are_told_apart() {
    let a = snapshot();
    assert_eq!(diff(&a, &a.clone()), None);
    let mut b = a.clone();
    b.interfaces[1].addrs[0].ip = ip("192.168.0.57");
    assert_eq!(diff(&a, &b), Some(NetChange::Addresses));
    let mut c = a.clone();
    c.gateway.as_mut().unwrap().mac = Some("02:99:99:99:99:99".into());
    assert_eq!(diff(&a, &c), Some(NetChange::Network));
    let mut d = a.clone();
    d.gateway = None;
    assert_eq!(diff(&a, &d), Some(NetChange::Network));
}

#[test]
fn the_runner_serves_pauses_and_respects_the_owner() {
    let s = snapshot();
    let cfg = RunnerConfig {
        port: 47300,
        approved: vec![home()],
        local_name: Some("asha-laptop.local".into()),
        ..Default::default()
    };
    match decide(&s, &cfg, false) {
        Decision::Serve { addrs, names } => {
            assert_eq!(
                addrs,
                vec![SocketAddr::new(ip("192.168.0.126"), 47300), SocketAddr::new(ip("fd00:1::126"), 47300)]
            );
            assert_eq!(names, vec!["192.168.0.126".to_string(), "asha-laptop.local".into(), "fd00:1::126".into()]);
        }
        d => panic!("{d:?}"),
    }
    assert_eq!(decide(&s, &cfg, true), Decision::PauseOwner);
    let elsewhere = RunnerConfig { approved: vec![], ..cfg.clone() };
    assert!(matches!(decide(&s, &elsewhere, false), Decision::PauseNetwork { network: Some(_) }));
}

#[cfg(target_os = "linux")]
#[test]
fn this_machine_can_be_read() {
    use crewline_core::features::lan::net::{NetSource, SystemNet};
    let s = SystemNet.snapshot().unwrap();
    assert!(s.interfaces.iter().any(|i| i.kind == IfaceKind::Loopback));
}
