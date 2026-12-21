# Installing a Teambrew team server

A team server keeps one workspace for a team, from a few people to low
hundreds. Everyone signs in with their own email and password; the owner
invites the rest. It is the same `teambrew` program as the desktop app,
started as `teambrew serve` without `--desktop`.

This is a first draft (milestone M1). It was tried on one machine with Docker
on `localhost`: compose with Caddy and its internal CA, and
`compose.proxy.yaml` behind the nginx site below, through setup, sign-in,
live updates, a backup and a restore. The "fresh VM in under 15 minutes"
check is still to do.

> **Before you start**
> - A domain or subdomain you control, with an A (or AAAA) record pointing at
>   the server's public address, for example `plan.example.com`.
> - Ports 80 and 443 open in the cloud firewall, or forwarded on a home
>   router. Caddy needs both to get its certificate. No public ports? See
>   "Home server, NAS or LAN only" below.
> - Ports 80 and 443 already used by another web server? Use "Behind your
>   existing proxy" below.
> - Docker with the compose v2 plugin: `docker compose version` works.
> - Local disk for the data. Never NFS or SMB: Teambrew refuses to start on a
>   network filesystem, and `teambrew doctor` says so.
> - RAM: a small VPS is the target (measured in M4).

## 1. Docker Compose with Caddy (the default)

The files are in `docker/`: `compose.yaml`, `Caddyfile`, `.env.example`, and
the optional `compose.proxy.yaml`.

1. Check the box above: DNS points here, and ports 80 and 443 are open.
2. Copy the files to the server, for example into `/opt/teambrew`.
3. `cp .env.example .env` and set `TEAMBREW_PUBLIC_URL`, the one required
   value: `TEAMBREW_PUBLIC_URL=https://plan.example.com`.
4. `docker compose up -d`
5. `docker compose exec teambrew teambrew setup-link`, and open the link it
   prints.
6. **If the link doesn't open:** run `docker compose ps` and
   `docker compose logs caddy`. Most failures are DNS not yet pointing here,
   or port 80 or 443 blocked. `setup-link` itself checks that the name
   resolves and that an HTTPS request to the address works, and says which
   certificate answered (publicly trusted, Caddy's internal CA, or plain
   http). It can't tell from inside the container whether the ports are open
   to the internet.

What runs:

