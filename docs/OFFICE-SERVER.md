# Office server: one Linux machine, reached by IP

A Teambrew server for a team in one office: a Linux machine that stays on,
reached at its address on the office network (`https://192.168.1.20:47300`),
with no domain and no proxy. Teambrew makes its own certificate authority
for the team; the desktop apps pin it, so nobody clicks through a warning.

The server runs on **Linux**. Teammates use the desktop app (Windows or
Linux) or any browser.

## Quick start: git clone, then one command

On the office machine, as the person who will look after it (no root needed):

```bash
git clone https://github.com/Dhiva-Labs/crewline
cd crewline
./scripts/install-server.sh --start
```

It builds Teambrew (Rust and, once, Node.js for the web interface; it says
how to install them if they are missing), puts the binary in
`~/.local/bin/teambrew`, keeps the server's data in
`~/.local/share/teambrew-server`, and prints:

```text
Public address:      https://192.168.1.20:47300
Team CA fingerprint: YP4Q-3QXI-A5VN-AX6R

ADMIN KEY (shown once, works once, valid until 2026-12-28T09:00:00Z):

  NRhSWig0Ak6hN1pOkMbKg6QrX7vfijrxbEq76agdZJU

Setup string: paste it into the desktop app (Join a team, then "I'm setting up this server"):

  https://192.168.1.20:47300/setup-server#token=NRhS…&ca=w_kN…&id=01a2…
```

Then, in the **desktop app** on your own computer:

1. On the first screen choose **I set up an office server** (or, later,
   **Join a team** in the sidebar, then **I'm setting up this server (I have
   the admin key)**).
2. Paste the **setup string**. (Or enter the address, the team CA
   fingerprint and the admin key apart.)
3. Teambrew checks that the machine answering at that address has that
   fingerprint, and that the key is right, then opens the server's setup in
   its own window: your name, email and password, then the workspace name,
   email (optional) and a checklist. Turn on two-factor sign-in when it asks.
4. You are the owner. **Admin** is in the team window: People and roles,
   Invites, Sessions, Keys and ownership, Email, Backups.

Everyone else joins with an **invite link** from Admin, then Invites: they
paste it into Join a team in their app, or open it in a browser.

`--start` keeps the server running in that terminal. For an always-on
server, see [Always on](#always-on-systemd).

### Options

```bash
./scripts/install-server.sh --ip 192.168.1.20 --port 47300   # choose the address and port
./scripts/install-server.sh --data-dir /srv/teambrew         # keep the data elsewhere
./scripts/install-server.sh --binary ./teambrew              # use a binary you built or downloaded
./scripts/install-server.sh --systemd                        # prepare the always-on service
./scripts/install-server.sh --domain https://plan.example.com   # a real domain, with a proxy in front
./scripts/install-server.sh --dry-run                        # show the steps, change nothing
```

Running it again is safe, even while the server runs: it rebuilds, and keeps
the data, the address and the keys. A server with no owner yet gets a new
admin key only when you ask: `teambrew admin-key --data-dir …`.

### By hand (two commands)

```bash
teambrew init --lan --data-dir ~/.local/share/teambrew-server    # add --ip / --port to choose
teambrew serve --data-dir ~/.local/share/teambrew-server
```

`teambrew init --lan --start` does both. `serve` needs no other flags: the
address, port and certificate were saved by `init`.

## What only you can do on the machine

The script never uses `sudo` and never changes a firewall. These are yours:

- **Open the port** (47300 unless you chose another) in this machine's
  firewall, for the office network only:
  `sudo ufw allow from 192.168.0.0/16 to any port 47300 proto tcp`
- **Reserve the address** in your router (a DHCP reservation), so the
  machine keeps `192.168.1.20`. If it changes, teammates use **Reach … at a
  new address** in their sidebar; the pinned certificate keeps them safe.
- **Always on**: the systemd steps below.

## Always on (systemd)

```bash
./scripts/install-server.sh --systemd
```

writes `~/.local/share/teambrew-server/teambrew-office.service` (from
`packaging/systemd/teambrew-office.service`: runs as you, writes only to the
data folder, restarts on failure) and prints the three commands to install it:

```bash
sudo cp ~/.local/share/teambrew-server/teambrew-office.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now teambrew-office
journalctl -u teambrew-office -f
```

## Docker instead

`docker/compose.lan.yaml` runs the same office server in Docker with host
networking (so it binds the machine's office address and names it in its
certificate):

```bash
./docker/build-image.sh teambrew:local
export TEAMBREW_IMAGE=teambrew:local
docker compose -f docker/compose.lan.yaml run --rm teambrew init --lan --ip 192.168.1.20
docker compose -f docker/compose.lan.yaml up -d
```

## The admin key

- `teambrew init --lan` prints it once. It **works once**, **runs out after
  7 days**, and only its SHA-256 hash is stored (`<data>/admin-key`).
- Whoever uses it first becomes the owner. Keep it private until then.
- Lost it, or it ran out? On the server: `teambrew admin-key --data-dir …`
  (or `teambrew setup-link --lan`). The old one stops working at once.
- A browser works too: open the setup string itself. The browser warns about
  the certificate; continue only if the issuer "Teambrew team CA" shows the
  SHA-256 certificate fingerprint `init` printed.
- After setup, **Admin → Keys and ownership → Make a new admin key** gives
  the owner a recovery key: it resets the owner's password and clears
  two-factor sign-in, works once, for 7 days, and a newer one kills it.

The desktop app says plainly what went wrong: *That admin key is not right*,
*This admin key was already used*, *This admin key expired*, *Fingerprint
mismatch* (another machine is answering at that address: stop), or *Can't
reach* (the server is not running, or the port is closed in its firewall).

## Running the team

All in the team window's **Admin**, for the owner and admins:

- **People and roles**: change roles (member, guest, admin), per-project
  roles, disable and re-enable, reset links. You can have several admins.
- **Invites**: invite links, revoke, reissue.
- **Sessions**: signed-in devices, end one or all; connected Claude apps.
- **Keys and ownership** (the owner): the team CA fingerprint, the key
  exchange in use, a new admin key, **rotate the team CA** or the **instance
  key** (teammates then join again with a new invite link; the server
  restarts itself to use the new key), and **hand over ownership** (the new
  owner gets every right; you stay as an admin). Each asks for your password
  again, and your authenticator code when two-factor sign-in is on, and is
  written to the activity log by fingerprint, never by key.
- There is always exactly one owner, who can't be demoted or disabled. To
  leave, hand over ownership first. From the shell, the owner's way back in
  is `teambrew admin reset-password <email> --clear-two-factor`.

## Updating

```bash
cd crewline && git pull && ./scripts/install-server.sh --systemd
sudo systemctl restart teambrew-office
```

The server upgrades its data file on start, with a snapshot first.

## Security notes

The connection uses TLS 1.3 with the hybrid post-quantum key exchange
X25519MLKEM768 first (X25519 for older clients). Passwords are Argon2id;
tokens and keys are stored as SHA-256 hashes. What is and isn't
post-quantum: [SECURITY-PQ.md](SECURITY-PQ.md).

## Tested

2026-12-21, branch `feat/office-server`.

**The ThinkPad (192.168.0.133) was offline** for the whole session (no ARP
answer, "No route to host"; nothing on the subnet answered SSH as it), so
the planned laptop run did not happen. The stand-in was a second network
host on this machine: a Debian container on Docker's bridge (its own
address, 172.17.0.2), running the **static release binary** built by
`scripts/build-static.sh`, reached from the desktop (172.17.0.1) over the
bridge. A bridge exercises a second host address and TLS between network
namespaces, not a real NIC, a host firewall or mDNS. The systemd unit was
checked with `systemd-analyze verify` but not started (that needs root), and
`docker/compose.lan.yaml` was not run. Run the same spec against the laptop with:

