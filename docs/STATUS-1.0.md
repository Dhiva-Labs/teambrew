# Crewline 1.0 Status (`0.2.0-pre.1`)

Date: 2026-12-19  
Branch: `main` (migrations 1–15 consolidated; all integration branches merged with `--no-ff`)

## Summary

| Milestone | Scope | Status | Evidence |
|---|---|---|---|
| **M0** | Core workspace, List, Task, History, SQLite WAL, desktop shell, static musl binary, `.deb` | **Done** | `cargo test --workspace`, `e2e/m0.spec.ts` (Chromium + Firefox), `scripts/build-static.sh` (33 MB static musl binary), `desktop/dist/crewline-desktop_0.2.0-pre.1_amd64.deb` |
| **M1** | Team server, accounts, roles, 2FA, password resets, People, Board, My Work, Comments, Notifications, Live updates, Audit & Revert | **Done** | `server_*` + `team_*` + `integration_server` + `integration_undo` + `e2e/server.spec.ts` + `e2e/team.spec.ts` (Chromium + Firefox). Open merge issues fixed: guest drag isolation (`schedule/service.rs`), `comment.project_id` sync on task move (`service/task.rs`), workspace timezone in My Work, imported people invite prompt in Admin, `processes.rs` ready-file sync. |
| **M2** | Timeline (Gantt), dependencies & auto-schedule pushes, baselines, slippage, Calendar view, Portfolio, Workload, working days & holidays | **Done** | `schedule_*` + `e2e/schedule.spec.ts` (Chromium + Firefox) |
| **M3** | iCal feeds, Google Calendar OAuth & push, Done report, CSV/JSON export, CSV import | **Done** (live Google account run is owner-only) | `calendar_*` + `e2e/calendar.spec.ts` (Chromium + Firefox). Open merge issues fixed: guest re-check on feeds & Google selections (`calendar/handlers.rs`, `calendar/events.rs`, `calendar/google/push.rs`, `server/service.rs`), `SameSite=Lax` session-bound OAuth callback (`calendar/google/oauth.rs`), `calendar-secrets.json` unified into `secrets.json` with backup/restore coverage, My Work "Reconnect Google" banner. |
| **M4 / M5** | Release & operations: reminders, email digest, desktop scheduler (daily backup + catch-up reminders), signed update check, `migrate --check`, systemd/Caddy/nginx/fail2ban/snap templates, Docker image | **Done** (real SMTP delivery, VPS deploy, snap/Windows builds are owner-only) | `release-ops_*` + `integration_release_ops` + `release-ops_cli` (63 tests), `docker/build-image.sh crewline:0.2.0-pre.1` + container `/healthz` & Host-guard smoke test |
| **M6** | Claude MCP: stdio & Streamable HTTP `/mcp`, full-text search, Connect Claude screen, `.mcpb` Desktop extension bundle, OAuth 2.1 for `/mcp` (CIMD, PKCE, refresh rotation, SSRF guard), connector submission guide | **Done** (live claude.ai OAuth + directory submission are owner-only) | `ai_*` + `oauth_*` + `integration_ai` + `integration_oauth` + `live_from_mcp` + `e2e/ai.spec.ts` (Chromium + Firefox), `scripts/build-mcpb.sh`, `docs/CONNECTOR-SUBMISSION.md` |
| **M7** | Project export & merge import: origin IDs, key-clash renames, email-match confirmation, History provenance, single-event & whole-import undo | **Done** | `merge-import_checks` + `merge-import_flow` + `integration_merge_import` (29 tests) |
| **L1** | LAN sharing host: share conversion, two-listener `serve --hosted`, approved private networks, `powerSaveBlocker` & quit prompt, Sharing panel + QR + CA download, off-machine host backups, chooser transitions, `crewline init --lan`, `/mcp` on LAN | **Done** (real two-machine hardware test not run — ThinkPad offline) | `lan_*` + `integration_lan_host` + `desktop/test/sharing.test.js`, security fixes for `stdio`-only token carryover, port-checked LAN Origin/Host guard, `cmd_supersede` SQL consistency |
| **L2** | LAN join: invite links & QR, pinned Electron sessions via `desktop/src/lan-pin.js` (never trusting system roots), typed-address fingerprint check, "Reach at a new address…", mDNS discovery, duplicate-host detection, sidebar reachability | **Done** (real two-machine hardware test not run — ThinkPad offline) | `integration_lan_join` + `desktop/test/lan-pin.test.js` + `desktop/test/teams.test.js` (21 desktop tests), security fixes for CA anchor expiry check, fail-closed invite/key verification, parsed fragment detection, confirmation dialog on CLI invites |
| **S1** | Read-only offline copies: `row_seq`, device sign-in (with 2FA step/recovery consumption & rate limiting), Devices pages & CLI, offline-copies policy & `access_version`, desktop copy workers, read-only copy view ("Offline copy as of …"), wipe on revoke, archive + "Export what the server lost" on restore, `crewline mcp --team`, "Move and keep a synced copy" & "Link this computer to the server" | **Done** (real two-machine hardware test not run — ThinkPad offline) | `sync-s1_*` + `integration_sync_s1` (62 tests) |
| **S2** | Offline edits: protocol 2 (serving 1 & 2), HTTP push transport over pinned client, real `schedule` & `team` hooks, outbox & working copy, copy-view write intercept, holds & Changes to review UI, pending badges & provisional keys, Ctrl+Z undo, `include_pending` for MCP reads | **Done** (real two-machine hardware test not run — ThinkPad offline) | `sync-s2_*` + `integration_sync_s2` (68 tests) |

