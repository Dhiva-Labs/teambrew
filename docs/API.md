# The Teambrew REST API

Everything the Teambrew window does goes through this HTTP API, and so can
scripts. AI clients should use MCP instead (docs/MCP.md): it adds confirm
ids, paging and the AI badge's tool layer on top of the same service.

Every route here is in `crates/core/src/api/mod.rs` (the core) or a slice's
`routes()` (`crates/core/src/features/<slice>/`). Slices add their own
pages to this file as they land.

## Who may call it

| Where | Credential | Acts as |
|---|---|---|
| Desktop app (`teambrew serve --desktop`, 127.0.0.1 only) | The launch secret header `X-Crewline-Launch`, which only the app's own window has; `Host` must be `127.0.0.1:<port>`, and every request that changes something must send `Origin: http://127.0.0.1:<port>` | The workspace owner |
| Team server | A sign-in session (server slice), or `Authorization: Bearer <token>` with an `http` API token | That person; with a token, `via = api` and the token's name as the agent, so History shows the AI badge |

The desktop listener never accepts tokens; on the desktop, Claude uses
`teambrew mcp` (docs/MCP.md). On a server, bearer tokens are checked by
`features::ai::http::rest_actor`, which the server slice's
`actor_from_parts` calls (a merge hook):

- the token must be a live `http` token of an active person;
- a read-only token may only `GET` (and `HEAD`);
- a project-limited token is refused (403): it works only over `/mcp`;
- a token reaches planning content only (`TOKEN_ROUTES` in that file):
  `/api/state`, `/api/projects`, `/api/tasks`, `/api/labels`,
  `/api/ai/search`, `/api/team`, `/api/people`, `/api/events`,
  `/api/notifications` and `/api/schedule`. Everything else is refused
  with 403: sign-in, passwords, sessions and two-factor (`/api/auth`),
  `/api/admin`, `/api/server`, `/api/calendar` and feeds, `/api/moves`,
  setup, recovery, and listing, making or revoking tokens. A path segment
  naming a credential (`feed-token`, `sessions`, `password`, ...) is refused
  under any prefix. `/api/people`, `/api/notifications/settings` and
  `/api/events` are read-only for a token (`TOKEN_READ_ONLY_ROUTES`): a
  person may change their own name and sign-in email under `/api/people`, so
  a token that could write there would be an account credential, and the
  log's revert could undo a change to a person. A token undoes a batch with
  `revert_batch` over `/mcp`, which keeps to project content. A token is
  never a full account credential;
- the same failed-token and per-token limits as `/mcp` apply (docs/MCP.md);
- every accepted call notes the token's "last used" time.

Tokens are never accepted in a URL.

## Conventions

- Bodies are JSON (`Content-Type: application/json`), at most 1 MB.
- Errors are `{"error": "<plain sentence>"}` with 400 (invalid), 401 (no or
  bad credential), 403 (not allowed), 404 (not found), 409 (conflicts with
  the current state, or refused), 429 (rate limited, with `Retry-After`) or
  500 (nothing was saved).
- Dates are `YYYY-MM-DD`; timestamps are UTC ISO 8601 with milliseconds.
- Ids are UUIDv7 strings. Wherever a path takes `{id}` for a project, its
  key (`WEB`) works too; for a task, its key (`WEB-12`).
- **Retries.** Send `X-Client-Op-Id: <1 to 80 letters, digits, - or _>` with a
  change. A retry with the same id is answered from its receipt and never
  applied twice; an id used by someone else is refused with 409. Receipts are
  kept 30 days.
- Every change is one transaction with its activity events (old and new
  values) in the same commit.
- Deleting is soft: `deleted_at` is set, and `restore` clears it.

## Core routes

| Method and path | Body or query | Answer |
|---|---|---|
| `GET /healthz` | | `{"status":"ok"}`; open |
| `GET /api/instance` | | mode, `instance_id`, schema, version; open |
| `GET /api/state` | | `state` (`setup`, `ready` or `recovery`), workspace, `me`, version, data folder |
| `POST /api/setup` | `{your_name, workspace_name, timezone?}` | the owner and workspace ids; once only |
| `GET /api/projects` | `?deleted=1` to include deleted | projects with `open_tasks` and `tasks` |
| `POST /api/projects` | `{key, name, colour?, description?, status?}` | the project |
| `GET /api/projects/{id}` | | the project |
| `PATCH /api/projects/{id}` | any of `key, name, colour, description, status, lead_id, auto_schedule` | the project |
| `DELETE /api/projects/{id}` | | the project, deleted |
| `POST /api/projects/{id}/restore` | | the project |
| `GET /api/projects/{id}/tasks` | `?deleted=1` | its tasks, in list order |
| `POST /api/projects/{id}/tasks` | `{title, ...}` with any editable task field | the task |
| `GET /api/projects/{id}/labels` | | its labels, deleted ones included |
| `POST /api/projects/{id}/labels` | `{name, colour?}` | the label |
| `GET /api/projects/{id}/activity` | `?before=<seq>&limit=<1..500>` | its events, newest first |
| `PATCH /api/labels/{id}` | `{name?, colour?}` | `{"ok":true}` |
| `DELETE /api/labels/{id}` | | `{"ok":true}`; taken off its tasks |
| `GET /api/tasks/{id}` | | the task |
| `PATCH /api/tasks/{id}` | any editable field (below) | the task |
| `DELETE /api/tasks/{id}` | | the task, deleted with its subtasks |
| `POST /api/tasks/{id}/restore` | | the task, with the subtasks deleted with it |
| `POST /api/tasks/{id}/move` | `{project_id}` (id or key) | the task, with its new key; two events per moved task, one in each project's feed |
| `GET /api/tasks/{id}/history` | | its events, newest first |
| `GET /api/events/live` | | server-sent events: `hello`, then `change` for every committed event (team slice) |

