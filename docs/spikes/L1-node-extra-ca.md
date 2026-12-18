# L1 spike: Node (Claude Code) with an exported team CA

**Question (plan, L1 spike, open question 18):** can Node, which Claude
Code runs on, reach `https://<ip>:<port>/` with `NODE_EXTRA_CA_CERTS` set
to the exported CA, including a bundle of two CAs, and does it honour the
CA's name constraints?

**Result: passes on all three.** Node 24.13.0 on Linux x86_64, 2026-12-18.
`NODE_EXTRA_CA_CERTS` is read only when the process starts, so each run is
a new `node` process (Claude Code users restart it after setting the
variable).

| Run | Result |
|---|---|
| No `NODE_EXTRA_CA_CERTS` (control) | `SELF_SIGNED_CERT_IN_CHAIN` |
| CA A; host A on `https://192.168.0.126:47220/` | 200 |
| CA A; host B (another team) on 47221 | `SELF_SIGNED_CERT_IN_CHAIN` |
| CA A; a leaf for 127.0.0.1 from A (outside its constraints) | refused, "permitted subtree violation" |
| CA A; a leaf for 192.168.0.126 + example.com from A | refused, "permitted subtree violation" |
| Bundle of A and B (`cat a.pem b.pem`); hosts A and B | 200 and 200 |
| Unconstrained CA C; a leaf for 127.0.0.1 (control) | 200 |

How: `crewline tls export-ca --out team.pem` (or `lan_spike serve`, which
writes `ca.pem`), then

```bash
NODE_EXTRA_CA_CERTS=team.pem node -e "require('https').get('https://192.168.0.126:47220/', r => console.log(r.statusCode))"
```

**Re-run on the final code** (rustls 0.23.37), Node 22.22.1 on a second
Linux machine at 192.168.0.133: no extra CA `SELF_SIGNED_CERT_IN_CHAIN`;
CA A to host A 200; CA A to host B `SELF_SIGNED_CERT_IN_CHAIN`; the two-CA
bundle 200 and 200; a constrained CA's leaf for 127.0.0.1, and one for
192.168.0.133 + example.com, both refused with "permitted subtree
violation". Same results as Node 24.

The pin is now rustls 0.23.49 again: 0.23.37 has four advisories, one of
which applies here (RUSTSEC-2026-0285, TLS 1.3 handshake messages
accepted across encryption levels; fixed in 0.23.45), and `cargo audit`
is clean on 0.23.49. The crate's LAN tests ran again on 0.23.49; the
second-machine run above was on 0.23.37 and was not repeated.

Seen while re-running: Node 19+ keeps HTTPS connections alive by default,
and the LAN listener then never closed an idle keep-alive connection, so a
one-shot `node -e "https.get(...)"` waited until the server went away
unless it exited itself. The listener now closes a connection that is idle
between requests after its header-read timeout (`HEADER_READ_TIMEOUT`,
15 s), so such a script ends within that.

## For the docs (11.4)

- One file can hold every team's CA; Node accepts the concatenation.
- Claude Code must be restarted after the variable changes.
- Not run: Claude Code itself (only the Node runtime it uses), Windows and
  macOS Node builds.
