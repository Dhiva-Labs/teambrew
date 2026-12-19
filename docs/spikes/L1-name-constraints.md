# L1 spike: name-constrained team CAs

**Question (plan, L1 spike "Name-constrained CAs", open question 19):** does
rcgen emit name constraints correctly, and are they honoured by rustls
(webpki), OpenSSL and Node? (Phones' browsers: see
[L1-phone-browsers.md](L1-phone-browsers.md), not run.)

**Result: passes for everything run here.** rcgen 0.14.10 writes a critical
Name Constraints extension; rustls-webpki 0.103.17, OpenSSL 3.5.5 and
Node 24.13.0 (its OpenSSL) all refuse a leaf outside it, and accept the
same leaf from an unconstrained CA. The TLS manager makes every CA
constrained. **Fallback not needed** for these clients. Whether to offer
"Install this team's certificate" still waits on the phone browsers.

Run on 2026-12-18, Linux x86_64.

## What the CA carries

`crewline tls export-ca | openssl x509 -noout -text`:

```text
X509v3 Name Constraints: critical
    Permitted:
      DNS:<hostname>.local
      IP:10.0.0.0/255.0.0.0
      IP:172.16.0.0/255.240.0.0
      IP:192.168.0.0/255.255.0.0
      IP:100.64.0.0/255.192.0.0
      IP:FC00:0:0:0:0:0:0:0/FE00:0:0:0:0:0:0:0
```

- A DNS subtree is always present: with only IP subtrees, RFC 5280 leaves
  DNS names unconstrained. A host without a usable host name gets
  `crewline.invalid` (RFC 6761), so its CA signs no DNS name at all.
- 100.64/10 is in the CA although binding there is opt-in, so turning it on
  needs no new CA.
- Link-local and loopback are never in it.
- A renamed host's new `.local` name is outside the old CA: the leaf drops
  it (`TlsManager::allowed_names`), and `crewline tls rotate-ca` fixes it.

## Results

| Leaf (signed by the constrained CA) | rustls / webpki | `openssl verify` | Node, `NODE_EXTRA_CA_CERTS` | curl |
|---|---|---|---|---|
| 192.168.0.126 + spike-host.local | accepted | OK | 200 | OK |
| example.com | NameConstraintViolation | error 47, permitted subtree violation | - | - |
| 8.8.8.8 | NameConstraintViolation | error 47 | - | - |
| other-host.local | NameConstraintViolation | error 47 | - | - |
| 127.0.0.1 | NameConstraintViolation | error 47 | refused, "permitted subtree violation" | - |
| 169.254.1.1 | NameConstraintViolation | - | - | - |
| 192.168.0.126 + example.com (one leaf) | NameConstraintViolation | - | refused, "permitted subtree violation" | refused (60) |
| **Control:** 127.0.0.1, example.com, 8.8.8.8 from an unconstrained CA | accepted | - | 200 | - |

Re-run on the final pins (rustls 0.23.37) on a second Linux machine with
OpenSSL 3.5.5 and Node 22.22.1: `openssl verify` OK for the good leaf and
"verification failed" for `bad-dns.pem` and `bad-loopback.pem`; Node
refused the 127.0.0.1 leaf and the 192.168.0.133 + example.com leaf with
"permitted subtree violation".

The pin is now rustls 0.23.49 again: 0.23.37 has four advisories, one of
which applies here (RUSTSEC-2026-0285, TLS 1.3 handshake messages
accepted across encryption levels; fixed in 0.23.45), and `cargo audit`
is clean on 0.23.49. The crate's LAN tests ran again on 0.23.49; the
second-machine run above was on 0.23.37 and was not repeated.

The rustls column is `crates/core/tests/lan_tls.rs`
(`name_constraints_refuse_public_names_and_the_control_passes`,
`a_ca_without_a_local_name_signs_no_dns_name`). The rest used
`crates/core/examples/lan_spike.rs`:

```bash
lan_spike issue <dir> 192.168.0.126 spike-host.local   # ca.pem, leaf.pem, bad-*.pem
openssl verify -CAfile <dir>/ca.pem <dir>/bad-dns.pem
lan_spike serve <dir> 127.0.0.1 47222 90 --force 127.0.0.1
NODE_EXTRA_CA_CERTS=<dir>/ca.pem node get.js https://127.0.0.1:47222/
```

## Not covered by this spike

- The Electron pinning helper does not evaluate name constraints (Node's
  X509Certificate does not expose them). Inside a pinned team window this
  changes nothing: whoever holds the CA key can sign a conforming leaf for
  the same host. Rust clients do enforce them. See
  [L1-electron-pinning.md](L1-electron-pinning.md).
- Phones, Chrome, Firefox and Safari with a user-installed root, and how
  long they remember an accepted warning: not run.
