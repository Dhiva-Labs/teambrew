# Upgrading Crewline

Plan: section 9.5. Any 1.x upgrades to the latest 1.x with no manual step.
This page says how each install upgrades, what happens to your data when it
does, how to rehearse an upgrade first and how to go back.

> **Pre-release.** Parts of this page describe what other slices are
> building right now: `crewline serve` as a team server, `crewline init` and
> the Docker image (server slice), marked *(server slice)*; and the update
> notice and switch in the window, which the integration wave wires to
> `GET` and `PUT /api/ops/update-check`. The rest exists on this branch.

## How each install upgrades

| Install | How | Update notice |
|---|---|---|
| Docker Compose *(server slice)* | `docker compose pull && docker compose up -d` (pin the `:1` tag) | Yes: the update check |
| Server package (PPA) | `sudo apt update && sudo apt upgrade` | Yes |
| Server, static binary | Replace `/usr/bin/crewline`, then `sudo systemctl restart crewline` | Yes |
| Desktop `.deb` from GitHub | Download the new `.deb`, `sudo apt install ./crewline-desktop_….deb` | Yes: a notice in the app |
| Desktop snap | Updates itself | No check: the snap store does it |
| Microsoft Store | Updates itself | No check: the Store does it |

## What happens at an upgrade

The new version's **first start** upgrades the workspace file, and only the
main program does it: `crewline serve` (or the desktop app's own `crewline
serve --desktop`). `crewline mcp`, `crewline admin`, `doctor` and the other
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

## Rehearse first: `crewline migrate --check`

```bash
crewline migrate --check                                   # desktop, default data folder
sudo -u crewline crewline migrate --check --data-dir /var/lib/crewline   # server package
docker compose exec crewline crewline migrate --check     # compose (server slice)
```

It runs the next start's upgrade on a copy and reports:

- the schema now and after, and each step that would run
- whether there is room for the snapshot; without it the upgrade would be
  refused, so the rehearsal stops there and copies nothing
- how long the upgrade took on the copy
- whether the activity log came through unchanged (it must)
- the snapshot `restore --pre-upgrade` would go back to

It never writes the workspace file, and it needs no lock, so it is safe
while Crewline runs. The copy it rehearses on goes in a hidden
`.migrate-check-<time>` folder in the data folder, made only when there is
room for the upgrade's snapshot, and removed when the rehearsal ends; if
you interrupt it, the next `migrate --check` removes the folder it left.
Install the new version's binary somewhere else first (for example
`~/crewline-new/crewline migrate --check --data-dir …`) to rehearse before
you switch. Exit code 0 means the upgrade will go through; 1 means it would
fail, would be refused for lack of free space, or the file is from a newer
Crewline. `--json` gives the report as JSON (`verdict`: `up_to_date`,
`upgrade`, `no_space`, `fails` or `newer`).

## Going back

**Undo an upgrade** (the new version misbehaves): stop Crewline, then

```bash
crewline restore --pre-upgrade          # add --data-dir for a server
```

It restores the newest pre-upgrade snapshot this build can open, after the
same checks as any restore, and keeps the file it replaces as
`snapshots/pre-restore-<time>.db`. It names the snapshot's time and how many
events will be lost: anything done after the upgrade. Then install the older
version again. `crewline doctor` names the snapshot this would restore, under
"rollback".

**Installed an older version by mistake** (snap revert, Store rollback, apt
downgrade): the older program refuses the newer file and never just fails to
start. The desktop app offers to restore the matching snapshot and says what
will be lost; on a server, `crewline doctor` and the log say so, and
`crewline restore --pre-upgrade` does it. Or install the newer version again:
nothing was changed.

## The update check

Servers and the GitHub `.deb` check once a day whether a newer version is
out, and show a notice. The snap and the Store do not check: they update
themselves.

- **What it sends:** one HTTPS request a day for a small file on GitHub
  Releases (`crewline-release.json` of the latest release). No version, no
  install id, no cookie, a fixed User-Agent. No telemetry, ever.
- **What it trusts:** the file is signed with Crewline's offline release key
  and checked against the key built into the program before anything in it
  is read. A file signed before the newest one already seen (an old file
  played back) is refused. A build without the release key (built from
  source) never checks. After a failed check it tries again 3 hours later,
  then 6, then 12, then once a day.
- **When it starts:** after setup (the first-launch screen on the desktop,
  where the switch is; the setup checklist on a server), never before.
- **It only tells you.** There is no self-updater.
- **Turning it off:** in the app (the first-launch note on the desktop, the
  setup checklist on a server), with `crewline update-check --off`, or with
  `CREWLINE_UPDATE_CHECK=off` in the environment (the server's
  `/etc/crewline/crewline.env`), which wins over the switch.
- `crewline update-check` shows its state; `--now` checks at once.

## Version skew

A team's browsers and teammates' team windows load the server's own UI, so
they always match it. The desktop apps' own `crewline` talks to a server
over a versioned protocol; a server serves the current and the previous one
(plan, 9.5, built with offline copies in S1).
