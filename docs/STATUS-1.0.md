# Teambrew 1.0 Status (`0.3.0-pre.4`)

Date: 2026-12-21  
Branch: `main` (migrations 1–18; the roles, two-way-sync, charts, claude-plugin-build and help branches merged with `--no-ff`)  
Licence: AGPL-3.0-only (`LICENSE`, `NOTICE`; named in `Cargo.toml`, both `package.json` files, the snap, the plugin and the `.mcpb`)

## What 0.3.0-pre.4 changes

**One-click Claude.** Settings -> Claude leads with one Connect Claude
button that sets up every Claude app it finds on the computer: Claude
Desktop, Claude Code (the CLI, which its VS Code and JetBrains extensions
use), and VS Code, VS Code Insiders and VSCodium chat. Each app gets one
`teambrew` stdio entry with a token of its own, written by splicing only
that member into the app's config (atomic, 0600, one-time backup, never
through a link, the rest of the file byte-for-byte). Claude Code also gets
the plugin's five skills. Entries Teambrew did not write are left alone
unless the person chooses Replace it. Disconnect removes the entry, the
skills and the token. A card per app follows with Connect, Reconnect or
Disconnect and the details behind Details; the plugin, the `.mcpb` and the
commands move under Other ways to connect. Core: `features/ai/connect`;
desktop endpoints `/api/ai/claude/{clients,connect,disconnect}`, refused
on a team server.

**Teams without a pasted key.** The desktop window makes each app's key
on a joined team with the team window's signed-in session (the team's own
`/api/ai/tokens`, so the team enforces the person's rights; no new server
route), and Disconnect revokes those keys. A team that needs signing in
shows amber with Open the team to sign in, or a key to paste.

**Skills refresh on their own.** At start the app refreshes Claude Code's
Teambrew skills left by an older version, keeping the working token.

**`teambrew connect claude`** does the same from a terminal
(`--status`, `--json`, `--dry-run`, `--disconnect`).

**Team MCP bridge fix.** `teambrew mcp --team` now speaks Streamable HTTP
to the team's `/mcp`: it accepts an event stream and carries the session,
opening it again when the server forgets it. Before, every forwarded call
got 406.

**Layout.** The sidebar and the Settings sub-nav run the full height of a
long page, and on narrow windows the top bar keeps only the current crumb
instead of overlapping them.

**PPA packaging** in `packaging/ppa` (source package for noble, offline
build with vendored Node, AppArmor profile; see `packaging/ppa/PPA.md`).

## What 0.3.0-pre.3 changes

**What a lead or manager can see, per person.** Owners and admins give
each member a "What they can see" (`user.visibility`, schema step 19,
logged): their own work only, projects they lead, people who report to
them, both, or the whole workspace, with switches for Reports & charts,
Workload, the audit log and exports. Unset follows the workspace's "See
Workload and Reports for everyone". Only owners and admins set it, so
nobody widens their own. Enforced in the route guard, reports, the
delivered report, Workload, the weekly Drive report, the audit log and its
export, and the MCP `done_report`, `get_workload` and `get_activity` tools.
Offered in the UI when someone is made a lead (Members) or given a first
report (People); editable from People and Admin -> Manage.

**The header's lead is the Members lead.** `project.lead_id` (header,
Portfolio) follows the Members tab on every path, including PATCH
`lead_id`; drifted projects are fixed by a logged system command on open.

**README** rewritten for non-technical readers (copy-paste install for the
desktop apps and a bare Linux server); developer notes moved to
`docs/DEVELOPING.md`. **Claude Code plugin:** starts the MCP server through
a shipped launcher (`bin/teambrew-mcp.sh`, settings passed as
`CLAUDE_PLUGIN_OPTION_*`), plainer setting and skill wording, and points at
`Dhiva-Labs/teambrew`.

## What 0.3.0-pre.2 changes

