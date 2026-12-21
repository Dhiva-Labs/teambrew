# What's left for Teambrew 1.0

This is a hand-over for the agent that continues the build. Read it all, then work through the tasks in order. State as of 2026-12-19.

## Where things stand

- **Repo:** `~/dhiva-labs/crewline`, branch `main` (head `f3f45e0`). It is pushed to the **private** GitHub repo `Dhiva-Labs/crewline`, where `v0.1.0-pre.1` is published as a pre-release. That build is installed on the owner's computer.
- **On `main`:** M0 plus the six M1–M5 slices, merged and tested:
  - server: team server, accounts, roles, two-factor sign-in, resets, backups, Docker/Caddy
  - moves: first launch, where a workspace lives, export, import, Join a team
  - team: people, assignee, watchers, comments, notifications, My Work, Board, filters, live updates, audit, revert
  - schedule: Timeline, dependencies and pushes, baselines, Calendar view, Portfolio, Workload, holidays
  - calendar: iCal feeds, Google Calendar push, Done report, CSV/JSON export, CSV import
  - ai: tokens, `teambrew mcp`, `/mcp`, tools, full-text search, Connect Claude

  At merge time 260 Rust tests passed, the browser tests passed in Chromium (51) and Firefox (49), the desktop tests passed, and clippy had no warnings.
- **Plan (the spec):** `~/dhiva-labs/notes/team-planner-plan.md`. Section 13 lists the milestones and their "Done looks like" items. Sections 3 (decisions) and 10 (security defaults) apply to everything.
- **Other docs:** `docs/dev/SLICES.md` (ownership and contracts), `docs/MCP.md`, `docs/API.md`, `docs/GOOGLE.md`, `docs/INSTALL-server.md`, `docs/OAUTH.md` (on `feat/oauth`), `docs/S2.md` (on `feat/sync-s2`). The sync spec is at `git show docs/sync-spec:docs/dev/SYNC.md`.

### Engine branches: built, reviewed and fixed, not merged

Each lives in its own worktree under `~/dhiva-labs/crewline-wt/<name>`, cut from the old foundation commit `2a78e20`. Their hooks for integration are in each module's notes and docs.

| Branch | What it is | Head |
|---|---|---|
| `feat/lan-engine` | L1 and L2 engine: per-instance CA and leaf with name constraints, pinned verifier, signed hello, network detection, LAN listener, mDNS, invite links and QR, `teambrew tls`, `desktop/src/lan-pin.js` | `2ca5c94` |
| `feat/oauth` | M6 OAuth 2.1 for `/mcp` (CIMD, PKCE, consent, refresh rotation, SSRF guard) | `19dc6be` |
| `feat/merge-import` | M7 project export and merge import (origin ids, key-clash renames, people matching) | `aa9aa93` |
| `feat/sync-s1` | S1 read-only offline copies (row_seq, devices, copy filter, snapshot/pull/poke, replica, read-only view) | `3a2fcb2` |
| `feat/sync-s2` | S2 offline edits (outbox, working copy, push, holds and Changes to review, provisional keys, D22 undo) | `a367937` |
| `feat/release-ops` | Reminders, digest, desktop scheduler, update check, `migrate --check`, systemd/Caddy/nginx/fail2ban templates, snap recipe, docs | `3803c77` |

### Integration branches: started, cut from `main` at `02e5f96`

| Branch | State |
|---|---|
| `feat/int-merge-import` | 9 commits, worktree clean. Probably close to done: check it against the M7 items. |
| `feat/int-oauth` | 6 commits and **8 uncommitted files** in its worktree. |
| `feat/int-lan-host` | 16 commits, worktree clean. |
| `feat/int-release-ops` | 0 commits and **67 uncommitted files** in its worktree (work in progress). |
| `feat/int-lan-join`, `feat/int-sync-s1`, `feat/int-sync-s2` | Not started. |

**Uncommitted work in a worktree is real work from an interrupted agent.** Read the diff and keep what's good. Never discard it with `git checkout .`, `git reset --hard` or `git clean`.

## Tasks, in order

Tasks 1 to 3 can run in parallel, each in its own worktree. Task 4 needs 3. Task 5 needs 4. Task 6 needs all of them.

### 1. Finish the release-ops, merge-import and OAuth integrations

- **`feat/int-release-ops`:** wire release-ops' `Job`, `Mailer` and `Notifier` traits to the server's scheduler and SMTP, and to the team slice's notifications. Start the desktop scheduler at launch: a daily backup keeping 14, and reminders with catch-up. Add the reminder and digest settings per person, and the update-check switch on the `.deb`.
  - Tests: a desktop closed two days writes a backup at launch and shows an overdue reminder; reminder emails reach a fake SMTP sink with no cron job.