| Part | Detail |
|---|---|
| Image | a static binary on an empty base, non-root (uid 65532), read-only root filesystem; its health check runs `teambrew healthcheck` |
| Volumes | `teambrew_data` (the workspace, its secrets file and backups) and `caddy_data` (Caddy's certificates) |
| Networking | Teambrew publishes no ports. Only Caddy reaches it, and Teambrew believes forwarded client addresses only from Caddy's fixed address on the compose network (`TEAMBREW_TRUSTED_PROXIES`). |
| Tags | pin `:1`; it gets fixes, never a breaking change |

Build the image yourself (until images are published): `./docker/build-image.sh teambrew:local`,
then set `TEAMBREW_IMAGE=teambrew:local` in `.env`.

### Behind your existing proxy (`compose.proxy.yaml`)

For a host whose ports 80 and 443 already belong to nginx or another Caddy:

```bash
docker compose -f compose.yaml -f compose.proxy.yaml up -d
```

- Caddy is left out, and Teambrew listens on `127.0.0.1:8080` only
  (`TEAMBREW_PORT` changes it).
- Docker's port mapping makes requests arrive from the compose network's
  gateway, so the override trusts that gateway (`172.30.157.1`, or
  `TEAMBREW_GATEWAY`).
- Your proxy must overwrite `X-Forwarded-For` with the client's address,
  never append to what the client sent; pass the `Host` header as the
  browser sent it (nginx: `$http_host`, which keeps a non-default port); and not
  buffer `/api/events/live` (live updates) or `/mcp`. `docker/nginx-teambrew.conf` is a ready nginx
  site, with a sign-in rate limit and gzip off on sign-in replies; get HTTPS
  with `sudo certbot --nginx -d plan.example.com`.
- `teambrew doctor` (run in the container) shows the last client address it
  saw and whether a trusted proxy sent it.

## 2. First run: setup

The server will not start without its public address, and refuses plain
`http://` except on `127.0.0.1` or `localhost` (or with
`TEAMBREW_ALLOW_INSECURE_HTTP=true`, below).

With no owner yet, the server is in setup mode: every page but setup and
`/healthz` answers "setup required", so Docker's health check still passes.
It writes a one-time token to `/data/setup-token` and logs the link
(`https://plan.example.com/setup-server#token=…`). The token is after the
`#`, which never reaches a proxy's logs. Nobody can claim the server by
visiting first.

1. **The owner:** name, email and a password of at least 12 characters. The
   token is used up, and you stay signed in. (Importing a desktop workspace
   is offered here too; it arrives with the desktop app's "Move to a
   server".)
2. **The workspace:** name, timezone, working days.
3. **Email (optional):** your provider's SMTP or a transactional sender, on
   port 587 (STARTTLS) or 465 (TLS), with a test send. Without email,
   invites are links you copy and send yourself, notifications stay in the
   app, and the admin page shows "Email is not configured".
4. **Checks:** the address, HTTPS and its certificate, proxy headers, local
   disk, the backup folder and the first backup; then a checklist
   (two-factor sign-in, invite people, connect Claude, an off-server backup
   copy).

Close the browser at any step and open `/setup-server` again: it resumes at
the step reached (sign in first on another browser). Setup closes for good
after Step 4.

**Unattended installs:** create the owner from a Docker secret, never a plain
password variable (it would show in `docker inspect`):

```yaml
# compose.override.yaml
services:
  teambrew:
    environment:
      TEAMBREW_OWNER_EMAIL: you@example.com
      TEAMBREW_OWNER_PASSWORD_FILE: /run/secrets/owner_password
    secrets: [owner_password]
secrets:
  owner_password:
    file: ./owner_password.txt
```

or `docker compose exec -T teambrew teambrew admin create-owner --email you@example.com --password-stdin < owner_password.txt`.
Both are ignored once an owner exists. The owner then signs in and finishes
Steps 2 to 4.

## 3. People

- **Invite:** Admin → Invites. Choose member (sees every project), guest
  (only the projects you pick) or, as the owner, admin. A link works once and
  for 7 days; it can be withdrawn or reissued. With email set up it is sent
  for you. An invite can claim a person already in the plan without a
  sign-in, so their tasks stay theirs.
- **Roles:** Admin → People and roles. Project roles are lead, editor,
  commenter and viewer; owners and admins lead every project, and members are
  editors where no role is set. The API enforces them, not just the page.
- **Two-factor sign-in:** My account. Owners and admins are reminded until
  they turn it on; it is never forced. Recovery codes are shown once.
- **Forgotten password:** an owner or admin uses "Create reset link" on the
  person's row and passes the link on (it works once, for 3 days; it can also
  turn off two-factor). The owner, or anyone, from the shell:

  ```bash
  docker compose exec teambrew teambrew admin reset-password you@example.com
  docker compose exec teambrew teambrew admin reset-2fa you@example.com
  ```

- **Offboarding:** "Disable" ends the person's sessions at once, revokes
  their API tokens and calendar subscribe links, and disconnects their
  Google Calendar link; "Re-enable" lets them sign in again (tokens and
  links stay revoked). From the shell:
  `teambrew admin disable-user <email>`, `enable-user`, `list-users`,
  `sign-out-everyone`.

## 4. Backups and restore

The server backs itself up every night (03:00 UTC; `TEAMBREW_BACKUP_HOUR`
changes it) into `/data/backups`, keeping 14. Each archive holds a checked
copy of the database and the secrets file (the key that encrypts two-factor
secrets, and the SMTP password), so **keep copies private**. The admin page
shows the last backup, with a red banner after 48 hours without one, and
"Back up now".

A copy on the same disk is not a backup. Copy the folder off the server, for
example with restic:

```bash
docker run --rm -v teambrew_teambrew_data:/data:ro -v ~/.config/restic:/cfg \
  restic/restic -r sftp:backup@nas:/teambrew --password-file /cfg/pass backup /data/backups
```

or rclone (`rclone sync /var/lib/docker/volumes/teambrew_teambrew_data/_data/backups remote:teambrew`).
Litestream is an optional extra for a continuous copy (losing about a second
on a crash); it is not tried with Teambrew yet.

**Restore** (the server must be stopped; every file is checked as hostile
first, and the current database is kept as a snapshot):

```bash
docker compose stop teambrew
docker compose run --rm teambrew restore /data/backups/teambrew-backup-<time>.tar
docker compose start teambrew
```

- It asks for confirmation, naming the backup's time and how many changes are
  dropped (`--yes` for scripts).
- Every restore raises the workspace's **epoch** above the backup's, the
  replaced database's and `--epoch-above <n>`, and prints it. Open windows
  reload; a window that has seen a higher epoch refuses to go on. On a fresh
  machine, pass the highest epoch any window has seen (the admin page's
  Backups section shows the current one).
- Passwords, two-factor and sessions come back as they were in the backup, so
  anything revoked or disabled after it is active again. The admin page warns,
  with "Sign everyone out now" and "Revoke every API token and calendar link";
  or restore with `--sign-out-everyone` and `--revoke-tokens`.

**Starting over** on a server whose data you don't need: `teambrew backup`
first, then `docker compose down`, remove only Teambrew's data volume (find
it with `docker volume ls`), keep `caddy_data`, and `docker compose up -d`.

