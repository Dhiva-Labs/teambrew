---
title: Connecting Claude
summary: Let Claude read and plan in your workspace through MCP, with tokens you control and undo for everything it does.
group: Connections
keywords: claude, ai, mcp, token, claude code, claude desktop, connector, oauth, badge, undo, read-only, revoke, assistant
---
Teambrew can be used from Claude: ask it what's overdue, to plan a checklist into tasks, or to shift a project by a week. Claude works through the Model Context Protocol (MCP), with a token you make and can revoke at any time. Set it up in [Settings → Claude](/settings/claude); the screen shows the exact commands for your install.

## On this computer

1. Under **Personal tokens**, choose **New token**. Give it a name ("Claude Code on my laptop"), choose **Read-only** or **Read-write**, optionally limit it to some projects and set an expiry, then **Create token**.
2. Copy the token. It's shown once only. Press **I have copied it**.
3. Follow the steps for your Claude app under **Your Claude on this computer**.

| Claude app | What to do |
|---|---|
| **Claude Code plugin (skills included)** | Run the two commands shown (`claude plugin marketplace add …` and `claude plugin install teambrew@dhiva-labs`). Claude Code then asks for a `stdio` token, the `teambrew` program and your data folder, all shown on the screen. It works once the Dhiva Labs marketplace is public. |
| **Claude Code** | Copy the `claude mcp add …` command shown and run it in a terminal. |
| **Claude Desktop extension** | Download the `.mcpb` file, open it with Claude Desktop, and paste the token when asked. |
| **Claude Desktop (manual config)** | Add the entry shown to `claude_desktop_config.json` and restart Claude Desktop. |

It works with the Teambrew app open or closed.

## On a team server

Claude connects to `https://<your server>/mcp`. In claude.ai or Claude Desktop, go to Settings → Connectors → Add custom connector and paste the **Connector URL** shown. You sign in to Teambrew in the browser and choose whether to **Also let it make changes**. Or use a personal HTTP token with Claude Code. **Connected Claude apps (OAuth)** lists what's connected, with **Disconnect**.

## What to ask

The plugin's five skills, such as `/teambrew:plan-a-project` and `/teambrew:weekly-status-report`, are listed with examples under **How to use Teambrew from Claude** in [Settings → Claude](/settings/claude). Without the plugin, just ask in plain words: "What's overdue in WEB?", "Plan this checklist into tasks with dependencies", or "What did we deliver this quarter?"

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

> **Tip:** Start with a read-only token. Ask Claude "What's overdue in WEB?" or "Summarise this week's work". Make a read-write token when you're happy with it.

> **Careful:** A token is like a password for your workspace. Other programs run by you on this computer could read it from Claude's settings, just as they could read the workspace file itself.
