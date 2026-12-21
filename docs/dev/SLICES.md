# Slices: building M1 to M3 in parallel

After M0, the work is split into six slices. Each one is built on its own
branch, cut from the groundwork commit ("Lay groundwork for the team,
schedule, calendar, server, moves and AI slices"), and merged back to `main`.
This page says what each slice owns, which files are shared and how to touch
them, and the contracts between slices. The plan is
`~/dhiva-labs/notes/team-planner-plan.md`.

## The six slices

| Slice | What it builds | Schema step | Test ports |
|---|---|---|---|
| server | Team server mode, accounts, sign-in, roles, Docker | `0004_server.sql` | 27100 to 27109 |
| moves | Local only or on a server: first launch, "Where it lives", move, export and import, the Join a team window | `0005_moves.sql` | 27120 to 27129 |
| team | People, assignee, watchers, comments, notifications, My Work, Board, filters, live updates, audit and revert | `0006_team.sql` | 27140 to 27149 |
| schedule | Timeline (Gantt), dependencies and pushes, baselines, the Calendar view, portfolio, workload, holidays | `0007_schedule.sql` | 27160 to 27169 |
| calendar | iCal feeds, Google Calendar push, the Done report, CSV and JSON export, CSV import | `0008_calendar.sql` | 27180 to 27189 |
| ai | API tokens, `teambrew mcp` over stdio, `/mcp` over HTTP, the tools, full-text search, the Connect Claude screen | `0009_ai.sql` | 27200 to 27209 |

A reviewer of a slice adds 10 to its ports (team's reviewer uses 27150 to
27159). Playwright takes its port from `TEAMBREW_E2E_PORT`:

```bash
TEAMBREW_E2E_PORT=27140 npx playwright test e2e/team.spec.ts --project=chromium
```

## What each slice owns

Every slice owns, and is the only one to edit:

- `crates/core/src/features/<slice>/` (its routes, service code and handlers)
- `ui/src/features/<slice>/` (its screens; `index.tsx` keeps the export
  names below, and imports the slice's own `styles.css`)
- `crates/cli/src/slices/<slice>.rs`, its `teambrew` subcommands (its
  `Cmd` enum is flattened into the command list, so `teambrew mcp` is a
  variant of `slices::ai::Cmd`)
- `crates/core/migrations/000N_<slice>.sql`, its reserved schema step
- `crates/core/tests/<slice>_*.rs`
- `ui/e2e/<slice>.spec.ts`

And besides:

| Slice | Also owns |
|---|---|
| server | `docker/`, `docs/INSTALL-server.md`, and the non-desktop branch of `Serve` in `crates/cli/src/main.rs` (standalone `teambrew serve`) |
| moves | `desktop/src/`, `desktop/test/` |
| team | `ui/src/components/ListView.tsx`, `TaskPage.tsx`, `EventList.tsx`, `ActivityView.tsx` |
| schedule | nothing else |
| calendar | `docs/GOOGLE.md` |
| ai | `docs/API.md`, `docs/MCP.md` |

`TaskPage.tsx` belongs to team, but its three slots are fixed:
`<TaskPeople>` (team) under the fields, `<TaskDependencies>` (schedule)
after it, and `<TaskComments>` (team) above History. Team may restyle the
page but keeps those three, with the same props.

### UI slots

Each `ui/src/features/<slice>/index.tsx` exports these names, already wired
into the app. Keep the names and props; replace the bodies.

| Slice | Exports | Where they show |
|---|---|---|
| server | `SignInPage`, `ServerSetupPage`, `AdminPage` | `/signin`, `/setup-server` (both outside the shell, before any workspace loads), `/admin` |
| moves | `FirstLaunch`, `WhereItLives` | `/welcome` (outside the shell), `/where`; `<WhereItLives variant="summary" />` is the sidebar's "Kept on" line |
| team | `PeoplePage`, `MyWorkPage`, `BoardView`, `AuditPage`, `NotificationsBell`, `TaskPeople`, `TaskComments` | `/people`, `/my-work`, `/p/:key/board`, `/audit`, the top bar, the task page |
| schedule | `TimelineView`, `CalendarView`, `PortfolioPage`, `WorkloadPage`, `TaskDependencies`, `SlippageReport`, `HolidaysPanel` | `/p/:key/timeline`, `/p/:key/calendar`, `/portfolio`, `/workload`, the task page, `/reports`, `/settings` (inside a "Holidays" panel) |
| calendar | `CalendarSettingsPage`, `DoneReport`, `ExportPanel` | `/settings/calendar`, `/reports` |
| ai | `ConnectClaudePage`, `ApiTokensPanel` | `/settings/claude`; the tokens panel goes where ai puts it |

Props come from `ui/src/features/slots.tsx`: project views take
`ProjectViewProps` (`{ project }`), task blocks take `TaskSlotProps`
(`{ task, project }`). `/reports` renders `DoneReport`, `SlippageReport` and
`ExportPanel` in that order; each brings its own heading.

### Server routes

Each slice registers full paths in its own `routes()` in
`crates/core/src/features/<slice>/mod.rs`; `features::routes()` merges all
six into the API. Two slices must never register the same method and path
(axum panics at start if they do), so keep to your prefixes:

| Slice | Paths |
|---|---|
| server | `/api/auth/...`, `/api/admin/...`, `/api/server/...` |
| moves | `/api/moves/...` |
| team | `/api/team/...`, `/api/people/...`, `/api/events/...`, `/api/notifications/...` |
| schedule | `/api/schedule/...` |
| calendar | `/api/calendar/...`, and the feeds under `/feed/...` |
| ai | `/api/ai/...`, and `/mcp` |

A slice may also add a sub-path under the core's resources (for example
`/api/tasks/{id}/comments` for team) when no other slice uses that sub-path.
Spell the parameter `{id}` there, as the core does: the router refuses two
names for the same segment.

## Seams already in place

Use these rather than editing shared code:

- **Who acts.** Every writing handler takes `CurrentActor`
  (`crates/core/src/api/actor.rs`). On the desktop (`AppKind::Desktop`) it is
  the workspace owner, as before. On a server (`AppKind::Server`, set with
  `App::with_kind`) it calls `features::server::auth::actor_from_parts`,
  which the server slice fills; the stub answers 401.
- **Handler helpers.** `crate::api::handlers::{command, read, blocking,
  service, to_json, project_id, task_id, op_id, ApiError, ApiResult}`.
  `command(&app, &actor, &headers, |w| ...)` runs one service command as
  that actor.
- **Routes without the guard.** `api::routes()` is every route unguarded;
  `api::router()` wraps it in the desktop guard. The server wraps
  `api::routes()` in its own guard instead.
- **Open routes on the desktop.** Return true from your slice's
  `is_open(method, path)` for a path the desktop listener answers without
  the launch secret (feeds, for example).
- **State on `App`.** Put what your slice keeps while running (caches,
  channels, the Google push worker) in your `features/<slice>::State`; it is
  `app.slices.<slice>`. Don't add fields to `App`.
- **Styles.** Put CSS in `ui/src/features/<slice>/styles.css`, never in
  `ui/src/styles.css`. Use the existing variables (`--ink-2`, `--panel`,
  `--border` ...).
- **Commands.** Add `teambrew` subcommands as variants of your own
  `crates/cli/src/slices/<slice>.rs` `Cmd`, handled by its `run`.
- **Tables that are not content** (sessions, tokens, notifications, Google
  push state): list them in your slice's `NOT_CONTENT`. The completeness
  test skips exactly `features::not_content_tables()`.
- **The one write path.** Only the service layer writes content tables
  (`tests/one_write_path.rs`). For a slice that is
  `crates/core/src/features/<slice>/service.rs` or
  `features/<slice>/service/`. Write through `service::fields` and
  `W::event`, like `service/task.rs`.

## Shared files, and the rule for touching them

Everything not listed above is shared: among others `crates/core/src/api/*`,
`crates/core/src/features/mod.rs`, `crates/core/src/service/*`,
`crates/core/src/db/migrate.rs`, migrations `0001` to `0003`,
`crates/core/tests/common/`, `log_rules.rs`, `one_write_path.rs`, the
`Cargo.toml` files, `ui/src/App.tsx`, `router.ts`, `store.tsx`, `api.ts`,
`styles.css`, `components/Shell.tsx`, `ProjectHeader.tsx`,
`SettingsPage.tsx`, `ReportsPage.tsx`, `bits.tsx`, `features/slots.tsx`,
`ui/package.json`, `playwright.config.ts`, `README.md` and `docs/M0.md`.

The rule:

1. Prefer your own files. Touch a shared file only when a seam above can't
   do it.
2. Keep the change small and additive: add lines, append fields at the end
   of a struct, type or list, and add match arms. Don't reorder, rename,
   move or reformat existing code, and don't change existing signatures.
3. Name every shared file you touched, and why, in your final summary.
4. Dependencies: one line each, pinned exactly (`=x.y.z` in
   `[workspace.dependencies]`, exact versions in `package.json`), well-known
   crates and packages only. `Cargo.lock` and `ui/package-lock.json` are
   never merged by hand: at merge, take main's and regenerate
   (`cargo build`, `npm install`).
5. Who may do what: a handler whose answer depends on who asks takes
   `CurrentActor`. Workspace and project role checks are the server slice's;
   the other slices call its check once it lands and don't write their own.

Who may change which shared parts:

| Shared part | Who |
|---|---|
| `service/task.rs`: the `assignee_id` and `watchers` checks (membership rules) | team |
| `service/project.rs`: `auto_schedule` | schedule |
| `service/query.rs` shapes and the types in `ui/src/api.ts` | any slice, adding fields at the end |
| `ui/src/store.tsx`: the live stream | team |
| `ui/src/api.ts`: what a 401 does (now: to `/signin` on a server) | server |
| `Shell.tsx`: an Admin link for admins on a server | server |
| `api/guard.rs` and `api/desktop.rs` | moves (first launch, moving); the server puts its own guard in `features/server` |

## Schema

Step 3 (`0003_shared.sql`) holds the shared content schema: `task.assignee_id`,
`task.watchers` (JSON array of user ids), `project.auto_schedule`,
`user.disabled` (an access field, written only by `user_access` events), and
the tables `membership`, `dependency`, `comment`, `holiday` and `baseline`.
Their columns are in `service/fields.rs`, and the completeness test checks
every write to them.

- Fill only your own step file. Its first line stays a comment. Don't add
  steps after 9; a later round does that.
- A step may use only tables from steps 1 to 3 and its own, never another
  slice's.
- `activity_event` only gains nullable columns and indexes; never rebuild it.
- New content tables follow section 4: UUIDv7 `id`, `workspace_id`,
  `created_at` and `updated_at` with the trigger, `deleted_at`, and no CHECK
  on enum-like columns. Add their columns to `fields.rs` and
  `CONTENT_TABLES`; those lines are shared, so append only.
- Put every defaulted column in the row you insert (as `labels: []` and
  `watchers: []` are in `task::create`), or the completeness test fails:
  the event must describe every value the row gets.
- Events for `membership`, `dependency`, `comment` and `baseline` carry a
  `project_id` (`W::event` panics otherwise); `dependency` uses the
  successor's project.
- Use fresh data folders (`mktemp -d`, or the scratch area) for every run.
  A database this build upgraded to schema 9 fails the schema check once a
  slice fills its step. Never use `~/.local/share/teambrew` or
  `~/.config/Teambrew`.
- Don't write the schema-9 fixture (`tests/fixtures/`) until all six slices
  are merged.

## Contracts between slices

Each contract below has a stub in place now, so callers can build against
it before the owner fills it in. The owner keeps the signature and may
change only the body. Adding fields to a returned struct is fine.

| Owner | Contract | Used by |
|---|---|---|
| team | `POST /api/events/{event_id}/revert` with `{"batch": bool, "confirm": bool}`, answering a `RevertOutcome`: `{"reverted": bool, "conflicts": [...]}`. With `confirm: false` and any conflict, nothing is written. In Rust: `features::team::revert(w, event_id, batch, confirm) -> Result<RevertOutcome>` | ai (`revert_batch`), the audit page |
| schedule | `features::schedule::push_from(w, task_id) -> Result<Vec<String>>`, the push engine. Call it inside the same command after a task's planned dates change: when the project has `auto_schedule` on, it moves the successors along their dependencies, logging each in the same batch, and returns the ids it moved | team (Board and List date edits), calendar (CSV import), ai (tools) |
| moves | `features::moves::import_desktop(lock, bundle) -> Result<ImportReport>`: imports a desktop workspace into the empty workspace in the locked data folder | server (setup Step 1) |
| server | `features::server::markdown::to_safe_html(src) -> String`: safe markdown, never script, raw HTML or other link schemes | team (comments, notifications), calendar (feed descriptions), ai |
| server | `features::server::auth::actor_from_parts(app, parts)`: who a server request acts as | `CurrentActor` |

## Verify before you hand in

```bash
export CARGO_BUILD_JOBS=6
cargo test --workspace
cargo clippy --workspace --all-targets          # no warnings
cd ui && npx tsc --noEmit && npm run build && cd ..
cargo build -p teambrew                          # embeds the new ui/dist
cd ui && TEAMBREW_E2E_PORT=<your port> npx playwright test --project=chromium
```

The M0 spec (`e2e/m0.spec.ts`) must keep passing.

## Commits

Plain commit messages under the configured git user. No `Co-Authored-By`
trailers and no AI or tool attribution in commits, code, comments or docs.
Don't push, and don't use `git cherry-pick -x`.
