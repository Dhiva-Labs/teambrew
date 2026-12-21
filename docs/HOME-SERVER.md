# Home server, NAS or LAN-only

Plan: section 9.2, "Home server, NAS or LAN-only". Caddy's automatic
certificate needs ports 80 and 443 reachable from the internet. A box behind
a home router, behind CGNAT (where your provider shares one public address
among many homes), or meant to stay on the LAN may not have that. Pick one
route; each has a recipe below.

| Route | What you get | What it costs |
|---|---|---|
| **Teambrew's own certificate** (`teambrew init --lan`, [OFFICE-SERVER.md](OFFICE-SERVER.md)). Recommended. | HTTPS with no domain and no Caddy; the desktop app pins the team's CA from the invite and joins with no warning. | Browsers and phones show a certificate warning on each new device, and likely again later. Comes with L1. |
| **A tunnel** (Cloudflare Tunnel, ngrok) | Behaves like a public server; claude.ai can connect. | Traffic passes through the tunnel provider, which becomes the trusted proxy. |
| **A real domain with a DNS-challenge certificate** | Trusted HTTPS on the LAN with no open ports. | Caddy needs API access to your DNS provider (unverified; confirm in M4). claude.ai cannot reach it. |
| **Caddy's internal CA** | HTTPS with no domain. | Every device must trust Caddy's root certificate, or browsers warn. |
| **Plain http on the LAN** | Simplest. | Passwords and cookies cross the LAN unencrypted; no PWA; a permanent warning for admins; no Google Calendar. |

All of them start from the server package or compose *(server slice;
docs/INSTALL-server.md)*. Give the box a fixed address (a DHCP reservation in
your router), so its address never changes under your team.

## 1. Teambrew's own certificate (L1)

`teambrew init --lan` sets up built-in TLS with a CA of the team's own,
uses the box's IP address as the public address (`https://192.168.1.20:<port>`)
and needs no Caddy. The whole recipe, from `git clone` to the owner signed in
from the desktop app with the one-time admin key, is in
[OFFICE-SERVER.md](OFFICE-SERVER.md).

## 2. A tunnel

**Cloudflare Tunnel**, with a domain on Cloudflare:

```bash
# on the box, with Teambrew on 127.0.0.1:8080
cloudflared tunnel login
cloudflared tunnel create teambrew
cloudflared tunnel route dns teambrew plan.example.com
cat > ~/.cloudflared/config.yml <<'EOF'
tunnel: teambrew
credentials-file: /home/you/.cloudflared/<tunnel id>.json
ingress:
  - hostname: plan.example.com
    service: http://127.0.0.1:8080
  - service: http_status:404
EOF
sudo cloudflared service install
```

Teambrew settings:

```bash
TEAMBREW_PUBLIC_URL=https://plan.example.com
TEAMBREW_BIND=127.0.0.1:8080
TEAMBREW_TRUSTED_PROXIES=127.0.0.1    # cloudflared connects from this machine
```

cloudflared sends the visitor's address in `X-Forwarded-For` and
`Cf-Connecting-IP`; Teambrew reads `X-Forwarded-For` from the trusted proxy.
Leave Cloudflare's own caching off for this name (the default for
non-static paths): live updates and `/mcp` stream.

**ngrok** works the same way for a quick trial: `ngrok http
--url=plan.example.ngrok.app 8080`, with that address as
`TEAMBREW_PUBLIC_URL`. A free ngrok address can change; a reserved one
cannot.

**Tailscale** (a private network rather than a public name) is likely to
work but is untested with Teambrew; test it before relying on it.

## 3. A real domain with a DNS-challenge certificate

You own `example.com` and its DNS is at a provider Caddy has a module for
(Cloudflare, Route 53, deSEC and others). `plan.example.com` points at the
box's LAN address (`192.168.1.20`) in public DNS; nobody outside can reach
it, but Let's Encrypt never needs to: Caddy proves the name through a DNS
record instead.

Caddy needs the provider's module, which the Ubuntu package lacks. Build
one with it (`xcaddy build --with github.com/caddy-dns/cloudflare`), or use
`caddy add-package github.com/caddy-dns/cloudflare` on a Caddy from the
official repository. Then:

```caddy
plan.example.com {
	tls {
		dns cloudflare {env.CF_API_TOKEN}
	}
	reverse_proxy 127.0.0.1:8080 {
		flush_interval -1
	}
}
```

with a Cloudflare API token limited to "Zone, DNS, Edit" for that zone, set
in Caddy's environment (`sudo systemctl edit caddy`:
`Environment=CF_API_TOKEN=…`). Unverified: confirmed for Teambrew in M4.

Some home routers refuse DNS answers that point at private addresses ("DNS
rebinding protection"). If the name doesn't resolve on the LAN, allow it in
the router, or add it to the router's or the PC's hosts file.

## 4. Caddy's internal CA

For a local name (`teambrew.home.arpa`) or the IP address itself:

```caddy
teambrew.home.arpa, 192.168.1.20 {
	tls internal
	reverse_proxy 127.0.0.1:8080 {
		flush_interval -1
	}
}
```

Caddy makes its own root certificate. Every device that opens Teambrew must
trust it, or browsers warn:

```bash
# the root certificate, on the box (Caddy from the Ubuntu package):
sudo cat /var/lib/caddy/.local/share/caddy/pki/authorities/local/root.crt
sudo openssl x509 -in /var/lib/caddy/.local/share/caddy/pki/authorities/local/root.crt -noout -fingerprint -sha256
```

Install `root.crt` on each device (Linux: copy it to
`/usr/local/share/ca-certificates/teambrew-caddy.crt` and run `sudo
update-ca-certificates`; Windows: double-click, "Install Certificate", Local
Machine, "Trusted Root Certification Authorities"; phones: their settings'
certificate pages). Compare the SHA-256 fingerprint before you trust it.
Firefox keeps its own list unless `security.enterprise_roots.enabled` is on.

`teambrew doctor` and setup report "certificate not publicly trusted"
*(server slice)*. The desktop app joins only after you compare and accept
the root's fingerprint on its Join screen (from L1; likely).

## 5. Plain http on the LAN

Only on a network you control and trust:

```bash
TEAMBREW_PUBLIC_URL=http://192.168.1.20:8080
TEAMBREW_BIND=0.0.0.0:8080
TEAMBREW_ALLOW_INSECURE_HTTP=true
```

No proxy. If ufw is on: `sudo ufw allow from 192.168.1.0/24 to any port 8080
proto tcp`. Passwords and session cookies cross the LAN unencrypted, and
cookies lose their Secure flag. The PWA cannot be installed (browsers want
HTTPS; to confirm in M4), admins see a permanent warning banner, and Google
Calendar cannot be connected.

**Loopback only** needs no override: `TEAMBREW_PUBLIC_URL=http://127.0.0.1:8080`
is allowed for one person using the server on the same machine (under WSL,
or through an SSH tunnel: `ssh -L 8080:127.0.0.1:8080 box`).
