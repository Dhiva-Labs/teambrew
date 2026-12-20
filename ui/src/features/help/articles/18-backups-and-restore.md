---
title: Backups and restore
summary: When Crewline backs up, how to keep a copy somewhere safe, and how to restore one.
group: Your data
keywords: backup, restore, copy, recover, lost, undo upgrade, snapshot, drive backup, archive, disaster, restic, rclone
---
## Backups are automatic

| Where the workspace lives | When it's backed up | How many are kept |
|---|---|---|
| This computer | Once a day, at the first launch of the day | 14 |
| A team server | Every night (03:00 UTC by default) | 14 |
| Shared on your network | When sharing starts, each launch, every 24 hours, and when you stop sharing | 14 daily plus 5 |

Each backup is a checked copy of the database in one archive, in the `backups` folder inside the data folder. [Settings → Backups & data](/settings/backups) shows where that is. To take one now, run `crewline backup`.

## Keep a copy somewhere else

A copy on the same disk isn't a real backup: if the disk fails, both go. Pick one:

- Include the `backups` folder in whatever backs up your home folder.
- Turn on **Also keep backups in Google Drive** (encrypted). See [Google Calendar and Drive](help:google-calendar-and-drive).
- When sharing on your network, set an **off-machine folder** on a USB drive or NAS.
- On a server, copy `/data/backups` off it every day, for example with restic or rclone.

## Restore

On this computer, open [Settings → Where it lives](/settings/where) and choose **Replace…** under **Replace with a backup or a new workspace**. Pick one of this computer's backups, or **A file from another computer** (a backup `.tar` or a workspace file). For a backup in Google Drive, use **Restore from Drive** in [Settings → Backups & data](/settings/backups).

- Crewline checks the file first: that it's a real Crewline backup, not damaged, and not from a newer version.
- It tells you what you lose: "This backup is from <time>. Changes after it are lost", with the number of changes.
- The current workspace is kept as a snapshot first, so a restore can itself be undone.

On a server, stop Crewline, then run `crewline restore <backup file>`. With Docker: `docker compose stop crewline`, then `docker compose run --rm crewline restore /data/backups/<file>.tar`, then `docker compose start crewline`.

> **Careful:** A server backup holds secrets (like the email password). Keep copies as private as the server itself.

## Undo an upgrade

Before each upgrade Crewline keeps a snapshot. If something's wrong after updating, `crewline restore --pre-upgrade` puts the workspace back as it was.

> **Tip:** Try a restore once, on another computer or a spare folder. A backup you've never restored is a hope, not a backup.
