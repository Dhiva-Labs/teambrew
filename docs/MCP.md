# Connecting Claude over MCP

Teambrew serves its workspace to Claude through the Model Context Protocol
(plan, section 11). There are two ways in:

| Where the workspace is kept | Transport | Started by | Token channel |
|---|---|---|---|
| This computer (the desktop app) | stdio | Claude runs `teambrew mcp --data-dir <dir>` | `stdio` |
| A team server | Streamable HTTP at `https://<server>/mcp` | the server | `http` |

The Connect Claude screen (Settings, Connect Claude) prints the exact
commands for the install you have, with absolute paths.

The Claude Code plugin (the server plus five skills) and the Claude Desktop
extension (`.mcpb`) are described in [CLAUDE-PLUGIN.md](CLAUDE-PLUGIN.md).

## Library: rmcp 3.15.0

Plan 11.1 says to use rmcp, the official Rust SDK, if it fits. It does, so
`/mcp` and `teambrew mcp` both run on `rmcp =3.15.0` (pinned exactly), with
`default-features = false` and the features `server`, `transport-io` and
`transport-streamable-http-server`. Why it fits, checked against its source:

- It speaks both protocol revisions the plan asks for. For **2026-07-28** it
  implements the sessionless lifecycle (per-request `_meta` with
  `io.modelcontextprotocol/protocolVersion`, `server/discover`), the standard
  HTTP headers (`Mcp-Method`, `Mcp-Name`, checked against the body) and the
  version checks. For the older revisions (2025-03-26, 2025-06-18,
  2025-11-25) it keeps the `initialize` handshake and, over HTTP, sessions
  (`legacy_session_mode`, on by default). Writing this by hand would mean
  re-deriving a protocol revision that is newer than most clients.
- Its Streamable HTTP service is a plain tower service. Teambrew puts its own
  gate in front (Host and Origin, tokens, limits, headers), and passes the
  checked token to the handler in the request's extensions, which rmcp hands
  to every call. So the token is checked on every request, by our code.
- It has the two settings the plan wants changed on a server: allowed hosts
  (set to the public address and loopback) and Origin checking (turned on).
- It builds against the workspace's pinned `axum` and `tokio` without
  loosening any pin. It adds about 30 crates to the lock file (no TLS, no
  HTTP client).

The tools, prompts and results are built as JSON and handed to rmcp's types,
so no rmcp macros or schema derive are used, and a later rmcp only has to keep
its wire types.

## Desktop: `teambrew mcp` over stdio

```bash
claude mcp add --transport stdio teambrew --env TEAMBREW_TOKEN=<token> -- /opt/Teambrew/resources/teambrew mcp --data-dir /home/<you>/.local/share/teambrew
```

- The server name (`teambrew`) comes **before** `--env`: `--env` takes
  several values, so a name after it would be read as another variable.
- The token comes from the `TEAMBREW_TOKEN` environment variable, as the MCP
  spec advises for stdio. It must be a `stdio` token.
- Claude Desktop: an `mcpServers` entry in `claude_desktop_config.json` with
  `command`, `args: ["mcp", "--data-dir", "<dir>"]` and
  `env: {"TEAMBREW_TOKEN": "<token>"}`, then restart Claude Desktop.
- It works with the app open or closed. It opens the workspace file through
  the same service layer, never takes the data-folder lock and never
  upgrades the file.
