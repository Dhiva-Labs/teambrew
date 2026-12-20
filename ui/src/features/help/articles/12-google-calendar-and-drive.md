---
title: Google Calendar and Drive
summary: Put your tasks in a Google calendar, and keep reports and encrypted backups in Google Drive.
group: Connections
keywords: google, calendar, drive, connect, reconnect, disconnect, sync, backup, gmail, workspace admin, consent
---
Both are optional: Crewline works fully without Google. Find them in [Settings → Connections](/settings/connections).

## Google Calendar

Press **Connect Google Calendar**, choose your Google account, and press **Allow** on Google's page. Crewline makes a calendar called "Crewline: <your workspace>" and puts your tasks in it.

- Each task becomes an all-day event on its planned dates, marked free, with no alarms. It holds the task's key, title and dates, and the project, status, assignee and deadline. Never descriptions, comments or email addresses.
- It's one way. Crewline is the source of truth, and edits made in Google are put back at the next check.
- Changes reach Google a few seconds after you save them, while the app is open. A computer that was off catches up when Crewline starts.
- **Check now** compares the whole calendar with Crewline and fixes any differences. It also runs daily.

## Google Drive

Press **Connect Google Drive** (it uses the same Google account). Crewline makes a folder **Crewline – <workspace>** with **Backups** and **Reports** in it.

- **Reports**: save the Done report, the tasks CSV and, for admins, the workspace JSON. **Saved in Google Drive** lists each file with **Open in Drive** and **Copy link**.
- **Backups** (owners and admins): turn on **Also keep backups in Google Drive** to upload each daily backup, encrypted. **Back up to Drive now** sends one at once.

> **Careful:** Drive backups are encrypted with a key kept on this computer. To restore on another computer you need that key: use **Export backup key** and keep the file somewhere safe, away from your Google account. Without it, nobody can read the backup, Dhiva Labs included.

## What Crewline can see in your Google account

Only the calendar and the files it made itself, and your email address so it can say which account is connected. It can't see your other calendars, events or files. Your Google tokens are kept encrypted on your computer or your team's server, never sent to Dhiva Labs.

## Disconnecting

**Disconnect** removes Crewline's events and revokes its access at Google. The calendar itself stays in case you added events of your own; delete it in Google Calendar if you like. Disconnecting Drive keeps the files already in Drive.

If something goes wrong, see [Troubleshooting](help:troubleshooting).