Editable task fields: `title`, `description` (markdown), `status` (a status
id of its project), `priority` (`low`, `normal`, `high`, `urgent`),
`planned_start`, `planned_end`, `deadline`, `actual_start`, `completed_at`,
`estimate_hours`, `progress` (0 to 100), `milestone`, `parent_id`, `labels`
(label ids), `assignee_id`, `watchers` (person ids). Entering a done status
sets `completed_at` to today unless the same change sets it.

An event is `{seq, id, at, project_id, actor_id, actor_name, via, agent,
entity_type, entity_id, entity_key, entity_title, action, changes:[{field,
old, new}], batch_id}`. `agent` is set when an AI made the change (the
token's name).

## AI routes (`/api/ai/...`)

These act for the person calling (on the desktop, the owner). Tokens are
always the caller's own.

### `GET /api/ai/tokens`

```json
{ "tokens": [ { "id": "…", "name": "Claude on laptop", "access": "read_write", "channel": "stdio",
                "projects": null, "source": "manual", "created_at": "…", "last_used_at": null,
                "expires_at": null, "revoked_at": null, "revoked_reason": null, "stale": false } ],
  "default_channel": "stdio", "channels": ["stdio", "http"] }
```

Live tokens first, then up to 20 revoked ones. `projects` is null for every
project, else `[{id, key, name}]`. `stale` is true when a live token has not
been used for 90 days. No hash is ever returned.

### `POST /api/ai/tokens`

```json
{ "name": "Claude on laptop", "access": "read_write", "channel": "stdio",
  "projects": ["WEB"], "expires_in_days": 90 }
```

`access` defaults to `read_only`; `channel` to `stdio` on the desktop and
`http` on a server (a server makes only `http` tokens); `projects` takes ids
or keys, none or empty for every project; `expires_in_days` 1 to 3650, none
for never. The answer holds the token itself, **once**:

```json
{ "token": { "id": "…", "name": "Claude on laptop", … }, "secret": "crw_<64 hex>" }
```

`X-Client-Op-Id` is ignored here: a replayed answer could not hold the
secret, which is never stored, so a retry makes a second token.

### `POST /api/ai/tokens/{id}/revoke`

`{"ok": true}`. The token stops working at its next call. Logged as an
`api_token` event.

### `GET /api/ai/connect`

What the Connect Claude screen prints:

```json
{ "kind": "desktop", "program": "/opt/Teambrew/resources/teambrew", "package": "deb",
  "data_dir": "/home/asha/.local/share/teambrew", "mcp_url": null, "public_url": null,
  "workspace": "Northwind Studio", "version": "0.0.1" }
```

`program` is the running program's absolute path; `package` is `deb`, `snap`,
`dev` or `other`; `mcp_url` is set on a server with a public address. On a
server, `program`, `package` and `data_dir` are null: they are the server's
internals, and nobody runs `teambrew mcp` there.

### `GET /api/ai/search`

`?q=<words or a key>&project=<id or key>&include_done=1&limit=<1..100>&cursor=<n>`

Full-text search over task titles and descriptions (FTS5; prefixes match,
accents are folded, a key such as `WEB-12` finds that task), unfinished tasks
only unless `include_done`. Deleted tasks and projects are left out, and so
is every project the caller may not see (a guest sees only their own
projects); naming one in `project` answers 404.

```json
{ "tasks": [ { "id": "…", "key": "WEB-1", "project_key": "WEB", "title": "Draft the homepage copy",
               "status": "planned", "priority": "normal", "assignee": null, "planned_start": null,
               "planned_end": null, "deadline": null, "labels": [], "snippet": "…«homepage»…" } ],
  "next_cursor": null }
```

`next_cursor` is the offset of the next page, or null.

### `/mcp`

The MCP endpoint (Streamable HTTP), on team servers only. See docs/MCP.md.