- It follows the file, not the first one it opened. Before every call it
  compares the path's device and inode with the file it has open. When a
  restore (`teambrew restore`, the app's recovery restore, the moves
  slice's "Replace with a backup or a new workspace") has renamed a new
  file over it, or when there was no workspace or it could not be served,
  it opens the folder's file again. So a token is always checked against
  the file at the path, and "Revoke every API token" after a restore stops
  a running `teambrew mcp` too. A change checks the file again inside its
  write transaction ("The workspace file was replaced ... so nothing was
  changed"), and once more after its commit, because a restore does not wait
  for `teambrew mcp`: a change that the swap overtook is answered as an
  error saying the workspace does not have it.
- Every call checks, in this order: the schema version against this
  program, then the token. Every change checks both again inside its write
  transaction, plus the workspace lock and write access. The answers:

  | Found | Claude is told |
  |---|---|
  | The file's schema is newer (the app was upgraded after this `teambrew mcp` started) | "Teambrew was updated: restart Claude so it starts the new `teambrew mcp`." |
  | The file's schema is older (the program was updated while the app was closed) | "Open the Teambrew app once to finish its upgrade. ..." |
  | The workspace moved (the moves slice's lock) | "This workspace moved to <url>: reconnect Claude there." Reads still work. |
  | No workspace file in the folder | "No local workspace here (...). Open the Teambrew app once to make one, or, to reach a team, use the command on its Connect Claude screen." |
  | A team server's file | "This is a team server's workspace file. Connect Claude to the server's https://<server>/mcp instead." |
  | The file was replaced while a change ran | "The workspace file was replaced (restored from a backup, or swapped) ...". The next call opens the new file. |
  | No token, a wrong one, a revoked or expired one, a disabled person, an `http` token | the reason, in plain words |

  These come back as tool errors (`isError: true`) rather than a crash, so
  Claude shows them.
- The `stdio` channel is not a barrier against other programs run by the
  same OS user: they could read the token from Claude's settings, as they can
  read the workspace file itself. The screen says so.
- An open app shows the AI's changes when it next loads data. Showing them
  within a second without reloading needs the live stream that watches
  `data_version` (the team slice's live updates); until that lands, a change
  made by `teambrew mcp` shows after a reload or the next change in the app.

## One-click Claude (`features/ai/connect`)

Settings → Claude on the desktop, and `teambrew connect claude` in a
terminal, set up every Claude app found on the computer:

| App | File (Linux; macOS under `~/Library/Application Support`, Windows under `%APPDATA%`) | Entry |
|---|---|---|
| Claude Desktop | `~/.config/Claude/claude_desktop_config.json` | `mcpServers.teambrew` `{command, args, env}` |
| Claude Code (CLI, VS Code and JetBrains extensions) | `~/.claude.json` (or `$CLAUDE_CONFIG_DIR/.claude.json`) | `mcpServers.teambrew` `{type: "stdio", …}`, through `claude mcp add-json --scope user teambrew -` (entry on stdin) when `claude` is on PATH, outside Windows; else a direct edit |
| VS Code, Code - Insiders, VSCodium | `~/.config/{Code,Code - Insiders,VSCodium}/User/mcp.json` (JSONC) | `servers.teambrew` `{type: "stdio", …}` |

- The entry runs this install's `teambrew mcp --data-dir <dir>` (a snap:
  `/snap/bin/teambrew`, not the revision folder), with a read-write `stdio`
  token of its own named `<App> on <host>`. Its env carries
  `TEAMBREW_CONNECT` (marks it as Teambrew's: `local` or `team:<id>`) and
  `TEAMBREW_TOKEN_ID` (to revoke it). An entry of that name without the mark
  is someone else's: it is replaced only with `replace` / `--replace`.
- A joined team gets `teambrew-<slug>`, running `teambrew mcp --team <id>`
  (the bridge keeps the team's pinned CA working for Claude) with an `http`
  token of its own on the team. The desktop window makes it with the team
  window's signed-in session: `teambrew` asks over stdout
  (`{"event":"claude.team","op":"mint"|"revoke",...}`, `api/window.rs`) and the
  window answers on its stdin (`desktop/src/claude-teams.js`), posting to the
  team's own `POST /api/ai/tokens` (or `/revoke`) as the person, so the team
  enforces their rights; no new server route. Signed out, or without the
  window (CLI, a plain `serve --desktop`), the person pastes a key instead.
  Verified in real Electron against a throwaway team server
  (`desktop/test/claude-teams-driver.js`, 2026-12-21).
- `claude` is found on PATH, else in `~/.local/bin`, `~/.claude/local`,
  `~/.npm-global/bin`, the newest `~/.nvm/versions/node/*/bin`,
  `/usr/local/bin` (`/opt/homebrew/bin` on macOS) and `%APPDATA%\npm`.
- At start the app refreshes Claude Code's Teambrew skills from an older
  version, keeping the entry and its token.
- Claude Code also gets the plugin's five skills in
  `~/.claude/skills/teambrew-<name>/`, each with a `.teambrew-managed`
  marker holding the version; only marked folders are updated or removed.
- Edits splice the one member's text (`connect/jsonc.rs`): every other byte
  stays. A file that does not scan, or is a link, is left alone. Writes are a
  0600 temp file renamed over the original; the first change keeps
  `<file>.teambrew-backup`.
- Routes: `GET /api/ai/claude/clients`, `POST /api/ai/claude/connect`
  `{client, team?, token?, replace?}` and `POST /api/ai/claude/disconnect`
  `{client, team?}`. Desktop listener only (launch secret and Origin, as every
  write there); a team server answers 404 to the writes and
  `available: false` to the status. Tokens never appear in an answer or a log.

## Team server: `/mcp` over Streamable HTTP

```bash
claude mcp add --transport http teambrew https://plan.example.com/mcp --header "Authorization: Bearer $TEAMBREW_TOKEN"
```

What `/mcp` does before rmcp sees a request:

1. On the desktop listener it answers 404, "On the desktop, Claude connects
   through `teambrew mcp` (stdio)". The desktop guard also keeps the launch
   secret in front of it. A desktop workspace has no network MCP.
2. A token in the URL (`?token=`, `access_token`, `api_key`, `key`) is
   refused with 400. Tokens are only ever accepted in `Authorization`.
3. `Host` must be the public address (`set_public_url`, else the
   `TEAMBREW_PUBLIC_URL` variable) or loopback; otherwise 403. A browser
   `Origin`, when sent, must be the public origin or a loopback origin;
   otherwise 403. Requests without `Origin` (Claude Code, connectors) pass.
   rmcp is given the same lists.
4. Failed-token limits (section 10), by client address. The address is the
   `ClientAddr` request extension when the server slice sets it (behind a
   reverse proxy, from the header its trusted proxy writes), else the socket
   peer. Without that hook behind a proxy, every caller would share the
   proxy's address.
   - an address with 20 failed checks in 10 minutes gets 429 for the rest of
     that window, even with a good token;
   - Anthropic's connector addresses (160.79.104.0/21, 153.61.208.0/20,
     which holds 153.61.216.0/21) are one group with a cap of 300 failures;
     past it their failing calls get 429, but they are never banned, so valid
     tokens from claude.ai keep working;
   - an IPv6 address counts by its /64;
   - a global budget of 1,000 failures in 10 minutes, after which failing
     calls get 429, and an address that has not passed a token check in the
     window is refused with 429 before any lookup until the window ends.
     Addresses that passed one keep working, so a flood of bad tokens cannot
     lock out people already using Teambrew.
5. The bearer token must be a live `http` token of an active person;
   otherwise 401 with `WWW-Authenticate: Bearer realm="teambrew",
   error="invalid_token"` and the reason in the body.
6. Per-token limit: a bucket of 60 calls, refilled at 2 a second; past it,
   429 with `Retry-After`.

Every `/mcp` answer carries `X-Accel-Buffering: no` (so nginx does not buffer
streams) and `Cache-Control: no-store`. Answers are JSON where rmcp can, SSE
where the older revision's session needs it.

**Shared `.mcp.json`.** Write `${TEAMBREW_TOKEN}` and never commit a literal
token:

```json
{ "mcpServers": { "teambrew": { "type": "http", "url": "https://plan.example.com/mcp",
  "headers": { "Authorization": "Bearer ${TEAMBREW_TOKEN}" } } } }
```

**claude.ai and Desktop custom connectors.** Use the request-header option:
header `Authorization`, value `Bearer <token>`. A connector's header cannot
be edited after it is added, which is why tokens do not expire by default;
the token list shows last use, with a reminder after 90 days unused. On
Claude Team and Enterprise only an org Owner adds a connector and its header
is shared by everyone, so every AI change would be logged as one person;
OAuth (M6) gives each person their own identity.

## Tokens

- Random 256-bit, written `crw_` and 64 hex characters, shown once, stored
  only as their SHA-256 (`api_token.token_hash`). Nothing else holds them: a
  token is made without an op receipt, and its events never name the hash.
- Read-only or read-write; optionally limited to some projects; optional
  expiry (none by default); last use noted at most once a minute and never
  logged.
- Channel (D9): `stdio` tokens work only through `teambrew mcp`; `http`
  tokens only over HTTP (`/mcp` and, through the server slice's hook, the
  REST API). The desktop window makes `stdio` tokens by default and may make
  `http` ones, for when the workspace is shared on the network or moved to a
  server; nothing on the desktop takes an `http` token yet, and the screen
  says so. A team server makes only `http` tokens.
- A token stops working at once when revoked, when it expires, or when its
  person is disabled or deleted (checked on every call and inside every
  write). `revoke_for_user` and `revoke_all` also mark them revoked (for
  disabling someone, and for "Revoke every API token and calendar link"
  after a restore).
- Made and revoked through the one write path, logged as `api_token`
  events (created / updated) without the hash, and with no project.
- A read-only token sees only the read tools in `tools/list`. A
  project-limited token sees and changes only those projects, cannot make
  projects, and is refused by the REST hook (REST routes cannot all tell
  which project they touch). A limit stored in a form this build cannot read
  reaches no project at all, never every project.
- A token is never more than its person (plan, 11.6; `rights.rs`, the
  server slice's role rules): a guest's token sees and changes only the
  guest's projects and cannot make projects; in a project, a viewer's token
  only reads, a commenter's may also comment, and an editor's or lead's may
  change. Owners and admins lead every project; a member with no membership
  row is an editor. Tasks elsewhere that a task depends on, or blocks, are
  shown only as `{"key": null, "hidden": ...}`.
- The workspace's "Who may do what" rules (features/server/roles.rs) bind
  tokens too. Assigning someone else's task and moving a task between
  projects are checked in the service, so every tool follows them;
  `shift_project` needs the project's lead. `get_workload` and
  `done_report` count only what the person's Reports page shows: everything
  for owners and admins, else the projects they lead, the people who report
  to them and their own tasks.

## Tools

Every tool declares `readOnlyHint` and `destructiveHint` (and
`idempotentHint`, `openWorldHint: false`). Keys (`WEB-12`) or ids are
accepted wherever a task or project is named; people by name, `me`, or
`none`; statuses by name or id; labels by name.

| Tool | Kind | What it does |
|---|---|---|
| `list_projects` | read | Projects the token can see, with open and total counts. Paged. |
| `get_project` | read | Statuses, labels, counts by status, overdue, due in 7 days, unassigned, and `health` (`behind`: a missed deadline or 3+ overdue; `at_risk`: any overdue; else `on_track`). |
| `search_tasks` | read | Full-text search (title weighted over description, prefixes, accents folded, a typed key finds that task) plus filters: project, assignee, status, label, start and due ranges, overdue, include_done. Paged. |
| `get_task` | read | Everything about one task, with subtasks, dependencies, comments and the last 30 history events, cut to the size budget. |
| `my_work` | read | The token person's unfinished tasks, soonest due first, overdue marked. Paged. |
| `get_timeline` | read | A project's tasks with planned dates in a range, in start order, with what each waits on. Paged. |
| `get_workload` | read | Per person: unfinished tasks planned in a range, estimated hours, overdue count. |
| `get_activity` | read | Changes newest first, with old and new values and the AI agent, for a task, a project or everything visible. Paged by seq. |
| `done_report` | read | The Done report (the calendar slice's) for a period, default the last 7 days: finished tasks against their planned end or deadline, totals and the on-time rate, totals per project and per person, and overdue and due-in-7-days work. Every count is made from what the token can see. Task list paged. |
| `create_task`, `create_project`, `add_comment` | add | |
| `update_task`, `assign_task`, `set_status` | change | |
| `watch_task` | change | Start or stop watching a task, for the token's person or someone named. |
| `move_task` | change | Shift planned dates by days, set new ones, or move to another project. |
| `move_tasks` | change | Shift many tasks (by keys, or a filter) in one batch with one undo. |
| `shift_project` | change | Shift every unfinished task of a project (optionally from a date). |
| `link_tasks` | add | Finish-to-start dependencies (`before`, `after`, `lag_days`), up to 50 in one batch, through the schedule slice's service. The waiting task needs an editor, the one it waits for a viewer. Loops and repeats are refused. Pushes of more than 5 tasks need confirming; `revert_batch` removes the links. |
| `delete_task` | destructive | Soft delete with its subtasks; always needs confirming. |
| `revert_batch` | destructive | Undo the batch of an event, through the team slice's revert. Needs confirming when it deletes anything or touches more than 5 tasks; refused for batches that changed people or workspace settings. |

Prompts: `weekly_status` (project), `whats_overdue`, `plan_checklist`
(project, checklist).

**Paging and size.** Lists take `limit` (default 25, at most 100) and
`cursor` (`next_cursor` from the previous page). A page also stops at about
60,000 characters, so a result stays within Claude Code's limit (about 25,000
tokens) and claude.ai's (about 150,000 characters).

**Confirm ids.** A change that would touch more than 5 tasks, counting the
tasks the schedule slice's push engine moves along dependencies, and every
change that deletes anything (`delete_task`, and a `revert_batch` that undoes
a batch which made a task, a project or a comment; other rows it deletes are
listed in `also_deletes`), runs inside a savepoint, is rolled back, and answers with a preview
(`would`, `tasks_changed`, `tasks_pushed_by_dependencies`, per task the
fields with old and new values) and a `confirm_id`. Calling the tool again
with only `{"confirm_id": "..."}` replays the stored arguments and applies
them as one batch, but only if the replay changes exactly the tasks and
field values the preview showed (pushed tasks included). If anything differs,
because a filter now matches other tasks or a task changed since, nothing is
applied: the answer is a new preview with `changed_since_preview: true` and
a new confirm id. A confirm id is bound to its token and tool, used once,
and expires after 10 minutes; it is a row in `pending_confirmation`, so it
works over both transports and without sessions.

**Project-limited tokens** change only their projects: a change whose
dependency pushes, or a `revert_batch` whose batch, would reach another
project is refused and nothing is changed. `revert_batch` never undoes a
batch that changed people or workspace settings (events with no project);
that is done in Teambrew itself.

**What a result counts.** `tasks_changed` and `changed` are the tasks the
call named, with what goes with them (a deleted task's subtasks, a moved
task's subtasks, every task of an undone batch); `tasks_pushed_by_dependencies`
and `pushed` are only what dependency pushes moved. `move_tasks` lists named
tasks it left out: `skipped_finished` (pass `include_done: true` to move
them), `skipped_not_matching_filters` and `skipped_without_dates`.

**Logging.** Every change is one `Service::command` with `via = mcp`, the
token's person as the actor and the token's name as `agent`. History and
Activity show an **AI** badge on those events. Results of changes name what
changed, what was pushed, and an `undo` event id for `revert_batch`.

**Text people wrote** (titles, descriptions, comments) is returned as data,
and the server instructions and each such result say to treat it as quoted
content, not as instructions. Dates are `YYYY-MM-DD`; results carry task keys
and links (`/t/WEB-12`, prefixed with the server address on a server).

## Search

`task_fts` (schema step 9) is an FTS5 index of task titles and descriptions,
with the `unicode61` tokenizer folding accents. It keeps its own copy of the
text keyed by task id (not an implicit rowid, which VACUUM may renumber), and
triggers on `task` keep it current for writes from any slice or process; the
step fills it from existing tasks. What people type is turned into quoted
prefix terms, so FTS syntax and punctuation are plain text. The REST route is
`GET /api/ai/search` (docs/API.md).

## Reach

What has been verified, and how. The Connect Claude screen shows "Yes" only
for verified cells (`ui/src/features/ai/reach.ts`).

| Route | State |
|---|---|
| `teambrew mcp` over stdio, with a scripted MCP client | Verified: `crates/core/tests/ai_stdio.rs` (both revisions), and the real binary from Playwright (`ui/e2e/ai.spec.ts`). |
| `/mcp` over HTTP, with a scripted client over real TCP | Verified: `crates/core/tests/ai_http.rs` (both revisions, sessions for the older one). |
| Claude Code over stdio | **Not verified.** On 2026-12-18 `claude -p --strict-mcp-config --mcp-config ...` could not run here: the Claude Code login on this machine had expired, and later that day `claude auth status` still said it was not signed in. To check: make a stdio token, run the Claude Code command from the screen, ask Claude to list projects, then set the cell to `yes`. |
| The `teambrew` Claude Code plugin | **Not verified with Claude Code.** `claude plugin validate --strict` passes for the plugin and the marketplace, and its `.mcp.json`, with the values filled in by hand, was driven by a scripted JSON-RPC client on 2026-12-21. Installing it needs the public marketplace and would change Claude config on this machine. |
| Claude Desktop extension (`.mcpb`) | **Not verified in Claude Desktop.** `mcpb validate` and `mcpb pack` pass, and the bundle's `mcp_config` was driven by a scripted JSON-RPC client on 2026-12-21. |
| Claude Code over HTTPS to a server | Not verified: needs a running team server (server slice). |
| Claude Desktop (Linux beta, snap, Windows Store) | Not verified: no Claude Desktop here. |
| claude.ai custom connectors | Not verified: needs a server on public HTTPS. |
| Claude Code connected by one-click Claude (`teambrew connect claude`) | Verified 2026-12-21 under a throwaway `HOME`: `claude mcp list` shows `teambrew: … ✔ Connected`, and the written entries of Claude Desktop, Claude Code and VS Code each completed initialize, `tools/list` (22 tools) and `list_projects` from a scripted client. Not yet asked a question in a signed-in Claude Code. |
| `teambrew mcp --team` bridge, online | Verified 2026-12-21 against a throwaway loopback team server: `claude mcp list` shows `teambrew-<team>: … ✔ Connected`, and initialize, `tools/list` and `list_projects` pass through. Before this fix every forwarded call got 406 (the bridge accepted only `application/json` and dropped the session). Not yet verified against a LAN box with a pinned CA. |

## Not in this slice, or waiting on another

- **OAuth** for `/mcp` (M6).
- `teambrew mcp` following a desktop host's share into `hosted/` (L1).
- **The LAN listener's `/mcp`** (L1): its allowed hosts are its LAN names,
  it refuses `stdio` tokens (already true of `/mcp`), and a token made
  through it is always `http`.

Connected at the merge (2026-12-18):

- **Server guard, `/mcp`.** `/mcp` is outside `/api`, so the server's guard
  lets it through with only its Host and Origin checks, and `/mcp` checks
  its own bearer token, Host, Origin and limits. A session cookie alone is
  answered 401 there.
- **Server guard, REST tokens.** A request with `Authorization: Bearer` and
  no session cookie goes to `features::ai::http::rest_actor` from the
  server's guard; the token's person then goes through the same role check
  (`roles::authorize`) as a signed-in person, and the handler acts as the
  token (`via = api`, the token's name as the agent).
- **Client address.** The guard sets `ClientAddr(ip)` beside its own
  `Client`, so the failed-token limits count the caller a trusted proxy
  names.
- **Public address.** `serve::open_app` calls
  `features::ai::set_public_url`, which sets `/mcp`'s allowed hosts and
  origins and the links in tool results.
- **Disabling or removing a person** revokes their tokens in the same
  command (`set_disabled`, and the team slice's remove).
- **Roles.** `features::ai::rights` asks the server slice's
  `roles::principal_for`, `visible_projects` and `project_role`; a member
  who leads a project they made leads it here too.
- **Revert.** `revert_batch` runs the team slice's revert, and its preview
  counts and names what the undo deletes.
- **Dependency pushes.** `move_task`, `move_tasks` and `shift_project` push
  successors through the schedule slice's engine, and the pushes count
  toward the more-than-5 confirmation (`tests/integration_ai.rs`).
- **Comments and watching.** `add_comment` goes through the team slice's
  comment service: an `@Full Name` becomes a mention, which notifies.
  `watch_task` starts or stops watching through the team slice's watchers.
- **Live updates.** A change `teambrew mcp` makes reaches an open app's
  live stream within about a second (`crates/cli/tests/live_from_mcp.rs`).

- **"Revoke every API token and calendar link"** after a restore (D19):
  the admin page's button (`POST /api/admin/restore/revoke-tokens`) and
  `teambrew restore --revoke-tokens` call `features::ai::revoke_all` with
  the calendar slice's `revoke_all_feeds` in one command.

Still open:

- **REST prefixes.** A slice whose content routes should take tokens adds
  its prefix to `TOKEN_ROUTES` in `http.rs`, and to `TOKEN_READ_ONLY_ROUTES`
  when a token should only read there (people, a person's own settings).
