# Upgrading Teambrew

Plan: section 9.5. Any 1.x upgrades to the latest 1.x with no manual step.
This page says how each install upgrades, what happens to your data when it
does, how to rehearse an upgrade first and how to go back.

> **Pre-release.** Parts of this page describe what other slices are
> building right now: `teambrew serve` as a team server, `teambrew init` and
> the Docker image (server slice), marked *(server slice)*; and the update
> notice and switch in the window, which the integration wave wires to
> `GET` and `PUT /api/ops/update-check`. The rest exists on this branch.

## From Crewline (before 0.3.0-pre.2)

Teambrew was called Crewline. The new name changes package, program and
folder names; your data moves over by itself:

- **Desktop (.deb):** `sudo apt install ./teambrew-desktop_….deb` replaces
  the `crewline-desktop` package. The first start of Teambrew moves
  `~/.local/share/crewline` to `~/.local/share/teambrew` (the workspace and
  its backups) and `~/.config/Crewline` to `~/.config/Teambrew` (the
  window's profile). On Windows: `%LOCALAPPDATA%\Crewline` to
  `%LOCALAPPDATA%\Teambrew`. If the old app is still open, Teambrew says so
  and moves nothing; close it and start Teambrew again. If the new folder
  is on another disk, the old one is copied and kept, with a note
  `MOVED-TO-TEAMBREW.txt` in it. Only the default folders move: a
  `--data-dir` you chose stays where it is. After the move, team servers
  you joined ask you to sign in again (Electron keeps sign-in cookies
  under a key named after the app).
- **The command:** `crewline` is now `teambrew` (`/usr/bin/teambrew`).
- **Environment variables:** `TEAMBREW_*`. The old `CREWLINE_*` names still
  work and print a one-line notice; rename them when you can.
- **Office server from `install-server.sh`:** run the new script; it moves
  `~/.local/share/crewline-server` to `~/.local/share/teambrew-server`
  (stop the old server first) and prints how to swap the
  `crewline-office` service for `teambrew-office`.
- **Server package (systemd):** the unit is now `teambrew.service`, the
  user `teambrew`, the data `/var/lib/teambrew` and the settings
  `/etc/teambrew/teambrew.env`. To move an existing server (as root):
  `systemctl disable --now crewline`, `mv /var/lib/crewline /var/lib/teambrew`,
  `mv /etc/crewline/crewline.env /etc/teambrew/teambrew.env` (and rename the
  variables in it, or leave them: both names work), `chown -R teambrew:teambrew
  /var/lib/teambrew`, then `systemctl enable --now teambrew`.
- **Docker:** the image is `ghcr.io/dhiva-labs/teambrew` and the data
  volume `teambrew_data`. To keep an old `crewline_data` volume, copy it
  before the first start: `docker run --rm -v docker_crewline_data:/from
  -v docker_teambrew_data:/to alpine cp -a /from/. /to/` (the `docker_`
  prefix is the compose project name).
- **Claude:** remove the old Crewline extension or plugin and install the
  Teambrew one (its settings are named `teambrew_token` and
  `teambrew_program`); make a new token if you like.
- **Google:** existing calendars and Drive folders are kept and found by
  their ids; the calendar's name changes to "Teambrew: <workspace>" at the
  next push, and each event is sent once more with the new link text.

Kept on purpose: backups named `crewline-backup-…` are still listed,
restored and pruned; the workspace file is still `crewline.db`; and the
keychain entry, sync headers and the LAN discovery type keep their old
names so that teammates on 0.3.0-pre.1 and 0.3.0-pre.2 still work together.

## How each install upgrades

| Install | How | Update notice |
|---|---|---|
| Docker Compose *(server slice)* | `docker compose pull && docker compose up -d` (pin the `:1` tag) | Yes: the update check |
| Server package (PPA) | `sudo apt update && sudo apt upgrade` | Yes |
| Server, static binary | Replace `/usr/bin/teambrew`, then `sudo systemctl restart teambrew` | Yes |
| Desktop `.deb` from GitHub | Download the new `.deb`, `sudo apt install ./teambrew-desktop_….deb` | Yes: a notice in the app |
| Desktop snap | Updates itself | No check: the snap store does it |
| Microsoft Store | Updates itself | No check: the Store does it |

## What happens at an upgrade

The new version's **first start** upgrades the workspace file, and only the
main program does it: `teambrew serve` (or the desktop app's own `teambrew
serve --desktop`). `teambrew mcp`, `teambrew admin`, `doctor` and the other
commands never migrate.

1. It takes the data folder's lock, so only one program migrates.
2. It checks free space: room for a full copy plus 64 MB. Without it, it
   stops and says how much it needs.
3. It writes a snapshot: `snapshots/pre-upgrade-s<from>-to-s<to>-<time>.db`.
   The last three are kept.
4. It runs each schema step in its own transaction. A step that fails leaves
   the file at the step before; nothing is half-applied.
5. It checks the whole schema against what it should be, and that the
   activity log's append-only triggers are in place. It does this at every
   start, upgrade or not.

The activity log is never rewritten by an upgrade: steps may only add
nullable columns and indexes to it.

## Rehearse first: `teambrew migrate --check`

```bash
teambrew migrate --check                                   # desktop, default data folder
sudo -u teambrew teambrew migrate --check --data-dir /var/lib/teambrew   # server package
docker compose exec teambrew teambrew migrate --check     # compose (server slice)
```

It runs the next start's upgrade on a copy and reports:

- the schema now and after, and each step that would run
- whether there is room for the snapshot; without it the upgrade would be
  refused, so the rehearsal stops there and copies nothing
- how long the upgrade took on the copy
- whether the activity log came through unchanged (it must)
- the snapshot `restore --pre-upgrade` would go back to

It never writes the workspace file, and it needs no lock, so it is safe
while Teambrew runs. The copy it rehearses on goes in a hidden
`.migrate-check-<time>` folder in the data folder, made only when there is
room for the upgrade's snapshot, and removed when the rehearsal ends; if
you interrupt it, the next `migrate --check` removes the folder it left.
Install the new version's binary somewhere else first (for example
`~/teambrew-new/teambrew migrate --check --data-dir …`) to rehearse before
you switch. Exit code 0 means the upgrade will go through; 1 means it would
fail, would be refused for lack of free space, or the file is from a newer
Teambrew. `--json` gives the report as JSON (`verdict`: `up_to_date`,
`upgrade`, `no_space`, `fails` or `newer`).

## Going back

**Undo an upgrade** (the new version misbehaves): stop Teambrew, then

```bash
teambrew restore --pre-upgrade          # add --data-dir for a server
```

It restores the newest pre-upgrade snapshot this build can open, after the
same checks as any restore, and keeps the file it replaces as
`snapshots/pre-restore-<time>.db`. It names the snapshot's time and how many
events will be lost: anything done after the upgrade. Then install the older
version again. `teambrew doctor` names the snapshot this would restore, under
"rollback".

**Installed an older version by mistake** (snap revert, Store rollback, apt
downgrade): the older program refuses the newer file and never just fails to
start. The desktop app offers to restore the matching snapshot and says what
will be lost; on a server, `teambrew doctor` and the log say so, and
`teambrew restore --pre-upgrade` does it. Or install the newer version again:
nothing was changed.

## The update check

Servers and the GitHub `.deb` check once a day whether a newer version is
out, and show a notice. The snap and the Store do not check: they update
themselves.

- **What it sends:** one HTTPS request a day for a small file on GitHub
  Releases (`crewline-release.json` of the latest release). No version, no
  install id, no cookie, a fixed User-Agent. No telemetry, ever.
- **What it trusts:** the file is signed with Teambrew's offline release key
  and checked against the key built into the program before anything in it
  is read. A file signed before the newest one already seen (an old file
  played back) is refused. A build without the release key (built from
  source) never checks. After a failed check it tries again 3 hours later,
  then 6, then 12, then once a day.
- **When it starts:** after setup (the first-launch screen on the desktop,
  where the switch is; the setup checklist on a server), never before.
- **It only tells you.** There is no self-updater.
- **Turning it off:** in the app (the first-launch note on the desktop, the
  setup checklist on a server), with `teambrew update-check --off`, or with
  `TEAMBREW_UPDATE_CHECK=off` in the environment (the server's
  `/etc/teambrew/teambrew.env`), which wins over the switch.
- `teambrew update-check` shows its state; `--now` checks at once.

## Version skew

A team's browsers and teammates' team windows load the server's own UI, so
they always match it. The desktop apps' own `teambrew` talks to a server
over a versioned protocol; a server serves the current and the previous one
(plan, 9.5, built with offline copies in S1).