```bash
# on the server machine
teambrew init --lan --data-dir ~/teambrew-office-test && teambrew serve --data-dir ~/teambrew-office-test
# on the desktop machine, with the setup string it printed
TEAMBREW_OFFICE_SETUP='https://<ip>:47300/setup-server#token=…&ca=…&id=…' \
  npx --prefix ui playwright test e2e/office-remote.spec.ts --project=chromium
```

What ran, and passed:

| Check | Result |
|---|---|
| `teambrew init --lan` in the container, no flags but the data folder | Picked 172.17.0.2:47300 itself; printed the address, fingerprint, admin key, setup string, browser certificate fingerprint. `teambrew serve --data-dir …` started with no other flags. |
| Claim with the desktop core's pinned client (`/api/lan/claim`) | Wrong key: *That admin key is not right*. Wrong typed fingerprint and a wrong `ca=` in the setup string: *Fingerprint mismatch* naming both. Closed port: *Can't reach … port … firewall*. Right string: team saved, first window opens `/setup-server#token=…`. Used key afterwards: *already used*. |
| `e2e/office-remote.spec.ts` (Chromium, `--ignore-certificate-errors-spki-list` with the pinned CA key only) | Claimed from the desktop UI, owner set up in the pinned window, invite created, a second person joined in another pinned window, the owner's new task appeared for the teammate live, and the teammate's rename appeared for the owner live. |
| The real desktop app (Electron 45 under a private Xvfb `:92`, its own `--profile-dir` and `--data-dir`) | First screen "I set up an office server", pasted the setup string; Electron opened the team in its pinned partition; owner setup to the end; Admin → Keys and ownership showed the fingerprint, instance key and key exchange. |
| Key exchange (box run with `TEAMBREW_TLS_DEBUG=1`) | Every connection from Electron, Chromium and the desktop core's pinned client: **X25519MLKEM768**. One `secp384r1` connection per run came from the box's own address during setup's Step 4 (its self-check); which client picks P-384 there is not yet pinned down. `openssl s_client -groups X25519MLKEM768` negotiates it; `-groups X25519` and `-groups P-256` still connect. |
| Live CA rotation (a box on this machine) | Rotate from the API: the server exited with 75, started again serving the new CA; the old pin was refused (UnknownIssuer); a fresh join with the probed new fingerprint worked. |
| Re-running `install-server.sh` while the server runs | Skipped `init`, kept the keys, exit 0. |
| `e2e/office.spec.ts` (a box on this machine's LAN address) | Claim, wrong key, wrong fingerprint, owner setup, Admin, Keys: a new admin key with a wrong then right password; the used key refused. |
| Rust | `server_admin_key` (single use, regeneration, expiry, wrong key, two racing claims make one owner), `server_keys` (fresh password and 2FA code, new admin key kills the old, CA and instance key rotation logged, ownership handed over with one owner at every moment, owner can't be demoted or disabled, several admins), `server_roles`, `log_rules`, `server_setup`, `server_accounts`, `integration_lan_join`, `integration_lan_host`, `lan_tls`, `lan_listener`, the core unit tests; `clippy -D warnings`. |
| Static binary | `scripts/build-static.sh` builds with aws-lc (a small shim for glibc's C23 names when there is no musl-gcc); the static binary served the container box. |
