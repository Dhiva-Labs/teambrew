# L1 spike: Electron certificate pinning against the rustls server

**Question (plan D12, section 10, open question 14):** does Electron's
`session.setCertificateVerifyProc` let a team partition pin the team CA,
accepting a certificate only if the leaf verifies through any intermediates
up to the pinned CA key, is in date and matches the host or IP? Fallback: a
pinned proxy in the Rust core, and the shell code removed.

**Result: passes. Fallback not needed.** Electron 45.7.0 (Chromium
156.0.8078.129) on Linux x86_64, under a private `Xvfb :96 -nolisten tcp`
(stopped afterwards), 2026-12-18, against `crates/core/examples/lan_spike.rs`
serving with the TLS manager's config on this machine's LAN address.

## Results

Each case is a window in its own in-memory partition, with
`desktop/src/lan-pin.js`'s proc installed (`pinTeamSession`).

| Case | Window |
|---|---|
| Good: our CA's leaf for 192.168.0.126, pin = our CA | loaded, "crewline lan spike ok" |
| Wrong CA: another team's server, pin = our CA | refused (`ERR_FAILED`); helper: "the chain does not reach the pinned CA" |
| Wrong host: our CA's leaf for 192.168.0.99, served on 192.168.0.126 | refused; helper: "the certificate is not for 192.168.0.126" |
| Control: no proc on the partition | refused, `ERR_CERT_AUTHORITY_INVALID` |
| Leaf for 192.168.0.126 + example.com from our constrained CA | loaded (see below) |

## What Chromium hands the proc

- `request.certificate` carries the chain the server sent: 2 certificates
  (leaf, then our CA), with Chromium's own verdict
  `net::ERR_CERT_AUTHORITY_INVALID` (-202). So the CA certificate is
  available from the chain; the helper also takes a stored copy.
- The proc also sees Chromium's own background TLS in that partition (here
  `redirector.gvt1.com`, the component updater). The helper refuses
  anything that does not chain to the team CA, which keeps a team window
  talking only to its team. Public-server teams never get the proc.

## Decisions

- Keep the helper (`desktop/src/lan-pin.js`, about 40 lines of logic plus
  comments): `pinTeamSession(session.fromPartition('persist:team-<id>'),
  { pin, storedCaPem })`, set only for teams on the local network. Wiring
  into the Join a team windows is wave 2 (moves owns `desktop/src/main.js`).
- The helper does not evaluate the CA's name constraints (Node's
  X509Certificate does not expose them), so the last row loads. Inside a
  pinned window that is harmless: whoever holds the CA key can sign a
  conforming leaf for the same host. The Rust verifier does enforce them.
- `node --test test/lan-pin.test.js` covers good chain, through an
  intermediate, stored CA copy, wrong CA (also with our CA sent beside a
  foreign leaf), wrong host, out of date, a CA as the leaf, and the proc's
  accept and refuse codes, on fixed openssl-made certificates.

## How it was run

A scratch app (not in the repo; name `lan-pin-spike`, so nothing touched
`~/.config/Crewline`), the main checkout's Electron binary read-only, and
`--user-data-dir` in the scratch area:

```js
app.on('window-all-closed', () => {});
const ses = session.fromPartition('team-spike-0');
pinTeamSession(ses, { pin }, log);
const w = new BrowserWindow({ show: false, webPreferences: { session: ses, sandbox: true, contextIsolation: true } });
w.webContents.on('did-finish-load', ...); w.webContents.on('did-fail-load', ...);
w.loadURL('https://192.168.0.126:47220/');
```

```bash
Xvfb :96 -nolisten tcp &
DISPLAY=:96 electron --no-sandbox --user-data-dir=<scratch>/profile <scratch>/app
```

`--no-sandbox` was needed only because the unpackaged Electron's
`chrome-sandbox` is not setuid here; it does not touch certificate checks.