## Verification Run (`0.2.0-pre.1`)

- **Rust workspace tests:** `cargo test --workspace` — all unit, integration, migration, log-completeness (`log_rules`, `one_write_path`, `server_log`), and role-enforcement (`server_roles`) suites passed across schemas 1–15 (including upgrade tests from `schema2.db`, `schema9.db`, and `schema15.db`).
- **Rust static analysis & formatting:** `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings), `cargo fmt --check` (clean).
- **UI build:** `cd ui && npx tsc --noEmit && npm run build` (clean).
- **Playwright E2E:**
  - Chromium (`--workers=1`): **51 passed, 0 failed**.
  - Firefox (`--workers=1`): **49 passed, 2 skipped (Chromium-only checks), 0 failed**.
  - WebKit: skipped (`libavif16` / `libmanette-0.2-0` not installed on build host).
- **Desktop unit tests:** `cd desktop && npm test` — **21 passed, 0 failed**.
- **Packages & artifacts:**
  - Static musl binary: `target/x86_64-unknown-linux-musl/release/crewline` (33 MB, `crewline 0.2.0-pre.1`).
  - Desktop `.deb`: `desktop/dist/crewline-desktop_0.2.0-pre.1_amd64.deb`.
  - Docker image: `crewline:0.2.0-pre.1` (`FROM scratch`, non-root `65532:65532`, `/healthz` OK, Host guard verified).
  - Screenshots & walkthrough GIF: `docs/screens-0.2/`.

## Not Verified Here / Owner-Only Steps

- **Physical two-computer LAN & offline sync test:** ThinkPad (`192.168.0.133`) was unreachable (`100% packet loss`) during this run; all L1/L2/S1/S2 flows were verified end-to-end over real loopback TCP/TLS, and physical two-machine verification on LAN remains to be run once the ThinkPad is online.
- **Owner-only steps (not executed by agent):**
  - Live Google Calendar sync against a real Google account (`docs/GOOGLE.md`).
  - Production VPS deployment behind nginx (`docker/compose.proxy.yaml`, `docs/INSTALL-server.md`).
  - Real SMTP email delivery check.
  - Live `claude.ai` / Claude Desktop OAuth connector test on a public HTTPS server and Anthropic connector directory submission (`docs/CONNECTOR-SUBMISSION.md`).
  - Choosing the software licence and final product name before making the repository public.
  - Windows, MSIX, Microsoft Store, and snap package builds/tests.
  - External security review before tagging 1.0 and running a real team project for a week.
  - Pushing commits, tagging `v0.2.0-pre.1`, publishing the GitHub pre-release, and archiving to CloudDrop (kept local until explicitly requested).
