---
title: Where your workspace lives
summary: On this computer, shared on your network, or on a team server, plus offline copies and how to move between them.
group: Your data
keywords: where, local, server, network, lan, share, sharing, offline, copy, move, sync, kept on, host, read-only, lock
---
The status bar's **Kept on** line always says where the workspace is. [Settings → Where it lives](/settings/where) shows the details and the ways to move it.

## The three places

| Where | Who can reach it | Good for |
|---|---|---|
| **This computer** | Only you. Nothing leaves this computer. | Planning on your own. The default. |
| **Shared on your network** | Teammates on the same private network (office or home Wi-Fi), signing in to your computer. | A small team without a server. Your computer has to be on for them. |
| **A team server** | Anyone you invite, from anywhere. | A team. Everyone signs in with their own account. |

## Sharing on your network

From [Settings → Connections](/settings/connections), **Share on my network…** turns this computer into a small host. You become the team owner, with an email and a password of at least 12 characters, and approve the networks it answers on. Then **Invite a teammate** makes an invite link and a QR code.

- Your computer stays awake while sharing. Quitting asks first, so teammates aren't cut off by surprise.
- **Pause sharing** stops answering at once; **Resume sharing** starts again.
- An off-machine backup folder (a USB drive or NAS) keeps copies somewhere else.
- When the team grows, **Move this team to a server** seals this copy and tells teammates the new address. **Make this local only again** turns it back into a one-person workspace.

## Moving to a server

**Move to a server…** writes the workspace into a file the server imports, and locks this copy read-only so the two never drift apart. **Move and keep a synced copy…** uploads straight to the server and keeps a read-only copy here. If a move didn't work, **Unlock and keep editing here…** gets you going again.

## Offline copies

On a team server that allows them, a computer can keep an **offline copy**: you can read it when the server can't be reached, and, where the server allows edits, change it too. Offline changes are sent when you're back. Anything that clashed with someone else's change waits in **Changes to review** for you to decide.

- **Link this computer to the server** sets one up.
- The server's admins choose the policy: off, read-only, or read and edit, and can lock copies after some days without contact.
- A device that's removed from the account wipes its copy.

> **Careful:** Keep the workspace folder out of Dropbox, OneDrive and Syncthing. They can copy the database half-written. Copying the **backups** folder with them is fine.

## The folder on this computer

On Linux the workspace is in `~/.local/share/teambrew`; on Windows, in `%LOCALAPPDATA%\Teambrew`. Its backups are in the `backups` folder inside it.

Teambrew was called Crewline before version 0.3.0-pre.2. The first time Teambrew starts, it moves the old `crewline` folder (and the window's own settings in `~/.config/Crewline`) to the new names. If the old app is still open, Teambrew asks you to close it first. If the new folder is on another disk, the old one is copied and kept, with a note inside saying where your work went.
