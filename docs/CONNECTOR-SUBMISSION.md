# Anthropic Claude Connector Directory submission prep

This document prepares everything needed to submit Crewline's remote MCP server (`/mcp`) to the Anthropic Claude Connectors Directory (`claude.ai/directory/manage` -> **Submit new** -> **MCP connector**). The owner performs the deployment, policy hosting, and submission steps listed at the end.

> Note: "Crewline" is a working name (plan D10). Update the name, URL slug, public server domain, support email, and repository links below once the final name and licence are chosen.

---

## 1. Submission form fields (draft answers)

| Form field | Draft answer |
|---|---|
| **Connector name** | Crewline |
| **Tagline** (max 55 chars) | Team project timelines, tasks, and undoable history |
| **URL slug** (permanent once published) | `crewline` (confirm after final name choice) |
| **Categories** | Project Management, Productivity, Team Collaboration |
| **Remote MCP Server URL** | `https://<your-public-domain>/mcp` (standard HTTPS port 443, no trailing slash, Streamable HTTP transport) |
| **Authentication type** | OAuth 2.1 with PKCE (`S256`), public client (`token_endpoint_auth_method: "none"`), Client ID Metadata Document (CIMD) discovery (`client_id_metadata_document_supported: true`) |
| **OAuth Metadata URLs** | Protected resource: `https://<your-public-domain>/.well-known/oauth-protected-resource/mcp`<br>Authorization server: `https://<your-public-domain>/.well-known/oauth-authorization-server` |
| **Scopes** | `read` (read-only access to projects, tasks, schedules, workload, search, history), `write` (includes `read`, plus creating/updating/moving/deleting planning items and reverting batches) |
| **Description** (max 2,000 chars) | Crewline is a self-hosted project planner for teams running several projects at once. Every task has dates, an owner, dependencies, and status, visible on a timeline, board, calendar, portfolio, and workload view.<br><br>With the Crewline MCP connector, each team member connects Claude using their own Crewline account via OAuth 2.1. Every read respects the member's workspace and project roles (guests only see their assigned projects). Every write goes through Crewline's single audited command path, is recorded in History under the member's name with an AI badge, and can be reverted individually or as a whole batch.<br><br>You can choose Read-only or Read-write access on the consent screen and disconnect Claude at any time from Settings -> Connect Claude without affecting other teammates. |
| **Documentation URL** | `https://<your-public-domain>/docs/mcp` (or public repo link to `docs/MCP.md` and `docs/OAUTH.md`) |
| **Privacy Policy URL** | `https://<your-public-domain>/privacy` (host the text in Section 2 below) |
| **Terms of Service URL** | `https://<your-public-domain>/terms` (host plain terms matching the chosen licence) |
| **Support contact** | `support@<your-domain>` (replace with owner's support email and/or public issue tracker URL) |
| **Icon** | `packaging/icons/512x512.png` (and `128x128.png`) |

### Tool inventory and annotations

All Crewline MCP tool names are under 64 characters and declare `title`, `readOnlyHint`, `destructiveHint`, `idempotentHint`, and `openWorldHint: false` in `crates/core/src/features/ai/tools.rs`:

- **Read-only tools (`readOnlyHint: true`, `destructiveHint: false`):** `list_projects`, `get_project`, `list_tasks`, `get_task`, `search_tasks`, `get_timeline`, `get_workload`, `list_people`, `get_history`, `get_done_report` (and related read queries in `tools.rs`).
- **Write tools (`readOnlyHint: false`):** `create_project`, `create_task`, `update_task`, `move_task`, `add_comment`, `add_dependency`, `remove_dependency`, `delete_task` (`destructiveHint: true`), `revert_batch` (`destructiveHint: true`).
- **Scope enforcement:** Read-only OAuth grants (`read`) are rejected on write tools with HTTP `403` and `WWW-Authenticate: Bearer error="insufficient_scope"`.

---

## 2. Privacy policy text to host

Publish the following text at your public Privacy Policy URL (replacing bracketed placeholders):

> **Privacy Policy — Crewline**
>
> *Last updated: [DATE]*
>
> **1. Who operates this service**
> This Crewline server is operated by [ORGANIZATION / OWNER NAME] ("we", "us") at `[https://your-public-domain]`. Contact: `[support@your-domain]`.
>
> **2. What data Crewline stores**
> Crewline stores only the project planning data that you and your team enter into your workspace: user account details (name, email address, timezone, hashed password, optional two-factor authentication secret), projects, tasks, schedules, dependencies, labels, comments, baselines, holidays, and an append-only activity log of changes.
>
> **3. What the Claude MCP connector accesses**
> When you authorize Claude via OAuth 2.1:
> - **Read access (`read`):** Claude can read projects, tasks, timelines, workload, comments, team member names, and activity history that your Crewline account is permitted to view.
> - **Write access (`write`, optional on the consent screen):** Claude can create, update, comment on, move, delete, and revert planning items on your behalf. Every change is logged in Crewline History under your name with an AI badge.
> - Crewline never exposes passwords, two-factor secrets, session cookies, API tokens, or calendar feed secrets through MCP tools.
>
> **4. How OAuth tokens are handled**
> OAuth access tokens expire after 1 hour and refresh tokens rotate on every use (expiring after 30 days unused). Tokens are stored on the Crewline server only as cryptographic SHA-256 hashes, never in plaintext. You can revoke any Claude connection immediately from **Settings -> Connect Claude** (or by an admin disabling your account).
>
> **5. Third-party sharing and telemetry**
> Crewline has no advertising, no analytics, and no telemetry. When you use the Claude connector, the planning data returned by MCP tools is sent to Anthropic (Claude) solely to answer your requests in accordance with your Anthropic plan and privacy settings. Crewline does not sell or share your data with any other third party.
>
> **6. Data retention and deletion**
> Your planning data remains on this Crewline server until deleted or removed by your workspace administrator. You may request account deactivation or data export from your workspace administrator or by emailing `[support@your-domain]`.

---

## 3. Test account plan for Anthropic reviewers

Create a dedicated, populated demo workspace on the public HTTPS server before submitting:

1. **Workspace content:**
   - Two projects: `WEB` ("Website Relaunch", 8 tasks across statuses with dates, assignees, dependencies, labels, and comments) and `OPS` ("Quarterly Ops", 4 tasks).
   - At least one non-empty activity history trail (including a manual edit and a sample AI edit).
2. **Reviewer test accounts:**
   - **Primary reviewer account (Member role, read-write):** e.g., `reviewer@<your-domain>` with a strong unique password (2FA disabled for automated scanner compatibility, or documented TOTP seed if testing 2FA). Has access to `WEB` and `OPS`.
   - **Secondary guest account (optional, for role isolation checks):** e.g., `reviewer-guest@<your-domain>` assigned only to `WEB` (viewer), proving `OPS` is invisible.
3. **Step-by-step reviewer instructions to paste into the submission portal:**
   1. Add custom connector URL `https://<your-public-domain>/mcp` (leave OAuth Client ID and Client Secret blank).
   2. Click **Connect**; sign in with `reviewer@<your-domain>` and the provided password.
   3. On the Crewline consent screen, leave **Also let it make changes** checked and click **Allow**.
   4. Prompt 1 (read): *"List my Crewline projects and summarize tasks in WEB."* -> Verify `list_projects` and `list_tasks` return the demo projects.
   5. Prompt 2 (write): *"Create a task titled 'Directory review check' in WEB scheduled for next Monday."* -> Verify task creation succeeds and appears in Crewline History under the reviewer's name with the AI badge.
   6. Prompt 3 (read-only scope check): Disconnect the connector, reconnect with **Also let it make changes** unchecked, and confirm read prompts succeed while write prompts are refused (`insufficient_scope`).
   7. Cleanup: Revert or delete the test task via Crewline History or `delete_task`.

---

## 4. Requirement-to-implementation checklist

| Anthropic directory requirement | Status | Crewline implementation / evidence |
|---|---|---|
| Remote MCP over Streamable HTTP on public HTTPS (port 443) | Ready (needs public deploy) | `crates/core/src/features/ai/http.rs` (`/mcp` Streamable HTTP with `X-Accel-Buffering: no`, `Cache-Control: no-store`); `docs/INSTALL-server.md`, `docker/compose.proxy.yaml` |
| OAuth 2.1 with PKCE `S256` and public client (`none`) | Ready | `crates/core/src/features/oauth/` (`service.rs`, `http.rs`); `crates/core/tests/oauth_flow.rs`, `crates/core/tests/integration_oauth.rs` |
| RFC 9728 Protected Resource Metadata & RFC 8414 Authorization Server Metadata | Ready | `GET /.well-known/oauth-protected-resource/mcp`, `GET /.well-known/oauth-authorization-server` (`crates/core/src/features/oauth/http.rs`, `crates/core/tests/oauth_metadata.rs`) |
| Client ID Metadata Documents (CIMD) with SSRF guard | Ready | `crates/core/src/features/oauth/cimd.rs`, `ssrf.rs`, `crates/core/tests/oauth_ssrf.rs` |
| `401 Unauthorized` with `WWW-Authenticate` (`resource_metadata`) | Ready | `crates/core/src/features/ai/http.rs` + `oauth::OAuthEngine::www_authenticate` |
| Short-lived audience-bound access tokens & rotating refresh tokens | Ready | 1h access tokens bound to `https://<server>/mcp`, 30d rotating refresh tokens with reuse detection (`docs/OAUTH.md`) |
| `403 insufficient_scope` on read-only grants | Ready | `crates/core/src/features/ai/http.rs` + `mcp.rs`, verified in `crates/core/tests/integration_oauth.rs` |
| Per-member grants, independent revocation, disabled-member cutoff | Ready | `crates/core/src/features/server/routes_admin.rs`, `ui/src/features/ai/ConnectClaude.tsx`, verified in `crates/core/tests/integration_oauth.rs` |
| Rate limiting on `/oauth/token` and `/oauth/revoke` | Ready | `crates/core/src/features/server/oauth.rs` (`limit_credentials`), Anthropic connector IP group exemption in `features/ai/limits.rs` |
| Tool names <= 64 chars with `title`, `readOnlyHint`, `destructiveHint`, `idempotentHint` | Ready | `crates/core/src/features/ai/tools.rs`, verified in `crates/core/src/features/ai/mcpb.rs` tests |
| Descriptive, non-leaky error responses & no secrets in logs | Ready | `crates/core/src/features/oauth/http.rs`, `crates/core/tests/ai_log.rs`, `crates/core/tests/oauth_flow.rs` |
| Public Privacy Policy & Terms of Service URLs | Owner step | Draft policy text in Section 2 above |
| Publicly deployed server & live OAuth verification | Owner step | Steps in Section 5 below and `docs/OAUTH.md` |
| Reviewer test account & portal submission | Owner step | Plan in Section 3 above |

---

## 5. Owner-only steps (in order)

Do these yourself when ready to publish the connector:

1. **Choose the final name and licence** (plan decision D10) and update the placeholders in this document and the privacy policy.
2. **Deploy a public HTTPS Crewline server on port 443** (see `docs/INSTALL-server.md` and `docker/compose.proxy.yaml`):
   ```bash
   # Verify discovery endpoints from outside your network:
   curl -s https://<your-public-domain>/.well-known/oauth-protected-resource/mcp
   curl -s https://<your-public-domain>/.well-known/oauth-authorization-server
   curl -si -X POST https://<your-public-domain>/mcp | grep -i www-authenticate
   ```
3. **Host the Privacy Policy and Terms of Service** at `https://<your-public-domain>/privacy` and `https://<your-public-domain>/terms`, and make the repository public if the directory listing links to public docs.
4. **Run the live OAuth test** from `docs/OAUTH.md` ("Live test") using real `claude.ai`, Claude Desktop, and Claude Code, then update the verified cells in `ui/src/features/ai/reach.ts` and record the date and versions in `docs/OAUTH.md`.
5. **Create the populated reviewer test workspace and account** described in Section 3.
6. **Submit the connector** at `https://claude.ai/directory/manage` -> **Submit new** -> **MCP connector**, pasting the drafted answers from Sections 1–3.
7. **For local Claude Desktop `.mcpb` builds (macOS and Windows):** once macOS (`universal`/`arm64`) and Windows (`x86_64`) static binaries exist, run `./scripts/build-mcpb.sh --binary <path> --out <out>.mcpb` on each target platform, test double-click installation in Claude Desktop on macOS/Windows, and then update the "Claude Desktop, local" cell in `ui/src/features/ai/reach.ts`.
