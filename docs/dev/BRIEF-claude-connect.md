# Brief: one-click "Connect Claude" for Teambrew

This brief is for an agent picking up this work. Read it fully before you start.

## Goal

Make connecting Claude to Teambrew as close to one click as each Claude app allows:

1. **Claude Desktop with the desktop app (local):** a Claude Desktop extension (`.mcpb`) that installs Teambrew's MCP server with one double-click and a confirmation in Claude Desktop. No editing config files, and no copying commands.
2. **claude.ai and Claude Desktop with a team server (remote):** merge the OAuth sign-in for `/mcp`. The user adds a custom connector by pasting the server URL, signs in to Teambrew once, and is connected with no token to paste.
3. **Connector directory listing:** prepare everything Anthropic's directory submission needs. The owner submits it; you don't.

Do them in this order. Step 1 stands alone. Step 2 needs the OAuth branch merged. Step 3 needs step 2 running on a public server.

## Where things stand (2026-12-18)

- Repo: `~/dhiva-labs/crewline`, branch `main`. Pushed to the **private** repo `Dhiva-Labs/crewline`. The pre-release `v0.1.0-pre.1` is published there.
- The stdio MCP server already exists: `teambrew mcp` (`crates/core/src/features/ai/mcp.rs`). It opens one data folder's workspace and reads its token from the `TEAMBREW_TOKEN` environment variable. It checks the token on every call and inside every write.
- The HTTP MCP server is `/mcp` on a team server (`features/ai/http.rs`). It uses personal API tokens (`features/ai/tokens.rs`; channels `stdio` and `http`, per plan decision D9).
- The Connect Claude screen is `ui/src/features/ai/ConnectClaude.tsx`, with its reach table in `reach.ts`. It shows the Claude Code command and the Claude Desktop config snippet. Every reach-table cell says "Not verified yet".
- **The OAuth engine is built, reviewed and fixed** on branch `feat/oauth` (`crates/core/src/features/oauth/`, `docs/OAUTH.md`, migration `0012_oauth.sql`). That covers metadata documents, Client ID Metadata Documents with an SSRF guard, PKCE, consent through Teambrew sign-in and two-factor, rotating refresh tokens, revocation and per-member grants.
- **Wiring it into the app is half done** on branch `feat/int-oauth`: 6 commits on top of `main` at `02e5f96`, in worktree `~/dhiva-labs/crewline-wt/int-oauth`. Its hooks are listed in `docs/OAUTH.md` and the engine's module notes.
- Background: plan sections 11 (all), 3 (D9) and 10 at `~/dhiva-labs/notes/team-planner-plan.md`; `docs/MCP.md`; `docs/API.md`; `docs/dev/SLICES.md`.

## Step 1: Claude Desktop extension (`.mcpb`)

1. Read the current MCPB format and tooling at https://github.com/modelcontextprotocol/mcpb (manifest fields, server types, `user_config`, the `mcpb pack` CLI). Don't rely on memory: the format changes.
2. Build a binary-type bundle around the static `teambrew` binary (`scripts/build-static.sh` builds it to `desktop/resources/teambrew`), with `teambrew mcp` as the entry.
   - `user_config`: the Teambrew token, marked sensitive so Claude Desktop keeps it in the OS keychain, passed as `TEAMBREW_TOKEN`. Also the data folder, defaulting to `~/.local/share/teambrew` on Linux.
   - Name, description, icon (`packaging/icons/`), version from `Cargo.toml`, and tool list and annotations that match `features/ai/tools.rs` (read-only and destructive hints).
   - Supported platforms: Linux x86_64 now. Mark macOS and Windows as not built.
3. Add `scripts/build-mcpb.sh`, and a CI job in `.github/workflows/ci.yml` that builds the `.mcpb` as a release asset.
4. In the app, add **"Install in Claude Desktop"** on the Connect Claude screen. It makes a stdio token for this computer (`channel = stdio`, read-write by default with a read-only choice), writes the `.mcpb`, and opens it with the system handler. Claude Desktop then shows its install dialog with the token already filled in.
   - The token must never land in the bundle file. Pass it through `user_config` at install time.
   - If the token can't be handed over safely, show it once for the user to paste into the dialog, with a copy button.
5. Verify: `mcpb validate` (or the current equivalent) passes. A scripted JSON-RPC client can talk to the binary with `TEAMBREW_TOKEN` set, because the bundle's entry runs exactly that.
   - Installing into the real Claude Desktop is an owner step. It isn't available on Linux yet. Write the steps for macOS and Windows once those builds exist.
6. Update the reach table: "Claude Desktop, local" says "One-click extension" and stays "Not verified" until the owner confirms it.

