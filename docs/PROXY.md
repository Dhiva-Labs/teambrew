# Behind your existing proxy

Plan: section 9.2. For a host where ports 80 and 443 already belong to a web
server (nginx, Caddy or Traefik), Teambrew runs on a loopback port and your
proxy sends one name to it. The compose variant of this is
`compose.proxy.yaml` *(server slice, docker/)*; the package listens on
`127.0.0.1:8080` by default.

## The three things every proxy setup needs

1. **The Host header, passed on unchanged.** Teambrew answers only requests
   for the name in `TEAMBREW_PUBLIC_URL` (the Host allowlist).
2. **Forwarded client addresses, trusted only from the proxy.** The proxy
   must *overwrite* `X-Forwarded-For` with the address it sees (never append
   to what the client sent), and `TEAMBREW_TRUSTED_PROXIES` names the proxy:
   `127.0.0.1` on the same machine, or the compose network's gateway with
   `compose.proxy.yaml`. Sign-in rate limits depend on this. `teambrew
   doctor` checks that it sees real client addresses *(server slice)*.
3. **No buffering on live updates and `/mcp`.** Both stream. Teambrew sends
   `X-Accel-Buffering: no` on them, and the snippets below turn buffering off
   for `/api/events/live`, `/api/live` and `/mcp`.

Set in `/etc/teambrew/teambrew.env` (package) or `.env` (compose):

```bash
TEAMBREW_PUBLIC_URL=https://plan.example.com
TEAMBREW_BIND=127.0.0.1:8080
TEAMBREW_TRUSTED_PROXIES=127.0.0.1
```

## nginx

Use `packaging/nginx/teambrew.conf` as it is: it proxies to
`127.0.0.1:8080`, overwrites `X-Forwarded-For`, rate-limits sign-in, keeps
sign-in replies uncompressed and turns buffering off on the live routes.
Then `sudo certbot --nginx -d plan.example.com`. With `compose.proxy.yaml`,
change the `upstream` port to the one the override publishes.

The parts that matter if you merge it into an existing server block:

```nginx
proxy_set_header Host $host;
proxy_set_header X-Forwarded-For $remote_addr;     # overwrite, never $proxy_add_x_forwarded_for
proxy_set_header X-Forwarded-Proto $scheme;

location ~ ^/(api/live|api/events/live|mcp)(/|$) {
    proxy_pass http://127.0.0.1:8080;
    proxy_http_version 1.1;
    proxy_set_header Connection "";
    proxy_buffering off;
    proxy_cache off;
    proxy_read_timeout 1h;
    gzip off;
}
```

The optional fail2ban jail (`packaging/fail2ban/`) reads this server's
access log; docs/SECURITY.md says why it never bans Claude's addresses.

## Caddy

Add a site block (`packaging/caddy/Caddyfile`):

```caddy
plan.example.com {
	reverse_proxy 127.0.0.1:8080 {
		flush_interval -1
	}
}
```

Caddy passes the Host header on, and sets `X-Forwarded-For` to the client it
sees, ignoring what the client sent (unless you configured Caddy's own
`trusted_proxies`, for a proxy in front of Caddy). `flush_interval -1` sends
every streamed event at once. Leave `encode` out of this site: sign-in
replies stay uncompressed.

## Traefik

With Traefik v3 and its file provider (for example
`/etc/traefik/dynamic/teambrew.yml`), for Teambrew on `127.0.0.1:8080`:

```yaml
http:
  routers:
    teambrew:
      rule: Host(`plan.example.com`)
      entryPoints: [websecure]
      service: teambrew
      tls:
        certResolver: letsencrypt     # your resolver's name
  services:
    teambrew:
      loadBalancer:
        passHostHeader: true
        responseForwarding:
          flushInterval: 1ms          # stream live updates and /mcp at once
        servers:
          - url: http://127.0.0.1:8080
```

Traefik replaces incoming `X-Forwarded-*` headers unless the entry point's
`forwardedHeaders.trustedIPs` names the sender, so a client cannot choose
its own address; keep it that way for the entry point Teambrew uses. It
flushes `text/event-stream` replies at once by itself; the `flushInterval`
covers the rest. (Not yet tried against Teambrew: check live updates and
`/mcp` once, as below.)

With Traefik in Docker and Teambrew in the same compose project, use labels
on the Teambrew service instead, and set `TEAMBREW_TRUSTED_PROXIES` to
Traefik's address on that network:

```yaml
labels:
  - traefik.enable=true
  - traefik.http.routers.teambrew.rule=Host(`plan.example.com`)
  - traefik.http.routers.teambrew.entrypoints=websecure
  - traefik.http.routers.teambrew.tls.certresolver=letsencrypt
  - traefik.http.services.teambrew.loadbalancer.server.port=8080
  - traefik.http.services.teambrew.loadbalancer.responseforwarding.flushinterval=1ms
```

## Check it

```bash
curl -sI https://plan.example.com/healthz              # 200
curl -sN https://plan.example.com/api/events/live      # 401 at once, not after a minute
sudo -u teambrew teambrew doctor --data-dir /var/lib/teambrew
```

Then sign in, open a project in two browsers, and change a task in one: the
other should show it within a second. If it shows only after a reload or a
long pause, the proxy is buffering the live route.
