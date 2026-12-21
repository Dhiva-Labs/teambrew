---
title: Privacy and security
summary: Where your data is, what leaves your computer, and how Teambrew keeps sign-ins and tokens safe.
group: Your data
keywords: privacy, security, data, encryption, password, token, google, telemetry, tracking, who can see, secure, two-factor, update
---
## Your data stays with you

- On your own computer, the workspace is a file in your data folder, readable only by you. The app listens only on this computer's own address, and nothing leaves it unless you share it, move it, or connect Google or Claude.
- On a team server, the data is on that server, run by you or your organisation. Dhiva Labs never receives it.
- No telemetry: Teambrew sends nothing about you or your install. The only connection it makes by itself is the update check (below).
- The workspace file isn't encrypted on disk. Use your computer's full-disk encryption to protect a lost laptop.

## What can leave, and only when you choose

| You turn on | What's sent |
|---|---|
| Google Calendar | Each task's key, title, dates, project, status, assignee and deadline. Never descriptions, comments or emails. |
| Google Drive | The reports you save, and (if an admin turns it on) encrypted backups. |
| Connect Claude | What Claude asks for through your token, and nothing beyond what that token's person may see. |
| Calendar feeds | Task dates and titles, to anyone holding the subscribe link. |
| The daily update check (servers and the downloaded package) | One request for a small signed file that names the latest version. Nothing about your install is sent. Turn it off with `teambrew update-check --off`. |

## Sign-in and tokens

- Passwords are stored only as strong one-way hashes (Argon2id), and sign-in is rate limited. Two-factor sign-in is available for everyone, and owners and admins are reminded to turn it on.
- API tokens and calendar links are shown once and stored only as hashes. Revoke them at any time; anything using them stops at once.
- **Connect Claude** writes each Claude app's own token into that app's settings file (readable only by you, mode 0600 on Linux and macOS), because the app needs it to start Teambrew. It's never logged. **Disconnect** removes it and revokes it.
- Disabling a person ends their sessions at once, revokes their tokens and calendar links, and disconnects their Google link.
- Google's tokens are kept encrypted on your computer or your server.

## Everything is on the record

Every change is in an append-only log, with who made it and the old and new values. Changes made by Claude carry the **AI** badge. See [History, Audit and undo](help:history-and-undo).

## Updates are signed

Releases are signed, and the update check checks the signature of the file it downloads before it tells you about a new version. A release that fixes a security problem is flagged as such.

> **Tip:** On a team server, turn on two-factor sign-in for every admin, and copy the backups off the server.