## Step 2: finish and merge OAuth for `/mcp`

1. Continue in `~/dhiva-labs/crewline-wt/int-oauth` (branch `feat/int-oauth`). Read `git log`, `git status` and the diff first, then keep what's good.
2. Wire every hook in `docs/OAUTH.md`:
   - `SignInGate` over the server's sessions and two-factor.
   - Routes only on a server whose public URL is https. Never on a LAN host or over plain http.
   - The server guard lets the `/oauth/*` and well-known paths through.
   - Section 10's rate limits on `/oauth/token` and `/oauth/revoke`.
   - `revoke_for_user` when a member is disabled or removed, and `revoke_all` in "Revoke every API token and calendar link".
   - `/mcp` answers 401 with `WWW-Authenticate`, and verifies OAuth bearers on every call and inside each write, acting as the grant's member with `via = mcp`.
   - 403 `insufficient_scope` for read-only grants.
   - `ApiTokenLink` onto `api_token` rows.
   - The Connect Claude screen lists OAuth connections with Disconnect, and the Team/Enterprise note points to OAuth.
3. Migration numbering is fixed: 10 lan, 11 sync, 12 oauth, 13 merge_import, 14 sync_s2, 15 release_ops.
   - If those other steps aren't on `main` yet, keep comment-only placeholders named `00NN_placeholder.sql`.
   - Never renumber a real step.
   - Coordinate with whoever merges the other integration branches (`feat/int-*`).
4. Tests: run the full flow through a real server-mode app in-process (an https public URL in config, served on loopback in the test).
   - Revoking one member cuts off only that member.
   - A disabled member's grant stops at once.
   - The existing walk-all-routes role test covers the new routes.
5. Add a server Connect Claude panel: the exact URL to paste (`https://<server>/mcp`), the steps for claude.ai (Settings → Connectors → Add custom connector) and Claude Desktop, and what the sign-in looks like.
6. Merge into `main` with `git merge --no-ff` once everything passes.

## Step 3: directory listing (prepare, owner submits)

1. Read Anthropic's current connector directory requirements and submission process, from Anthropic's own pages only. Note what they need: a public HTTPS server, OAuth, a privacy policy, a support contact, test credentials and tool annotations.
2. Write `docs/CONNECTOR-SUBMISSION.md`:
   - every field the submission form asks for, with Teambrew's answers drafted
   - the privacy policy text to host
   - the test account plan
   - a checklist mapping each requirement to the code or doc that meets it
3. List the owner's steps as plain commands or clicks:
   - deploy a public server (see `docs/INSTALL-server.md`)
   - choose the licence and name (plan D10)
   - make the repo public if the listing requires it
   - submit the form
4. Don't submit anything, post anything or create accounts. Those are the owner's.

## Rules

- **Commits:** small, plain messages, authored as the configured git user (dhivadhiva). **Never add `Co-Authored-By` or any AI or Claude attribution** to commits, PR text, code, comments or docs. Don't use `git cherry-pick -x`. Check every commit message for attribution lines before committing.
- **Don't push or publish** unless the owner asks in their own words. Never make the repo public.
- Every write goes through `Service::command` and is logged with old and new values. The one-write-path and completeness tests must keep passing.
- Never put tokens or secrets in logs, events, exports, bundles, process arguments or error messages.
- Don't touch `~/.local/share/teambrew`, `~/.config/Teambrew` or the installed Teambrew app the owner uses. Use temporary data folders.
- Don't run `claude mcp add` or change any Claude configuration on this machine.
- No sudo. Disk here is tight, about 20 GB free. Heavy cargo builds and tests can run on the ThinkPad with `~/dhiva-labs/crewline-wt/laptop.sh <checkout-dir> <name> '<command>'`. It rsyncs the checkout and runs the command there with Rust 1.97.1.
- Before you finish, all of these pass: `cargo test --workspace`, `cargo clippy --workspace --all-targets` with no warnings, `cd ui && npx tsc --noEmit && npm run build`, the Playwright specs you touched in Chromium and Firefox, and `cd desktop && npm test`.

## Done looks like

- A `.mcpb` builds from `scripts/build-mcpb.sh` and validates. "Install in Claude Desktop" on the Connect Claude screen produces it with a fresh stdio token handed over safely. A scripted MCP client works through the bundle's entry.
- OAuth for `/mcp` is merged into `main`. A test drives the whole flow from discovery to a logged MCP write under the member's name with the AI badge. Revoking or disabling one member cuts off only that member.
- `docs/CONNECTOR-SUBMISSION.md` is ready for the owner, and the owner's remaining steps are listed as plain steps.
- The report says, for each step, what passed, what was not verified and why, and gives the commit hashes.
