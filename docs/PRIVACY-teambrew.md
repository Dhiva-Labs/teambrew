# Teambrew (paste into dhivalabs.com/privacy)

Teambrew is a project planner from Dhiva Labs. It runs on your own computer,
or on a team server that you or your organisation runs. This section covers
what Teambrew does with your Google data when you connect Google Calendar or
Google Drive. Both are optional. Teambrew works fully without them.

## What Google data Teambrew can see

When you connect Google, Teambrew asks for these permissions and nothing
broader:

- **Google Calendar, only calendars Teambrew creates**
  (`calendar.app.created`). Teambrew makes one calendar named
  "Teambrew: <your workspace>" and can see only that calendar and the events
  in it. It cannot see or change your other calendars or events.
- **Google Drive, only files Teambrew creates** (`drive.file`). Teambrew can
  see only the files and folders it created in your Drive. It cannot see or
  change any of your other files. This is asked for only if you turn on
  Drive.
- **Your Google email address** (`openid`, `email`), so Teambrew can show
  which account is connected and, if your workspace admin set one, check that
  it belongs to your organisation's domain.

## What Teambrew does with it

- **Calendar:** it adds your tasks' dates to the Teambrew calendar and keeps
  them up to date. Each event holds the task's key, title and dates, and the
  project, status, assignee and deadline. Task descriptions, comments and
  email addresses are never sent.
- **Drive:** it saves what you choose to save there (reports and exports),
  and, if an owner or admin turns it on, the workspace's backups. Backups are
  encrypted before they leave your computer or server.

Teambrew uses Google data only to provide these features to you.

## Where your Google tokens are kept

The access tokens Google gives Teambrew are stored only on your own computer,
or on your own team server if you use one. They are encrypted there. Dhiva
Labs never receives or stores them.

A team server that has no Google client of its own can connect through Dhiva
Labs' sign-in relay at auth.dhivalabs.com. The relay passes the sign-in and
token requests on to Google and keeps nothing: no database, no logs of codes
or tokens.

## What Teambrew never does

- It does not sell your Google data or share it with anyone.
- It does not use your Google data for advertising.
- It does not use your Google data to train AI or machine-learning models.
- It does not let people at Dhiva Labs read your Google data. Your data does
  not reach Dhiva Labs at all.

Teambrew's use and transfer to any other app of information received from
Google APIs will adhere to the
[Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy),
including the Limited Use requirements.

## How to disconnect

- In Teambrew, open **Settings → Connections** and press **Disconnect**.
  Teambrew removes its calendar events, cancels its access at Google, and
  deletes its stored tokens.
- Or remove Teambrew's access at any time at
  <https://myaccount.google.com/permissions>.

## Deleting your data

Disconnecting deletes Teambrew's stored Google tokens and removes the events
it added. The "Teambrew: <workspace>" calendar and any files Teambrew saved
to Drive stay in your Google account, because they are yours. Delete them in
Google Calendar or Google Drive whenever you like. Deleting Teambrew's data
folder (or the team server's) deletes everything Teambrew kept, tokens
included.

## Contact

Questions about privacy in Teambrew: dhivakar1010@gmail.com.