- **`feat/int-merge-import`:** check it against plan milestone M7's "Done looks like":
  - undoing one imported event, and undoing the whole import, both work
  - key clashes are renamed
  - an email match needs the matched member to confirm it
  - History says "imported by X, originally recorded as Y"
  - the moves slice's `imported_at`/`import_batch_id` and this engine's `origin_event_id` agree
- **`feat/int-oauth`:** wire every hook in `docs/OAUTH.md`. Also see `docs/dev/BRIEF-claude-connect.md`, step 2, which covers the same ground plus the Claude Desktop extension and the directory-listing prep.

### 2. Finish the LAN host integration (`feat/int-lan-host`)

Check it against milestone L1:
- "Share on my network": the share conversion into `hosted/`, the owner's tokens carried over as stdio tokens, and the old file kept as a backup archive
- `serve --hosted` with the two listeners: the LAN one needs sign-in, rate limits, the hash cap, an idle timeout and a total-connection cap, and refuses stdio tokens
- binding only on approved private networks, and pausing on any other network
- powerSaveBlocker while sharing, and "Stop sharing and quit?"
- the Sharing panel, with the invite link and QR, the CA fingerprint and "Download team CA"
- host backups with an off-machine folder
- the chooser's network options: Pause sharing, Resume sharing, Move this team to a server, Make this local only again, Take a separate local copy
- `teambrew init --lan`
- `/mcp` on the LAN listener

### 3. LAN join side (`feat/int-lan-join`, from `feat/int-lan-host`)

- Invite links and QR codes opened by the desktop app.
- The "Join a team" window pinned through `desktop/src/lan-pin.js` in each team's own session partition. System roots are never trusted there.
- The typed-address fingerprint check.
- "Reach <team> at a new address…".
- "Find teams on this network", using mDNS.
- Duplicate-host detection: only a verified higher epoch stops sharing.
- The sidebar's Teams group shows "Can't reach" when the host is closed.

### 4. Offline copies (`feat/int-sync-s1`, from `feat/int-lan-host`)

- Device sign-in, with device tokens kept in the keyring or one of the no-keyring choices.
- The Devices pages, with revoke.
- The offline-copies policy and access_version.
- Server routes behind the guard.
- The desktop copy worker per joined team, with the "Offline copy" switch (Off or Read-only).
- The read-only view marked "Offline copy as of <time>".
- Delete the copy on revoke. Archive it on a restore, with "Export what the server lost".
- `teambrew mcp --team`.
- "Move and keep a synced copy" and "Link this computer to the server".

### 5. Offline edits (`feat/int-sync-s2`, from `feat/int-sync-s1`)

Wire every hook in `features/sync_s2`'s module notes and `docs/S2.md`:
- protocol 2, joined to S1's protocol and errors
- the HTTP push transport over the pinned client
- the routes
- the real schedule and team writes in place of `service/fallback.rs`
- the "Read and edit" level in the Offline copy switch
- the Changes to review panel, pending badges and provisional keys
- Ctrl+Z undo
- include_pending for MCP reads

Test S2's "Done looks like" items through the real stack.

### 6. Final merge, review and package

1. Merge every `feat/int-*` branch into `main` with `git merge --no-ff`. `feat/int-sync-s2` already contains lan-host and sync-s1.
2. **Migration numbering (fixed; never renumber a real step):**

   | Step | File | Source |
   |---|---|---|
   | 1–9 | as on `main` | |
   | 10 | `0010_lan.sql` | lan-engine |
   | 11 | `0011_sync.sql` | sync-s1 |
   | 12 | `0012_oauth.sql` | oauth |
   | 13 | `0013_merge_import.sql` | merge-import |
   | 14 | `0014_sync_s2.sql` | sync-s2 |
   | 15 | `0015_release_ops.sql` | release-ops |

   Delete every `*_placeholder.sql`, and drop duplicate columns that earlier steps already add: `hosted_by` is in step 4; `lock`, `imported_at` and `import_batch_id` are in step 5. Then write a schema-15 fixture, and test upgrades from the M0 fixture and from the 0.1.0 schema (step 9).
3. **Fix the open issues found at the merge:**
   - A guest editor's drag pushes successors in projects the guest can't see.
   - Feed tokens and Google selections aren't re-checked when someone is made a guest or removed from a project.
   - The server's Google OAuth callback isn't bound to the browser session that started it.
   - `calendar-secrets.json` isn't merged into `secrets.json` and isn't included in backups.
   - Test ports (47100–47219 and the fixed ports in the Rust tests) sit inside the ephemeral range: move them below 32768.
   - `comment.project_id` isn't updated when a task moves.
   - Not wired yet: pending invites for imported people without sign-in, the email digest, the workspace timezone for reminders and My Work, and My Work's "Reconnect Google" notice.
   - `processes.rs`' interleaving test is timing-sensitive.
