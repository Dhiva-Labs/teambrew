---
title: Roles and permissions
summary: Who can see and change what: workspace roles, project roles, leads, managers and reviewers.
group: Team
keywords: role, permission, owner, admin, member, guest, lead, editor, commenter, viewer, manager, reviewer, access, who can, rights, visibility, can see, restrict, scope
---
## On your own computer

When the workspace is kept on this computer only, you're its owner and the only person who opens it, so the rules below never stop you. People you add are "people without sign-in". The roles and rules you record are kept, shown, and start to count once the workspace moves to a team server.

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
| **Lead** | Runs the project: sets its members, assigns and reassigns work, shifts the plan and takes baselines. Owners and admins lead every project. |
| **Editor** | Adds and changes tasks. A member with no project role is an editor. |
| **Commenter** | Reads and comments. |
| **Viewer** | Reads only. |

Set them in the project's Settings, under **Members**: **Add member**, pick the role, and see who leads. Only the lead (or an admin) changes members. The project header and [Portfolio](/portfolio) show the lead Members shows: make someone lead there and the header names them; when they stop leading, the header follows. A project can have more than one lead; the header names the first.

The server checks these on every request, not just in the page. Claude's tokens are never more than their person: a viewer's token only reads. See [Connecting Claude](help:connecting-claude).

## Who may do what

A few actions are narrower than "editor in the project". The **Who may do what** table on the [People](/people) page shows each one and who may do it; owners and admins can change it. The defaults:

| Action | Who, by default |
|---|---|
| Assign or reassign someone else's task | Project leads and admins |
| Move a task to another project | The lead of both projects, and admins |
| Shift a whole project, or take or delete baselines | Project leads and admins |
| See Workload and Reports for everyone | Leads (their projects), managers (their people) and admins |
| Export or import projects, and the full JSON export | Admins |
| Delete a project | Admins |

The owner may always do everything. Anyone who can edit a task may still take an unassigned task or let go of their own. Undoing a change with **Revert** follows the same rules.

Every refusal says why in plain words, like "Only the project lead can assign or reassign other people's tasks."

## Ask the lead

When you're refused a reassignment, the task page and the team calendar offer **Ask the lead**. The lead gets a notification that opens [My team](/my-team), where **Requests** lists it with one-click approve or decline. The change is then made as the lead, and the task's History shows who asked and who decided.

## Managers and My team

Set who someone **Reports to** on the [People](/people) page. Their manager then sees them on [My team](/my-team): open, overdue, due-soon and blocked counts, planned hours against capacity, and **Due soon and overdue** with **Nudge**, which sends them an in-app reminder. A lead sees the people working in the projects they lead.

**Team calendar** (a tab on My team) shows the month's tasks coloured by person, with holidays shaded. Drag a task to another day to move its dates (or press [[Alt+Left]] and [[Alt+Right]]). Drop a task on a person to assign it. Pick one person to see their week and load.

## What Reports and Workload show you

On a team server, [Reports](/reports) and [Workload](/workload) show owners and admins everything. By default a lead sees the projects they lead, a manager sees the tasks of the people who report to them, and everyone sees their own tasks. Someone who neither leads a project nor manages anyone can't open these pages, unless the workspace gives them to editors. Reports you save to Google Drive, and what Claude reports for you, count only what you may see.

## What they can see

Owners and admins can give each lead or manager their own **What they can see**, so two leads can see the same, or one can see less. It's offered when you make someone a lead (under **Members**) or give someone a report (**Reports to** on [People](/people)), and you can change it any time with **What … can see** on People, or under **Manage** in Admin. Pick one:

| Choice | Reports, Workload and the audit log show |
|---|---|
| **Workspace default** | What **See Workload and Reports for everyone** gives them (above) |
| **Their own work only** | Their own tasks and changes |
| **Projects they lead** | The projects they lead, and their own work |
| **People who report to them** | The tasks of the people who report to them (and their reports' reports), and their own |
| **Both projects they lead and people who report to them** | Both; suggested for someone who leads and manages |
| **Whole workspace** | Everything, as an admin sees it |

Then turn each place on or off: **Reports & charts**, **Workload**, **Audit log** and **Exports**. Where a switch is off they see only their own work there; with **Exports** off they can't download reports, the log or tasks CSV, or save reports to Google Drive. Claude, working for them, sees the same. Their profile shows it as **Can see: …**.

Only owners and admins change it, so nobody widens their own. Owners and admins always see the whole workspace, and guests only the projects they are in. Every change is in the log with what it was before.

## Reviewers

Give a task a **Reviewer** on the task page. **Ready for review** asks them; the reviewer or the lead then chooses **Approve** or **Ask for changes**. Turn on **Require review** under **Members** in a project's Settings and its tasks count as done only once approved.
