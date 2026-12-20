---
title: Setting up a team server
summary: Run Crewline for your team with Docker and Caddy, then finish setup from the one-time setup link.
group: Team
keywords: server, docker, compose, caddy, https, setup link, install, vps, domain, dns, nginx, proxy, smtp, email, self-host
---
A team server is the same Crewline program, run for a team on a machine everyone can reach. Everyone signs in with their own email and password.

## Before you start

- A domain or subdomain, like `plan.example.com`, pointing at the server's public address.
- Ports 80 and 443 open, so Caddy can get a certificate.
- Docker with Compose: `docker compose version` works.
- Local disk for the data. Never a network share (NFS or SMB): Crewline refuses to start there.

## Install with Docker and Caddy

1. Copy the files from Crewline's `docker/` folder to the server, for example into `/opt/crewline`.
2. `cp .env.example .env` and set the one required value: `CREWLINE_PUBLIC_URL=https://plan.example.com`.
3. Start it: `docker compose up -d`
4. Get the setup link: `docker compose exec crewline crewline setup-link`, and open the link it prints.

If the link doesn't open, run `docker compose ps` and `docker compose logs caddy`. Most problems are DNS not pointing at the server yet, or port 80 or 443 blocked.

## Finish setup in the browser

The setup link holds a one-time token, so nobody can claim your server by visiting first. Then:

1. **The owner:** your name, email and a password of at least 12 characters.
2. **The workspace:** name, timezone and working days.
3. **Email (optional):** your provider's SMTP details, with a test send. Without email, invites are links you copy and send yourself.
4. **Checks:** the address, HTTPS, proxy, disk and the first backup, then a short checklist.

Close the browser at any step and open `/setup-server` again to carry on.

## Invite your team

In [Settings → People & access](/settings/access), **Invite someone** as a member (sees every project), a guest (only the projects you pick) or, as the owner, an admin. With email set up the invite is sent for you; otherwise copy the link. See [Roles and permissions](help:roles-and-permissions).

## Other ways to run it

- **Behind your own nginx or Caddy:** use `compose.proxy.yaml`. Crewline listens on `127.0.0.1:8080` only.
- **On a home server or NAS with no public ports:** use Caddy's internal certificate, a tunnel, or a DNS-challenge certificate. Plain http on the LAN works but sends passwords unencrypted.
- **Without Docker:** run the single `crewline` program with `crewline serve`, behind a proxy, from a systemd unit.

> **Tip:** The server backs itself up every night. Copy the backups off the server too. See [Backups and restore](help:backups-and-restore).