**Crewline is now Teambrew.** The program (`teambrew`), crates, packages
(`teambrew-desktop`, `/opt/Teambrew`), services (`teambrew.service`,
`teambrew-office.service`), Docker image (`ghcr.io/dhiva-labs/teambrew`),
snap, Claude extension and plugin, Help, docs and screens use the new name.
Old installs carry over (docs/UPGRADE.md, "From Crewline"): the default data
folder and the Electron profile move on first start (refused while the old
app runs; copied with a note across disks), `CREWLINE_*` variables still
work, `crewline-backup-*` archives are still listed, restored and pruned,
and the `.deb` replaces `crewline-desktop`. Kept on purpose: the workspace
file `crewline.db`, the keychain service, the sync and launch headers, the
mDNS type, Google's event and file tags, the backup-key format and the
release-metadata names, so data and teammates on 0.3.0-pre.1 keep working.
Not renamed: the GitHub repository, the Google Cloud project, and
`~/.config/crewline-release/`.

## Summary

| Milestone | Scope | Status | Evidence |
|---|---|---|---|
| **M0** | Core workspace, List, Task, History, SQLite WAL, desktop shell, static musl binary, `.deb` | **Done** | `cargo test --workspace`, `e2e/m0.spec.ts` (Chromium + Firefox), `scripts/build-static.sh` (33 MB static musl binary), `desktop/dist/teambrew-desktop_0.2.0-pre.1_amd64.deb` |
| **M1** | Team server, accounts, roles, 2FA, password resets, People, Board, My Work, Comments, Notifications, Live updates, Audit & Revert | **Done** | `server_*` + `team_*` + `integration_server` + `integration_undo` + `e2e/server.spec.ts` + `e2e/team.spec.ts` (Chromium + Firefox). Open merge issues fixed: guest drag isolation (`schedule/service.rs`), `comment.project_id` sync on task move (`service/task.rs`), workspace timezone in My Work, imported people invite prompt in Admin, `processes.rs` ready-file sync. |
| **M2** | Timeline (Gantt), dependencies & auto-schedule pushes, baselines, slippage, Calendar view, Portfolio, Workload, working days & holidays | **Done** | `schedule_*` + `e2e/schedule.spec.ts` (Chromium + Firefox) |
| **M3** | iCal feeds, Google Calendar OAuth & push, Done report, CSV/JSON export, CSV import | **Done** (live Google account run is owner-only) | `calendar_*` + `e2e/calendar.spec.ts` (Chromium + Firefox). Open merge issues fixed: guest re-check on feeds & Google selections (`calendar/handlers.rs`, `calendar/events.rs`, `calendar/google/push.rs`, `server/service.rs`), `SameSite=Lax` session-bound OAuth callback (`calendar/google/oauth.rs`), `calendar-secrets.json` unified into `secrets.json` with backup/restore coverage, My Work "Reconnect Google" banner. |
| **M4 / M5** | Release & operations: reminders, email digest, desktop scheduler (daily backup + catch-up reminders), signed update check, `migrate --check`, systemd/Caddy/nginx/fail2ban/snap templates, Docker image | **Done** (real SMTP delivery, VPS deploy, snap/Windows builds are owner-only) | `release-ops_*` + `integration_release_ops` + `release-ops_cli` (63 tests), `docker/build-image.sh teambrew:0.2.0-pre.1` + container `/healthz` & Host-guard smoke test |
| **M6** | Claude MCP: stdio & Streamable HTTP `/mcp`, full-text search, Connect Claude screen, `.mcpb` Desktop extension bundle, OAuth 2.1 for `/mcp` (CIMD, PKCE, refresh rotation, SSRF guard), connector submission guide | **Done** (live claude.ai OAuth + directory submission are owner-only) | `ai_*` + `oauth_*` + `integration_ai` + `integration_oauth` + `live_from_mcp` + `e2e/ai.spec.ts` (Chromium + Firefox), `scripts/build-mcpb.sh`, `docs/CONNECTOR-SUBMISSION.md` |
| **M7** | Project export & merge import: origin IDs, key-clash renames, email-match confirmation, History provenance, single-event & whole-import undo | **Done** | `merge-import_checks` + `merge-import_flow` + `integration_merge_import` (29 tests) |
| **L1** | LAN sharing host: share conversion, two-listener `serve --hosted`, approved private networks, `powerSaveBlocker` & quit prompt, Sharing panel + QR + CA download, off-machine host backups, chooser transitions, `teambrew init --lan`, `/mcp` on LAN | **Done** (real two-machine hardware test not run — ThinkPad offline) | `lan_*` + `integration_lan_host` + `desktop/test/sharing.test.js`, security fixes for `stdio`-only token carryover, port-checked LAN Origin/Host guard, `cmd_supersede` SQL consistency |
| **L2** | LAN join: invite links & QR, pinned Electron sessions via `desktop/src/lan-pin.js` (never trusting system roots), typed-address fingerprint check, "Reach at a new address…", mDNS discovery, duplicate-host detection, sidebar reachability | **Done** (real two-machine hardware test not run — ThinkPad offline) | `integration_lan_join` + `desktop/test/lan-pin.test.js` + `desktop/test/teams.test.js` (21 desktop tests), security fixes for CA anchor expiry check, fail-closed invite/key verification, parsed fragment detection, confirmation dialog on CLI invites |
| **S1** | Read-only offline copies: `row_seq`, device sign-in (with 2FA step/recovery consumption & rate limiting), Devices pages & CLI, offline-copies policy & `access_version`, desktop copy workers, read-only copy view ("Offline copy as of …"), wipe on revoke, archive + "Export what the server lost" on restore, `teambrew mcp --team`, "Move and keep a synced copy" & "Link this computer to the server" | **Done** (real two-machine hardware test not run — ThinkPad offline) | `sync-s1_*` + `integration_sync_s1` (62 tests) |
| **S2** | Offline edits: protocol 2 (serving 1 & 2), HTTP push transport over pinned client, real `schedule` & `team` hooks, outbox & working copy, copy-view write intercept, holds & Changes to review UI, pending badges & provisional keys, Ctrl+Z undo, `include_pending` for MCP reads | **Done** (real two-machine hardware test not run — ThinkPad offline) | `sync-s2_*` + `integration_sync_s2` (68 tests) |
| **Roles** | Job title, team and manager in People; per-project Members tab (lead, editor, commenter, viewer) and "Who may do what" permissions; a task's reviewer, Ready for review / Approve and Blocked flag; My team (follow-ups, Nudge, team calendar with drop to assign); reports, Workload and Claude tools limited to what the reader may see (owners/admins everything, a lead their projects, a manager their people, everyone their own tasks) | **Done** (Nudge sends no email yet; personal time off not built) | `team_roles.rs` (incl. `reports_show_a_lead_their_projects_and_a_manager_their_people`), `ai_plugin_tools.rs` (`tools_follow_the_lead_and_report_rules`), `e2e/roles.spec.ts` |
| **Charts & year-end report** | Reports overview charts (finished per week, on time against late, burn-up, workload, slippage) with project, person, Team and "Reports to" filters, tables for screen readers; "What we delivered" for any period with Present mode, print, CSV, a saved HTML page and Drive save | **Done** (Team / "Reports to" filters have Rust tests, no Playwright test) | `calendar_report.rs`, `e2e/reports.spec.ts` |
| **Two-way Google dates** | Date changes made in Google Calendar come back to tasks (sync tokens, 410 reset), alongside the push and Drive saves | **Done** against the two fakes (real Google account run is owner-only) | `calendar_google_fake.rs`, `calendar_drive.rs`, `docs/GOOGLE.md` |
| **Claude Code plugin** | `packaging/claude/plugin` (plugin + marketplace), `scripts/build-claude-plugin.sh`, `scripts/check-claude-plugin.py`; the `.mcpb` bundle; role refusals reach Claude with their reason | **Built** (no real install of the plugin or the `.mcpb` yet; publishing the marketplace is owner-only) | `ai_plugin_tools.rs`, `scripts/build-mcpb.sh`, `docs/CLAUDE-PLUGIN.md` |
| **In-app Help** | Help centre (F1) with search and 22 articles on setup and everyday use (getting started, what's new, views, roles, My team, reports, Google, Claude, team servers, backups, privacy, shortcuts, troubleshooting, FAQ); one-time tips on each main page with "Learn more" links into Help, and "Don't show tips" | **Done** (two "Coming soon" items remain: time off on the team calendar, nudges by email) | `e2e/help.spec.ts` |

## Verification Run (`0.3.0-pre.4`)

Run on main at the version commit, 2026-12-21.

- **Rust:** `cargo fmt --check` clean, `cargo clippy --workspace --all-targets -- -D warnings` clean. `cargo test --workspace`: the first run stopped at `sync-s1_row_seq` (`access_version_follows_role_membership_disable`, an `updated_at` one millisecond after the command's, the known timing flake under load), which passed alone; the full rerun with `--no-fail-fast` passed (712 passed, 4 ignored, 0 failed).
- **UI:** `npx tsc --noEmit` and `npm run build` clean.
- **Playwright (`--workers=2`, one browser per run, throwaway HOME):** Chromium 79 passed, 2 skipped. Firefox: the first run had one failure, `help.spec.ts` (still on `/people` after F1, likely a timing race under load), which passed 3 of 3 alone; the full rerun passed 75, 6 skipped. The real `~/.claude.json` and Claude Desktop config got no `teambrew` entry, `~/.claude/skills` no Teambrew skill, and VS Code no `mcp.json`; `claude_desktop_config.json`, `~/.claude/settings.json` and VS Code's `settings.json` kept the same hashes.
- **Desktop unit tests:** `cd desktop && npm test`, 28 of 28.
- **Packages:** static musl binary `teambrew 0.3.0-pre.4` (39 MB): 401 without the launch secret, 200 with it, `/healthz` 200; `teambrew connect claude --status --json` under a temp HOME lists every app as not found with all paths under that HOME and writes nothing. Desktop `.deb` `teambrew-desktop_0.3.0-pre.4_amd64.deb` (version `0.3.0~pre.4`, Conflicts/Replaces `crewline-desktop`) with the bundled Google client: its binary reports `bundled: true`. Windows portable zip `teambrew-desktop-0.3.0-pre.4-win-x64.zip` (with the Google client file; `Teambrew.exe` carries the asar integrity resource) and `teambrew.exe` (cross-built, not run on Windows). `.mcpb` validated by `mcpb validate` (22 tools, not signed). Claude Code plugin 0.3.0-pre.4 validated by `scripts/build-claude-plugin.sh`.

## Known Limits in This Build

- On a team server a plain member (who leads no project and manages no one) now gets only their own tasks from Claude's `done_report` and `get_workload` and in reports saved to Drive.
- The team calendar's drop to assign needs the person to be on screen: a long "Not assigned" list can push the people out of reach.
- On a narrowed Workload, each person's total hours stay whole, so they can include work in projects the reader cannot see.
- Not built yet: Nudge emails, personal time off, "Ask the lead" in the move dialog, the new columns in the offline-copy sync feed, job title on the profile page, avatar hovers and Workload, saved audit filters across computers. Slip reasons are each task's latest comment.
- Builds made by CI from the tag do not carry the Google client; only the locally built `.deb` does.

## Not Verified Here / Owner-Only Steps

- Physical two-computer LAN and offline-sync test (all L1/L2/S1/S2 flows verified over real loopback TCP/TLS only).
- Live Google Calendar two-way sync and Drive saves against a real Google account (`docs/GOOGLE.md`).
- A real install of the Claude Code plugin and the `.mcpb` in Claude Desktop; publishing the `Dhiva-Labs/claude-plugins` marketplace.
- One-click Connect Claude against real Claude Desktop, Claude Code and VS Code installs (tested against throwaway settings files only).
- Live `claude.ai` / Claude Desktop OAuth connector test on a public HTTPS server, and the Anthropic connector directory submission (`docs/CONNECTOR-SUBMISSION.md`).
- Production VPS deployment behind nginx (`docker/compose.proxy.yaml`, `docs/INSTALL-server.md`) and a real SMTP delivery check.
- Windows, MSIX, Microsoft Store and snap builds and tests.
- Final clearance of the name Teambrew, and renaming the GitHub repository (the update check and links still point at `Dhiva-Labs/crewline`).
- Installing the new `.deb` over the owner's 0.1.0 Crewline install (the move is tested with temporary folders only).
- The offline release key and signing `SHA256SUMS` (`docs/RELEASING.md`), an external security review before 1.0, and running a real team project for a week.
- Publishing the GitHub pre-release for `v0.3.0-pre.1` with the `.deb`, the static binary, the `.mcpb` and `SHA256SUMS`.
