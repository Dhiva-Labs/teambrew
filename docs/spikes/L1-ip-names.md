# L1 spike: IP-address names in rustls certificates

**Question (plan, L1 spike, open question 20):** do IP-address names work
in rustls server certificates and clients? Fallback: require
`<hostname>.local` plus a hosts-file entry.

**Result: passes. Fallback not needed.** First run on 2026-12-18 with rustls
0.23.49 (ring provider), rustls-webpki 0.103.17, rcgen 0.14.10; re-run the
same day on the final pins (rustls 0.23.37, to match the server and oauth
branches) on a second Linux machine, at its LAN address 192.168.0.133:
pinned hello verified, another team's host refused with `UnknownIssuer`,
curl and Node by IP with the exported CA both 200.

The pin is now rustls 0.23.49 again: 0.23.37 has four advisories, one of
which applies here (RUSTSEC-2026-0285, TLS 1.3 handshake messages
accepted across encryption levels; fixed in 0.23.45), and `cargo audit`
is clean on 0.23.49. The crate's LAN tests ran again on 0.23.49; the
second-machine run above was on 0.23.37 and was not repeated.

## What ran

- `crates/core/tests/lan_tls.rs`: a leaf with `IP:192.168.1.20`,
  `IP:fd12:3456::20` and `DNS:asha-laptop.local` verifies for each name with
  the pinned verifier (`ServerName::IpAddress` for the IPs); `192.168.1.21`,
  `10.0.0.1` and `other.local` fail with `NotValidForName`.
- `crates/core/tests/lan_listener.rs`: full TLS handshakes over TCP with
  IP server names, the leaf reissued for a new IP while the listener runs,
  and the signed hello bound to the leaf seen on that connection.
- On this machine's real LAN address: `lan_spike serve <dir> 192.168.0.126
  47220 90`, then `lan_spike hello 192.168.0.126 47220 <pin>` printed
  "verified hello"; the same against another team's server (47221) was
  refused with `UnknownIssuer`. Node and curl reached the same address by
  IP with the exported CA (see [L1-node-extra-ca.md](L1-node-extra-ca.md)),
  and Electron did with pinning ([L1-electron-pinning.md](L1-electron-pinning.md)).

## Notes

- rustls sends no SNI for an IP address, which is fine: the LAN listener
  has one certificate.
- Joiners pin the CA, never the leaf, so a reissue for a new IP keeps every
  pin (`reissue_on_address_change_keeps_the_pin`).