4. **Cross-feature review:** two reviewers. One takes the security lens (auth and roles on every route, pinning, token confusion between stdio, http, oauth and device tokens, secrets kept out of logs, exports and bundles, CSRF, XSS, SSRF). The other takes correctness (log completeness, revert across features, live updates from other processes, migrations, end-to-end UI in a real browser). Fix what they confirm.
5. **Checks:** `cargo test --workspace`, clippy with no warnings, `cargo fmt --check`, `ui` tsc and build, every Playwright spec in Chromium and Firefox (WebKit needs `libavif16` and `libmanette-0.2-0`, which aren't installed), and `desktop` `npm test`.
6. **Real two-computer tests** with the ThinkPad (192.168.0.133; this machine is 192.168.0.126): share here and join there, then use an offline copy there with the host unreachable, then edit offline and reconnect. Record the results in `docs/spikes/L1-two-machines.md`. Neither machine's firewall may be changed.
7. **Package:**
   - version `0.2.0-pre.1` (in `Cargo.toml`, `desktop/package.json` and the `artifactName` in `packaging/electron-builder.yml`)
   - `scripts/build-static.sh`, then `cd desktop && npm run dist`
   - build the Docker image from `docker/` and smoke-test compose
   - screenshots of every screen into `docs/screens-0.2/` (private Xvfb; see `docs/M0.md`), plus a walkthrough GIF
   - `docs/STATUS-1.0.md`: every plan item from M1 to S2 marked done, partial or not done, with evidence or the reason
8. **Release, only if the owner asks:**
   - Tag `v0.2.0-pre.1` and publish a GitHub pre-release on `Dhiva-Labs/crewline` with the `.deb`, the static binary and `SHA256SUMS`.
   - Then archive the `.deb` to `~/CloudDrop/Builds/Teambrew/Linux/` and add a row to `~/CloudDrop/Builds/MANIFEST.tsv` (date, path, note, copy, size, sha256).
   - Wait until `clouddrop status` shows Waiting 0 and Failed 0, then run `clouddrop free ~/CloudDrop/Builds/Teambrew/`.
   - Run the CloudDrop commands outside the sandbox.

## Rules

- **Commits:** small, plain messages, authored as the configured git user (dhivadhiva). **Never add `Co-Authored-By` or any AI or Claude attribution** to commits, PR text, release notes, code, comments or docs. Don't use `git cherry-pick -x`. Check each message before committing.
- **Don't push, tag or publish** unless the owner asks in their own words. Never make the repo public: the licence (plan D10) isn't chosen.
- Every write goes through `Service::command` and is logged with old and new values. The one-write-path and completeness tests keep passing. Role enforcement covers every new route: extend the walk-all-routes test.
- Never put tokens or secrets in logs, events, exports, bundles, process arguments or error messages.
- Don't touch `~/.local/share/teambrew`, `~/.config/Teambrew` or the installed Teambrew app the owner uses. Use temporary data folders.
- No sudo, no firewall changes, no system packages. Pinned cargo and npm dependencies are fine.
- Don't run `claude mcp add` or change any Claude configuration.
- **Disk here is tight** (about 20 GB free; `~/dhiva-labs/crewline/target` is about 22 GB, and `cargo clean` frees it). Run heavy cargo builds and tests on the ThinkPad with `~/dhiva-labs/crewline-wt/laptop.sh <checkout-dir> <name> '<command>'`. It rsyncs the checkout without `target`, `node_modules` and `.git`, then runs the command there with Rust 1.97.1. Connect with `ssh -o HostName=192.168.0.133 -o User=dhivakar -i ~/.ssh/id_ed25519 lenovo`. The laptop's host key was verified with the owner.
- When a worktree is merged and its branch is no longer needed, remove the worktree with `git worktree remove` and keep the branch.

## Owner-only steps (list them for the owner as plain commands; don't do them)

- A live Google Calendar run with a real Google account (`docs/GOOGLE.md`).
- Deploying the team server on the VPS behind JobLedger's nginx (`docker/compose.proxy.yaml`, `docs/INSTALL-server.md`).
- Real email delivery through their SMTP.
- claude.ai and Claude Desktop connecting through OAuth on a public server, and the connector directory submission (`docs/dev/BRIEF-claude-connect.md`).
- Choosing the licence and name before anything goes public.
- Windows, MSIX, Microsoft Store and snap builds and tests, on the Windows box and with snapcraft.
- The outside security review before tagging 1.0, and a week of the team running a real project on 1.0.
