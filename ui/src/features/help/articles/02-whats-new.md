---
title: What's new in this version
summary: What arrived in this version of Teambrew, and what's still to come.
group: Basics
keywords: release, changes, new, version, update, changelog, roadmap
---
You're running Teambrew {{version}}, a pre-release of 1.0. Your data carries into later versions through the normal upgrades.

## New in 0.3.0-pre.4

- **Connect Claude in one click.** [Settings → Claude](/settings/claude) now has one **Connect Claude** button. It finds the Claude apps on this computer (Claude Desktop, Claude Code with its VS Code and JetBrains extensions, and chat in VS Code, VS Code Insiders or VSCodium) and sets up each one with its own access. Claude Code also gets five ready-made skills. **Disconnect** on any app's card undoes it. See [Connect Claude](help:connecting-claude).
- **Teams connect too, with no key to paste.** Teams you've joined connect with the same button, using the sign-in you already have. If a team needs you to sign in again, its card turns amber and offers to open the team.
- **Skills stay up to date.** After an update, Teambrew refreshes Claude Code's skills on its own.
- **From a terminal.** `teambrew connect claude` does the same setup without the app.
- **Claude on a team server works again** through `teambrew mcp --team`, which had stopped passing requests on.
- **Tidier screens.** The sidebar runs the full height of long pages, and on narrow windows the path at the top no longer overlaps itself.

## New in 0.3.0-pre.3

- **What each lead and manager can see.** Owners and admins choose, per person, whether a lead or manager sees only their own work, the projects they lead, the people who report to them, both, or the whole workspace, and turn Reports & charts, Workload, the audit log and exports on or off for them. Claude, working for them, sees the same. See [Roles and permissions](help:roles-and-permissions).
- **The right lead in the project header.** The header and Portfolio now always name the lead shown under **Members**.
- **The Claude Code plugin** now starts Teambrew through a small launcher it ships with, explains its three settings in plainer words, and points at the Dhiva-Labs/teambrew repository.

## New in this version

- **A new name.** Crewline is now Teambrew. Nothing else changes: the first start moves your workspace, its backups and the window's settings to the new folders (see [Where your workspace lives](help:where-your-workspace-lives)). Team servers you joined ask you to sign in once more, and the command is now `teambrew`.
- **Help centre.** This library, built into the app and available offline. Search it, press [[F1]], or use the **?** button in the top bar for help on the page you're on. A short tip shows once on some screens. Turn tips off in [Settings → Appearance](/settings/appearance).
- **Team servers.** Accounts, sign-in with two-factor, invites, roles, password resets and offboarding. See [Setting up a team server](help:setting-up-a-team-server).
- **Leads and managers.** Job title, team and "Reports to" on each person; a **Members** section in project settings; a **Reviewer** on tasks with a "Require review" switch; **Flag as blocked**; and the **Who may do what** table, so only leads and admins reassign other people's tasks or move tasks between projects. Someone who can't is offered **Ask the lead**. See [Roles and permissions](help:roles-and-permissions).
- **My team.** For leads and managers: each person's open, overdue and blocked work against their capacity, requests waiting for you, **Due soon and overdue** with **Nudge**, and a **Team calendar** where you drag tasks to new days or drop them on a person to assign them.
- **Charts and the year-end report.** Charts at the top of [Reports](/reports), and **What we delivered** for a year, a quarter or any range, with **Present** for meetings. See [Reports and exports](help:reports-and-exports).
- **A clearer Audit page.** An activity timeline, filter chips, an **Undone** filter, saved filters and a **By batch** view. See [History, Audit and undo](help:history-and-undo).
- **Google Calendar both ways.** Move a task's event in Google Calendar and the task's dates change in Teambrew too. See [Google Calendar and Drive](help:google-calendar-and-drive).
- **The Claude Code plugin.** Teambrew's tools plus five ready-made skills for Claude Code. See [Connect Claude](help:connecting-claude).
- **Team work.** People, assignees, watchers, comments with @mentions, notifications, My Work, the Board, filters, live updates, and the Audit page with revert.
- **Scheduling.** The Timeline, dependencies with auto-schedule, baselines and slippage, the Calendar view, Portfolio, Workload, working days and holidays.
- **Calendars and reports.** Calendar feeds (.ics), Google Calendar and Google Drive, the Done report, CSV and JSON export, and CSV import.
- **Claude.** Connect Claude through MCP, with tokens, an **AI** badge on every change it makes, and undo. See [Connect Claude](help:connecting-claude).
- **Sharing on your network, offline copies and moves.** Share a workspace from your computer, keep a copy that works offline, and move a workspace to a server. See [Where your workspace lives](help:where-your-workspace-lives).
- **Project export and merge import.** Move projects between workspaces, with people matched by email.

## Still to come

- {{soon}} Time off for each person on the team calendar. Today it shades the workspace's holidays and non-working days.
- {{soon}} Nudges by email. Today a nudge is an in-app notification.
