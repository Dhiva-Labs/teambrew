---
title: History, Audit and undo
summary: Every change is logged with who, when and the old and new values, and any change can be reverted.
group: Team
keywords: history, audit, log, undo, revert, batch, activity, changes, who changed, export log, ai badge
---
## Every change is logged

Crewline keeps an append-only log of every change: who made it, when, how (the app, the web, the API, Claude through MCP, admin commands or the system), and each field's old and new value. Nothing in it is ever edited or erased.

You can read it in three places:

- **History** on each task page.
- **Activity** on each project.
- **[Audit](/audit)** in the sidebar, for the whole workspace, with filters and **Export CSV** or **Export JSON lines**.

## The Audit page

- The **activity timeline** at the top shows changes per day, by people and by AI, for the last 90 days or the dates you pick. Click a bar (or press [[Enter]] on it) to see only that day.
- Each filter you set shows as a chip; remove a chip to drop that filter, or **Clear filters**.
- **Undone** keeps only the changes that were reverted, and the reverts. The exports follow it too.
- **Save this filter** keeps a filter you use often, under **Choose a saved filter**. Saved filters stay on this computer.
- **By batch** shows one row per batch, with its changes as old → new. **Every event** shows the plain list. **Details and revert** opens a side panel with **Revert event** and **Revert batch**.

## Undo a change

Next to a change, **Revert** puts the old values back. **Revert batch** undoes everything that was done together, for example a Timeline drag that pushed ten tasks, or a CSV import.

- Reverting writes new events. Nothing is erased, so a revert can itself be reverted.
- Revert checks that the values are still the ones the change set. If someone changed them since, it warns you and asks before going on (**Revert anyway**).
- Sign-in and access changes are logged but can't be reverted.
- A revert follows the same rules as the change: for example, undoing someone else's reassignment needs the project's lead.

## Changes made by Claude

Changes made through an AI carry the **AI** badge and the name of the token it used. Undo them the same way. See [Connecting Claude](help:connecting-claude).
