# Spike 1: the window's secret header on every request

**Question (plan, M0 day-one spike 1):** does the desktop window's secret
header reach every request, live updates and new windows? Fallback: a
one-time launch code and a strict cookie.

**Result: it does. The header approach stays; the fallback is not needed.**
Run on 2026-12-17, Electron 45.7.0, Linux x86_64 under Xvfb.

## How it was tested

`desktop/test/spike-driver.js` runs inside an unpackaged app started with
`TEAMBREW_SPIKE_OUT=<file>` and `TEAMBREW_LOG_REQUESTS=1`, so teambrew logs
every request it serves with whether the secret came with it. The page and
a second window then make each kind of request, and the driver counts what
the server saw. Command:

```
TEAMBREW_SPIKE_OUT=out.json TEAMBREW_LOG_REQUESTS=1 env -u WAYLAND_DISPLAY \
  xvfb-run -a desktop/node_modules/.bin/electron desktop --ozone-platform=x11 \
  --data-dir=/tmp/spike/data --profile-dir=/tmp/spike/profile
```

## What the server saw

| Request | Reached with the secret |
|---|---|
| The page (`GET /`) | yes |
| Scripts and CSS (`/assets/*.js`, `*.css`) | yes |
| Fonts (`/assets/*.woff2`) | yes |
| `fetch` GET (`/api/state`) | yes (200) |
| `fetch` POST (`/api/setup`, `/api/projects`) | yes (200) |
| Live updates: `EventSource('/api/live')` | yes, 3 streams, first event received |
| A new window from `window.open('/settings')` | yes: its page, assets, fetch and EventSource; same session |

20 requests served, **0 without the secret, 0 refused**.

The shell adds the header in `session.webRequest.onBeforeSendHeaders` with
no URL filter: it parses each URL and adds the header only when the origin is
exactly `http://127.0.0.1:<port>` (`desktop/src/origin.js`, unit-tested:
`localhost:<port>`, another port, `https:`, a user:password prefix,
`[::1]` and look-alike hosts all get nothing). Any copy of the header the
page sets itself is dropped first. Separately, `onBeforeRequest` cancels
every request that is not for the app's own origin, so in the spike
`fetch('http://localhost:<port>/…')` and `fetch('http://127.0.0.1:<port+1>/')`
were both blocked before leaving the window.

## Related checks done with the spike

- **`kill -9` of the window stops the program.** Electron's main process
  was killed with SIGKILL; teambrew exited within 0.1 s, because its stdin
  (a socket pair from Node) was held by no other process. Repeated with the
  packaged `.deb` build: teambrew and every Electron helper were gone.
- **The secret is not visible to `ps`.** With the packaged app running, no
  64-hex string appeared in the arguments or environment of any of its
  processes; teambrew's command line is `teambrew serve --desktop`.
- The renderer ran with Chromium's sandbox on (no `--no-sandbox`).

## Not covered

- Windows (the Store build is M5) and the snap.
- A second real OS user: this machine has no passwordless sudo. A request
  without the header is refused (401) whoever sends it; `docs/M0.md` has the
  commands to check with a second account.
