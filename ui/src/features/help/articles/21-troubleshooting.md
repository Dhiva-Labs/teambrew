---
title: Troubleshooting
summary: What to do when you can't reach your team, Google says it's not connected, or you need to restore.
group: Reference
keywords: problem, error, fix, claude, connect claude, mcp, can't reach, offline, google, reconnect, not connected, restore, doctor, broken, help, stuck, newer, locked
---
## "Can't reach" a team

The sidebar's **Teams** group says **Can't reach** when the team's computer or server doesn't answer.

1. Check your own connection, and that you're on the right network (a team shared from a teammate's computer only answers on its approved networks).
2. For a team shared from a teammate's computer: is it on, awake, and still sharing? They may have pressed **Pause sharing**.
3. If the team moved to a new address, use **Reach at a new address** and paste the new link or address.
4. If you have an offline copy, you can keep reading (and, where allowed, editing) it. Changes are sent when the team is back.

## Claude doesn't see Teambrew

| You see | What to do |
|---|---|
| **Done**, but Claude has no Teambrew | Restart the app: quit and reopen Claude Desktop, reload the VS Code window, or start a new Claude Code session. Claude Code's `/mcp` lists `teambrew`. |
| **No Claude apps found** | Install Claude Desktop, Claude Code or VS Code, open it once, then press **Check again**. Claude Code is found on your PATH and where its installers put it (`~/.local/bin`, `~/.claude/local`, `~/.npm-global/bin`, nvm, `/usr/local/bin`); elsewhere, Teambrew still sets it up through `~/.claude.json` once you've run `claude` once. |
| **Needs your OK** | The app already has a `teambrew` server Teambrew didn't add (an older setup by hand, perhaps). **Replace it**, or keep yours. |
| **Can't change it**, or **couldn't save** | Open **Details** for the reason. A settings file with a mistake in it, or one that's a link, is left alone: fix it, or add the entry by hand from **Other ways to connect**. The snap version may not be allowed to write these files: use the `.deb`, or the commands. |
| **Needs reconnecting** | Its access was revoked, or Teambrew moved. Press **Reconnect**. |
| A team says **Sign in to … first** | Teambrew makes each app's key on the team with your sign-in there. Open the team, sign in, then **Connect again**; or **Paste a key instead**. |
| A team says it can't be reached | Claude reads your offline copy until the team is back, and can't change anything meanwhile. |

To undo everything by hand, remove the `teambrew` entries from the files listed in [Connect Claude](help:connecting-claude), delete `~/.claude/skills/teambrew-*`, and revoke the tokens under **Advanced**. The `.teambrew-backup` next to each file is that file as it was before Teambrew first changed it.

## Google says "not connected" or shows Reconnect Google

**Reconnect Google** shows when Google refused Teambrew's access. That happens when you removed it in your Google account, it went unused for six months, or a Google Workspace admin blocked it. Press **Reconnect Google**: the same calendar is kept and brought up to date.

| You see | What to do |
|---|---|
| "Google Calendar access was not allowed on Google's page" | The box for Teambrew's own calendars was unticked. Connect again and leave it ticked. |
| "Your workspace allows only Google accounts at …" | Your admin set a domain. Use an account in that domain. |
| `admin_policy_enforced` | A Google Workspace admin blocked the app. They can allow it in the Google Admin console (Security → API controls). |
| **Make the calendar again** | The whole calendar was deleted in Google. Press it to make a new one. |
| "Another copy of this workspace now updates this calendar" | A restored or moved copy took over the calendar. Use that copy, or reconnect here. |

## Restoring after a mistake

- **One change or a few:** undo them from History or [Audit](/audit) with **Revert** or **Revert batch**. See [History, Audit and undo](help:history-and-undo).
- **A deleted project:** restore it from **Deleted projects** in the sidebar.
- **Everything:** restore a backup. See [Backups and restore](help:backups-and-restore).

## The app says the workspace is from a newer Teambrew

The workspace was opened by a newer version. Update Teambrew to that version or later. Your data isn't changed.

## The workspace is read-only

A workspace that moved to a server, or an offline copy, is locked here so two copies never drift apart. [Settings → Where it lives](/settings/where) says why, and offers **Unlock and keep editing here…** where that's safe.

## Claude says it can't reach the workspace

- "Teambrew was updated: restart Claude": restart your Claude app so it starts the new version.
- "Open the Teambrew app once to finish its upgrade": open Teambrew, then try again.
- "This workspace moved to …": reconnect Claude to the new address from [Settings → Claude](/settings/claude).
- A revoked or expired token stops at once. Make a new one.

## Check the install

Run `teambrew doctor` in a terminal. It checks the data folder, the disk, the database, the log and the backups, and says what's wrong in plain words.
