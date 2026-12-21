# Developing Teambrew

The build, test and layout notes for people changing the code. To install
and run Teambrew, see the [README](../README.md).

Teambrew was called Crewline until 0.3.0-pre.2. An install of the old
name moves its data to the new folders on first start.

A team project planner: projects, tasks with planned, deadline and finish
("result") dates, subtasks and labels, and an append-only log of every
change. The plan is `~/dhiva-labs/notes/team-planner-plan.md` (draft v0.5).

**Status: milestone M0, pre-release.** A desktop app that keeps the
workspace on this computer. See [docs/M0.md](M0.md) for what is done
and what is not, and [docs/spikes/](spikes/README.md) for the three
day-one spikes. The next work is split into six slices built in parallel:
see [docs/dev/SLICES.md](dev/SLICES.md).

## Layout (plan, section 14)

```
crates/core/   storage, migrations, the service layer and activity log, the API
crates/cli/    the teambrew program
ui/            React + TypeScript + Vite, embedded in the binary
desktop/       Electron main process only: starts teambrew, no app logic
packaging/     electron-builder config, deb scripts, icons
tests/fixtures one database per build, upgraded by the tests
docs/          M0 status, spikes, desktop install
```

## Build and test

Toolchains: Rust 1.90+ and Node 24.

```bash
npm --prefix ui ci && npm --prefix ui run build    # the UI, embedded by the next step
cargo test                                         # 31 Rust tests: log, processes, upgrades, listener
npm --prefix ui run test:e2e                       # Playwright: Chromium, Firefox, WebKit
./scripts/build-static.sh                          # static teambrew -> desktop/resources/
npm --prefix desktop ci && npm --prefix desktop run dist   # the dev .deb in desktop/dist/
```

Run the window from source: `npm --prefix desktop start` (uses
`target/release/teambrew` or `target/debug/teambrew`).

## Commands

| Command | What it does |
|---|---|
| `teambrew serve --desktop` | What the window starts: loopback only, launch secret on stdin |
| `teambrew backup [--out FILE]` | A checked database copy and manifest in `backups/` (keeps 14) |
| `teambrew restore FILE \| --pre-upgrade [--yes]` | Restores after the hostile-file checks; keeps the replaced file |
| `teambrew doctor` | Checks the data folder, filesystem, schema, log triggers and the running app |
| `teambrew healthcheck [--url URL]` | Exit 0 when the running app answers `/healthz` |
| `teambrew migrate --check` | Rehearses the next start's upgrade on a copy; the file is not touched ([docs/UPGRADE.md](UPGRADE.md)) |
| `teambrew update-check [--on\|--off\|--now]` | The daily update check: state, switch, check now, or `--verify-file` a release file |
| `teambrew reminders` | What the reminders and the digest would send now, per person |

All take `--data-dir` (default `~/.local/share/teambrew`).

Operations: [UPGRADE](UPGRADE.md), [BACKUP](BACKUP.md),
[SECURITY](SECURITY.md), [PROXY](PROXY.md) (behind your existing
proxy), [HOME-SERVER](HOME-SERVER.md), [RELEASING](RELEASING.md).
Templates for the server package are in `packaging/` (systemd, Caddy, nginx,
fail2ban) and the snap in `packaging/snap/`.

## Licence

Teambrew is free software under the GNU Affero General Public License,
version 3 only (AGPL-3.0-only): see [LICENSE](../LICENSE). The copyright and
attribution terms are in [NOTICE](../NOTICE).
