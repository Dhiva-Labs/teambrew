# Security

Plan: section 10, and 9.7 for releases. This page is the short version: what
Crewline protects, how releases are signed, and how to check what you
downloaded.

## Reporting a problem

Use GitHub's private vulnerability reporting on the repository (Security,
"Report a vulnerability") rather than a public issue. (To switch on before
the repository goes public.) Release notes flag every security fix, and the update check carries
the same flag, so `crewline doctor` and the app say "it fixes a security
problem".

## Defaults

- **No telemetry.** The only connection Crewline makes by itself is the
  daily update check on servers and the GitHub `.deb`: one request for a
  small signed file, sending nothing about the install. Switch it off with
  `crewline update-check --off` or `CREWLINE_UPDATE_CHECK=off`. Email,
  Google Calendar and OAuth client checks connect out only when you set them
  up.
- **The desktop app** listens on 127.0.0.1 only. A per-launch secret reaches
  the program over stdin, never on the command line or in a file, and the
  window sends it only to its own address. Another user on the computer is
  refused.
- **Files.** The data folder is 700 and every file in it 600: the database,
  backups, snapshots and secrets. `crewline serve`, `backup`, `migrate
  --check`, `update-check` and `reminders` refuse a data folder that belongs
  to another user, so a plain `sudo crewline backup` can't leave root-owned
  files behind; run them as the folder's owner (`sudo -u crewline ...`).
  `doctor` only reads, and flags a folder that isn't yours. There is no
  encryption at rest; full-disk encryption covers a lost laptop.
- **Files from outside are hostile.** Restores and imports run the integrity
  check with SQL in the file switched off, compare the whole schema, refuse
  a newer file, and check the log's triggers, before anything is replaced.
- **The activity log** is append-only, enforced by triggers that every start
  checks.
- **Servers** need a public address, HTTPS by default, and believe forwarded
  client addresses only from the proxies you name. Sign-in has its own rate
  limits, a cap on concurrent password hashes, per-device sessions stored
  only as hashes, and optional two-factor *(server slice)*.
- **API tokens** are shown once and stored as hashes. Desktop tokens work
  only over stdio, never over the network *(AI slice)*.

## The service

The package's systemd unit (`packaging/systemd/crewline.service`) runs
Crewline as its own `crewline` user with no capabilities, a read-only system
(`ProtectSystem=strict`), only `/var/lib/crewline` writable, no access to
home folders, a system-call filter and `NoNewPrivileges`. `systemd-analyze
security` rates it 1.2 ("OK"; 0 is the most locked down). The Docker image
runs as non-root with a read-only root filesystem *(server slice)*.

Run admin commands as that user, so files keep their owner:
`sudo -u crewline crewline doctor --data-dir /var/lib/crewline`.

## fail2ban and Claude's addresses

The optional jail (`packaging/fail2ban/`) reads nginx's access log and bans
an address for an hour after 10 failed sign-ins, two-factor codes or `/mcp`
token checks in 10 minutes. Its `ignoreip` holds Anthropic's outbound
ranges, from which claude.ai connectors reach `/mcp`: every Claude user
shares them, so banning one would cut off everyone's Claude. Crewline limits
those calls by token instead. The ranges come from
<https://platform.claude.com/docs/en/api/ip-addresses> (outbound:
`160.79.104.0/21` and `153.61.208.0/20`, checked 2026-12-18); check the page
when you install.

## Releases are signed

Every release comes with:

- `SHA256SUMS`: the SHA-256 of every binary and package
- `SHA256SUMS.sig`: an Ed25519 signature of that file, made with Crewline's
  release key. The key is kept offline, never on GitHub or a build machine,
  and is separate from the Android and Store signing keys.
- `crewline-release.json`: what the update check reads, signed with the
  same key (with a context string, so neither signature can stand in for
  the other)
- GitHub build attestations for every file, made by the release workflow

### Checking a download

You need `crewline-release.pub.pem`, the release key's public half,
published with the docs and in the repository once the first release is
out (docs/RELEASING.md).

```bash
# 1. The checksum file is the one the release key signed.
openssl pkeyutl -verify -pubin -inkey crewline-release.pub.pem -rawin \
    -in SHA256SUMS -sigfile SHA256SUMS.sig
# 2. Your download matches it.
sha256sum -c --ignore-missing SHA256SUMS
# 3. Optional: GitHub built it from this repository's workflow.
gh attestation verify crewline_1.2.3_amd64.deb --repo Dhiva-Labs/crewline
```

`crewline update-check --verify-file crewline-release.json` checks the update
file with the key built into your `crewline`.

The snap is signed by the Snap Store, and the Microsoft Store package by
the Store.
