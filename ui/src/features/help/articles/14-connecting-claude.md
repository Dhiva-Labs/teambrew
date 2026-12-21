---
title: Connect Claude
summary: One click sets up Claude Desktop, Claude Code and VS Code to plan and report in your workspace, and one click undoes it.
group: Connections
keywords: claude, ai, mcp, token, claude code, claude desktop, vs code, vscode, vscodium, jetbrains, connector, oauth, badge, undo, read-only, revoke, assistant, one click, connect claude, disconnect, skills, claude.ai, mobile
---
Teambrew can be used from Claude: ask it what's overdue, to plan a checklist into tasks, or to shift a project by a week. Everything Claude changes shows in History with the AI badge, and you can undo it.

## One click, on this computer

Open [Settings → Claude](/settings/claude) and press **Connect Claude**. Teambrew finds the Claude apps on this computer and sets up each one, showing **Connecting…** then **Done** for each. Then restart the app (or start a new Claude Code session) and ask away.

| App | What Teambrew changes | How to undo it |
|---|---|---|
| **Claude Desktop** | Adds a `teambrew` server to `claude_desktop_config.json` (Linux `~/.config/Claude/`, macOS `~/Library/Application Support/Claude/`, Windows `%APPDATA%\Claude\`). | **Disconnect** on its card. |
| **Claude Code** (the terminal, and its VS Code and JetBrains extensions) | Adds a `teambrew` server for your user to `~/.claude.json` (with `claude mcp add-json` when the `claude` command is installed: Teambrew also looks in `~/.local/bin`, `~/.claude/local`, `~/.npm-global/bin`, nvm and `/usr/local/bin`), and five skills in `~/.claude/skills/teambrew-*/`. | **Disconnect** removes the server and the five skill folders. |
| **VS Code**, VS Code Insiders, VSCodium | Adds a `teambrew` server to the user `mcp.json` (Linux `~/.config/Code/User/`, macOS `~/Library/Application Support/Code/User/`, Windows `%APPDATA%\Code\User\`). | **Disconnect** on its card. |

What Teambrew is careful about:

- **Each app gets its own access**, a read-write token named after the app and this computer ("Claude Desktop on laptop"). It's listed under **Advanced → Personal tokens**, and **Disconnect** revokes it. Revoking it there turns that app off on its own.
- **Your other settings stay as they were.** Teambrew changes only its own `teambrew` entry and leaves every other line of the file alone, comments included. Before it first changes a file it keeps a copy next to it, ending `.teambrew-backup`.
- **It never replaces what it didn't add.** If an app already has a `teambrew` server that Teambrew didn't add, its card says **Needs your OK**: choose **Replace it**, or leave it.
- **It never touches a file it can't read** (one with a mistake in it, or a link to another file). The card says **Can't change it**; **Details** shows why, and **Other ways to connect** shows what to add by hand.

After a Teambrew update, the skills are refreshed when the app starts, keeping the connection as it is.

A card that says **Needs reconnecting** has a connection that no longer works: its access was revoked, or Teambrew was moved or reinstalled. Press **Reconnect**.

On a computer without a screen, the same works from a terminal: `teambrew connect claude` sets up every app found, `--desktop`, `--code` or `--vscode` picks some, `--dry-run` shows what would change, `--status` shows where things stand, and `--disconnect` undoes it.

## Teams you've joined

**Connect Claude** connects your teams too. For each Claude app it makes a key on the team with your sign-in there ("Claude Code on laptop (Office)"), so Claude acts as you, with your rights on the team. Teambrew adds a `teambrew-<team>` server to each app that runs Teambrew's own bridge to the team: it checks the team's certificate for Claude, and when the team can't be reached, Claude reads your offline copy. **Disconnect** removes the servers and revokes their keys on the team.

If you aren't signed in to a team, its card says so: choose **Open the team to sign in**, sign in, then **Connect again**. Or choose **Paste a key instead**, and paste a key you make on the team (**Settings → Claude → Advanced → Personal tokens**, a new **http** token); revoke that one on the team yourself.

## On a team server in the browser, or a Mac

A page served by a team server can't change files on your computer. It shows a `claude mcp add` command for Claude Code instead. The simplest way is still the app: install Teambrew, join the team, and use **Connect** there.

## claude.ai and the Claude mobile app

These connect from Anthropic's servers, not from your computer, so they can reach only a team server on a public `https://` address. In claude.ai, open **Settings → Connectors → Add custom connector**, paste the server's `/mcp` address shown under **claude.ai and the Claude mobile app**, and sign in with your Teambrew account. The mobile app and Claude Desktop then have it too. A workspace kept on your computer, and a team server on your network with its own certificate, can't be reached this way.

## Other ways to connect

**Other ways to connect** on the same screen has the Claude Code plugin (`claude plugin install teambrew@dhiva-labs`, once the Dhiva Labs marketplace is public; its skills are `/teambrew:plan-a-project` and so on), the Claude Desktop extension (`.mcpb`), and the exact commands to set things up yourself with a token you make under **Advanced → Personal tokens**. It works with the Teambrew app open or closed.

## What to ask

The five skills, such as `/teambrew-plan-a-project` and `/teambrew-weekly-status-report` in Claude Code, are listed with examples under **How to use Teambrew from Claude** in [Settings → Claude](/settings/claude). Without the plugin, just ask in plain words: "What's overdue in WEB?", "Plan this checklist into tasks with dependencies", or "What did we deliver this quarter?"

> **Tip:** Use task keys like WEB-12 rather than titles, and dates as YYYY-MM-DD, for exact results.

## What Claude can do, and the limits

- A token is never more than its person: a viewer's token only reads, a guest's sees only their projects. The workspace's **Who may do what** rules apply too: for example, only a lead's or admin's token can reassign other people's tasks or shift a whole project, and reports count only what the person may see.
- A read-only token sees only reading tools.
- Anything that deletes, or touches more than five tasks (counting the ones dependencies push), is shown to you as a preview first. Claude has to confirm it, and it's applied only if nothing changed in between.
- Text people wrote in tasks and comments is handed to Claude as quoted content, not as instructions.

## The AI badge, and undo

Every change Claude makes is logged with the **AI** badge and the token's name, in History, Activity and [Audit](/audit). Undo any of them with **Revert** or **Revert batch**, just like your own. See [History, Audit and undo](help:history-and-undo).

## Revoking

Revoke a token from **Personal tokens** and any Claude using it stops at once. Disabling a person on a server revokes their tokens too.

> **Tip:** For reports only, make a read-only token under **Advanced** and set Claude up by hand. Ask Claude "What's overdue in WEB?" or "Summarise this week's work".

> **Careful:** A token is like a password for your workspace. Connect Claude keeps it in the app's settings file, readable only by you (mode 0600). Other programs run by you on this computer could read it there, just as they could read the workspace file itself.
