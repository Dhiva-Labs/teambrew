# Plan: charts in Reports and Audit, and team roles (who manages, who does, who watches)

Owner feedback (2026-12-20), from testing the 0.2 preview:
- "The Audit page and the Reports page could be better. Always show some charts."
- "In People we can't say who is handling this: developer, manager, who assigns, who monitors. Not everyone should be able to share or move everything; only the lead and the manager should."

Branch for the build: start from `feat/onecl-calendar` (or from `main` once that branch is merged).

## What exists today

| Piece | State |
|---|---|
| Workspace roles: owner, admin, member, guest | Built. Enforced on a **team server** (`crates/core/src/features/server/roles.rs`, `require_workspace`, `require_project`). Set in Settings → People & access (`ui/src/features/server/Admin.tsx`). |
| Project roles: lead, editor, commenter, viewer | Built in the schema (`membership` table, step 3) and enforced on a server. The UI to set them per project is minimal. |
| Desktop (one person) | Everyone in People is a "person without sign-in". Roles aren't enforced, because only the owner uses the app. |
| Job title, team, manager (reports-to) | **Missing.** |
| Responsibility on a task (who does it, who reviews or approves, who watches) | Partly built: assignee and watchers exist. **Missing:** reviewer/approver and a project "manager". |
| Who may share, move or reassign across projects | **Missing** as separate permissions. Today any editor can move a task and any member can make an invite link. |

## Part A: team roles and responsibilities

1. **Profile fields per person:** job title (free text with suggestions: Developer, Designer, QA, Product manager, Engineering manager, Lead), team or department, and manager (reports-to, a person). Store them on `user` as public fields, written through `user` events. Show them in People, the profile page, avatar hovers, assignee pickers and Workload.
2. **Project roles in the UI:** a **Members** tab in project settings to add people with Lead, Editor, Commenter or Viewer. Lead is the project manager. The project header shows the lead. On a server these are enforced (already). On the desktop they're recorded and shown, and enforced once the workspace moves to a server or is shared.
3. **Task responsibility:** add **Reviewer** (optional; one person) next to Assignee, with a "Ready for review" step. A task in a done-category status needs the reviewer's approval when the project turns on "Require review". Watchers stay as they are. Everything is logged.
4. **Permissions for sensitive actions** (new rows in `roles.rs`, configurable per workspace, with these defaults):

   | Action | Default allowed |
   |---|---|
   | Assign or reassign someone else's task | Project lead, admins, owner. Editors may assign to themselves. |
   | Move a task to another project | Lead of both projects, admins |
   | Invite people, share links, calendar feeds of a project | Lead, admins |
   | Export or import projects, full JSON export | Admins, owner |
   | Shift a whole project, or take or delete baselines | Lead, admins |
   | Delete a project | Owner, admins |
   | See Workload and Reports for everyone | Leads (their projects), managers (their reports), admins |

   Each refusal is a clear message ("Only the project lead can reassign tasks"). The walk-all-routes test covers every new rule.
5. **Manager view:** a manager sees their direct reports' My Work, workload and late tasks (a "My team" page). Reports can filter by manager or team.
6. **Requests instead of refusals:** when an editor tries a lead-only action, offer "Ask the lead". This makes a notification with the proposed change, and the lead approves it in one click. It runs as the lead's command, and History shows both people.
7. **Migration:** the next free schema step (after 16, and any step the onboarding branch takes) for the new user fields, `task.reviewer_id`, the project "require review" flag and the workspace permission settings. Update the schema fixture and the upgrade tests.

## Part B: charts in Reports and a better Audit

Use one small chart library that's well maintained, tree-shakeable, accessible and themeable with the existing CSS variables (for example uPlot or a light SVG approach). Light and dark, keyboard-focusable points, and a table view under each chart for screen readers.

**Reports**, with charts always visible at the top, then the existing tables:
- **Throughput:** tasks finished per week (bars), with the on-time share as a line.
- **On time vs late:** a donut for the chosen period, plus an average-days-late figure.
- **Burn-down / burn-up per project:** remaining against completed tasks, or estimate hours, over time, with the baseline as a dashed line.
- **Workload by person:** stacked bars of planned hours per week against capacity; over-allocation in the warning colour.
- **Slippage:** per project, planned against baseline against actual finish (a dumbbell or bullet chart).
- Filters across all charts: period, project, person, team and manager (from Part A).
- "Save to Google Drive" and the CSV and print exports include the charts (as SVG in the HTML report).

**Audit:**
- An activity timeline (events per day as bars) above the list, clickable to filter that day.
- Filter chips: person, project, type, "AI changes", "Undone".
- Grouped rows: one row per batch, with the field changes as old → new chips, and expand for the details.
- A side panel for an event, with the Revert and "Revert batch" buttons and the later-change warning.
- Saved filters and an export of the current filter (CSV or JSON lines).

## Tests and checks

- Rust: each new permission rule (allowed and refused, per role), reviewer approval, manager visibility, the request/approve flow, migrations from the schema-16 fixture.
- Playwright: Members tab, reassign refused for an editor with "Ask the lead", the approval landing, the charts rendering with data and the empty state, and the Audit timeline filter.
- Screenshots of Reports and Audit, light and dark, at 1440×900 and 1024×720.
- `cargo test --workspace`, clippy with no warnings, `ui` tsc and build, the Playwright suite in Chromium and Firefox.

## Rules

Plain commits as dhivadhiva with no AI attribution. Every write goes through `Service::command` with old and new values logged. Don't touch the owner's installed app or data. No sudo. Push only to the private `Dhiva-Labs/crewline` repo, and only when the owner asks.
