---
title: Roles and permissions
summary: Who can see and change what: workspace roles, project roles, and the lead and manager roles on the way.
group: Team
keywords: role, permission, owner, admin, member, guest, lead, editor, commenter, viewer, manager, reviewer, access, who can, rights
---
## On your own computer

When the workspace is kept on this computer only, you're the only person who opens it, so roles aren't enforced. People you add are "people without sign-in". The roles you record are kept and start to count once the workspace moves to a team server.

## On a team server: workspace roles

Everyone who signs in has one workspace role, set by an owner or admin in [Settings → People & access](/settings/access):

| Role | What they can do |
|---|---|
| **Owner** | Everything, including making admins. There is always at least one. |
| **Admin** | Manages people and the server: invites, roles, resets, backups. Leads every project. |
| **Member** | Sees every project. Edits wherever no other project role is set. |
| **Guest** | Sees only the projects they're given. |

## Project roles

Inside a project, a person can be:

| Role | What they can do |
|---|---|
| **Lead** | Runs the project. Owners and admins lead every project. |
| **Editor** | Adds and changes tasks. A member with no project role is an editor. |
| **Commenter** | Reads and comments. |
| **Viewer** | Reads only. |

The server checks these on every request, not just in the page. Claude's tokens are never more than their person: a viewer's token only reads. See [Connecting Claude](help:connecting-claude).

## Coming soon: leads, managers and reviewers

Planned for a coming version, and not built yet:

- {{soon}} **A Members tab** in project settings, to add people as Lead, Editor, Commenter or Viewer. The project header will show the lead.
- {{soon}} **A Reviewer** on each task (one person) with a "Ready for review" step. With "Require review" on, a task needs the reviewer's approval before it counts as done.
- {{soon}} **Manager (reports to)** on each person. A manager sees their direct reports' work, workload and late tasks on a **My team** page.
- {{soon}} **Lead-only actions.** By default only the project lead and admins can reassign someone else's task, move a task to another project, invite people or share a project's links and calendar feeds, shift a whole project, or take and delete baselines. Exporting and importing whole projects, and deleting projects, stay with admins and the owner. Workspaces can change these defaults.
- {{soon}} **Ask the lead.** When an editor tries a lead-only action, Crewline offers to send the lead a request. The lead approves it in one click, and History shows both people.
- {{soon}} **A team calendar for leads**, with deadlines, time off, drag to assign, a "Due soon / overdue" panel and a one-click Nudge.

Every refusal will say why in plain words, like "Only the project lead can reassign tasks".