## 5. Home server, NAS or LAN only

Caddy's automatic certificate needs ports 80 and 443 reachable from the
internet. Without that:

| Route | What you get | What it costs |
|---|---|---|
| **Caddy's internal CA**: set `TEAMBREW_PUBLIC_URL` to the box's name or IP, like `https://192.168.1.20` | HTTPS with no domain | Every device must trust Caddy's root certificate (`docker compose cp caddy:/data/caddy/pki/authorities/local/root.crt .`), or browsers warn. Setup reports "not publicly trusted". |
| **A tunnel** (Cloudflare Tunnel, ngrok) to a public HTTPS name | Works like a public server | Traffic passes through the tunnel provider; the tunnel is the trusted proxy |
| **A real domain with a DNS-challenge certificate** | Trusted HTTPS on the LAN with no open ports | Caddy needs a build with your DNS provider's plugin and an API key for it. Not tried yet (M4). |
| **Plain http on the LAN**: `TEAMBREW_PUBLIC_URL=http://192.168.1.20:8080`, `TEAMBREW_ALLOW_INSECURE_HTTP=true`, `TEAMBREW_LISTEN=0.0.0.0` and `TEAMBREW_GATEWAY=` (empty: no proxy in front, so no forwarded address is believed), with `compose.proxy.yaml` publishing the port on the LAN | Simplest | Passwords and cookies cross the LAN unencrypted, and cookies lose the Secure flag. Admins see a lasting warning. |

`http://127.0.0.1:<port>` or `http://localhost:<port>` is allowed without the
override, for one person on that same machine (under WSL, or through an SSH
tunnel). They still sign in.

Teambrew's own certificate for LAN boxes (`teambrew init --lan`) comes in a
later milestone (L1).

## 6. Without Docker: the static binary

```bash
sudo useradd --system --home /var/lib/teambrew --create-home teambrew
sudo install -m 0755 teambrew /usr/local/bin/teambrew
sudo -u teambrew TEAMBREW_PUBLIC_URL=https://plan.example.com teambrew serve --data-dir /var/lib/teambrew --bind 127.0.0.1:8080 --trusted-proxies 127.0.0.1
```

Put Caddy (`plan.example.com { reverse_proxy 127.0.0.1:8080 { flush_interval -1 } }`)
or the nginx site above in front, and run it from a systemd unit.

Traefik (not tried yet) needs the same three things: the Host passed on,
forwarded addresses it sets itself (Traefik drops a client's
`X-Forwarded-For` unless you trust the client), and no buffering, which is
its default for event streams:

```yaml
# dynamic configuration
http:
  routers:
    teambrew:
      rule: Host(`plan.example.com`)
      service: teambrew
      tls: { certResolver: letsencrypt }
  services:
    teambrew:
      loadBalancer:
        servers: [{ url: "http://127.0.0.1:8080" }]
``` The Debian
package with its hardened unit and `teambrew init` comes in M4.

## Settings

| Variable (or flag of `teambrew serve`) | What |
|---|---|
| `TEAMBREW_PUBLIC_URL` (`--public-url`) | Required. The address people open. |
| `TEAMBREW_BIND` (`--bind`) | Where it listens. Default `127.0.0.1:8080`; the image uses `0.0.0.0:8080`. |
| `TEAMBREW_TRUSTED_PROXIES` (`--trusted-proxies`) | Addresses or ranges whose `X-Forwarded-For` is believed, comma-separated. |
| `TEAMBREW_ALLOW_INSECURE_HTTP` | `true` allows a plain-http address beyond this machine. |
| `TEAMBREW_DATA_DIR` (`--data-dir`) | The data folder. |
| `TEAMBREW_BACKUP_HOUR` | The nightly backup's hour, UTC. |
| `TEAMBREW_OWNER_EMAIL`, `TEAMBREW_OWNER_PASSWORD_FILE`, `TEAMBREW_OWNER_NAME` | Unattended owner creation. |

Settings that could lock you out never live in the web page. The SMTP
password lives in `/data/secrets.json`, readable only by the service.
