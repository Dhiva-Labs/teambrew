# Google Calendar: setting it up, and the live run

Crewline can keep your tasks in a calendar it makes in your Google account
(plan, D23 and section 8). It is one way: Crewline is the truth, and changes
made in Google never come back. This page has the exact steps for a real
Google account. Everything here was built and tested against a fake Google
(`crates/core/tests/calendar_google_fake.rs`, and the Google test in
`ui/e2e/calendar.spec.ts`). **It has not been run against real Google yet.**
That needs your Google account, so it is in "Your steps" below.

## What Crewline asks Google for, and what leaves

- Scopes: `https://www.googleapis.com/auth/calendar.app.created`, `openid`
  and `email`. The first lets Crewline see and change only calendars it made
  itself, never your other calendars or events. The email is only shown as
  "Connected as <address>" and used for the admin's domain check.
- What goes into the calendar is section 8's event rule: for each task, its
  key and title, its dates, and in the event's description the project, status,
  assignee and deadline. Never descriptions, comments, emails or history.
- Events are all-day, end on the planned end, are marked free (they never block
  meeting slots) and have no alarms. Each one carries a private tag
  (`crewline_task`, `crewline_instance`), so Crewline touches only its own
  events. Events you add to that calendar yourself stay.
- Refresh tokens are encrypted (XChaCha20-Poly1305) with a key in
  `calendar-secrets.json` in the data folder (mode 600), next to the client
  secret. They are never in the activity log, a JSON export or a URL. The key
  sits beside the database, so a copy of the whole data folder holds usable
  tokens, limited to Crewline's own calendars (section 10). `crewline backup`
  archives don't carry `calendar-secrets.json` yet, so a backup restored on
  another computer shows **Reconnect Google** until each person reconnects.

## One-click connect: the client that comes with Crewline

A release build can carry Dhiva Labs' own **Desktop app** OAuth client, so a
person on just this computer presses **Connect Google Calendar** and nothing
else: no Google Cloud project of their own. Crewline looks for that bundled
client in this order, and uses the first it finds:

1. The environment of the running program: `CREWLINE_GOOGLE_CLIENT_ID` and
   `CREWLINE_GOOGLE_CLIENT_SECRET` (the desktop app passes its environment on
   to `crewline`; empty values are dropped).
2. `google-client.json`, the JSON file exactly as Google lets you download it
   (`{"installed": {"client_id": ..., "client_secret": ...}}`), beside the
   `crewline` binary (the desktop package puts it there) or in the data folder.
3. The values compiled into the build: `CREWLINE_GOOGLE_CLIENT_ID` and
   `CREWLINE_GOOGLE_CLIENT_SECRET` set while `cargo build` runs.

An install's own saved client (the setup below) always wins over the bundled
one. `GET /api/calendar/google` answers `"bundled": true` for a bundled client
and never its secret; the panel says "came with Crewline". A bundled client is
only ever a Desktop app client: a team server always sets up its own Web
application client. While anyone is connected through the bundled client,
saving an own client with another ID is refused, as for any client change.

The secret of a Desktop app client is not a real secret (Google treats
desktop apps as public clients, and PKCE protects the code), so shipping it
inside the package is how Google expects installed apps to work.

### The owner's steps: Dhiva Labs' Desktop app client

Done once, by the owner of the Dhiva Labs Google Cloud organisation or
account. Until then a build has no bundled client and shows the setup below.

1. Create a project, for example "Crewline":
   <https://console.cloud.google.com/projectcreate>.
2. Turn on both APIs for it:
   - Google Calendar API:
     <https://console.cloud.google.com/apis/library/calendar-json.googleapis.com>
   - Google Drive API:
     <https://console.cloud.google.com/apis/library/drive.googleapis.com>
3. **Branding** (<https://console.cloud.google.com/auth/branding>): app name
   **Crewline**, the support email, the logo (120 x 120), the home page
   <https://dhivalabs.com>, the privacy policy and terms links, and the
   authorised domain `dhivalabs.com` (verified in Search Console under the same
   account).
4. **Audience** (<https://console.cloud.google.com/auth/audience>):
   **External**, then **Publish app** (status **In production**). Never leave
   it in **Testing**: Google ends test connections after 7 days and allows only
   the listed test users.
5. **Data Access** (<https://console.cloud.google.com/auth/scopes>): add
   exactly these scopes and nothing broader:
   - `https://www.googleapis.com/auth/calendar.app.created`
   - `https://www.googleapis.com/auth/drive.file`
   - `openid`
   - `https://www.googleapis.com/auth/userinfo.email`
6. **Clients** (<https://console.cloud.google.com/auth/clients>): **Create
   client**, type **Desktop app**, name "Crewline desktop". Download the JSON at
   once (the secret is shown only then). A Desktop app client needs no
   redirect address: Google allows any `http://127.0.0.1:<port>` loopback.
7. **Brand verification and the unverified-app cap.** `drive.file` is a
   non-sensitive scope; `calendar.app.created` is listed by Google as
   sensitive at the time of writing (check the category Data Access shows).
   Until Google verifies the app, every person sees the "Google hasn't
   verified this app" screen (Advanced → Go to Crewline), and the project
   takes at most **100 new users** over its lifetime. Submit for verification
   from **Verification centre**
   (<https://console.cloud.google.com/auth/verification>): brand verification
   (domain ownership, logo, links) usually takes a few business days; the
   sensitive scope review asks for a short video showing the consent screen
   and how Crewline uses its own calendar. No security assessment is needed
   (that is only for restricted scopes, which Crewline never asks for).
8. Embed it in the release build (either way, nothing is printed):

   ```bash
   # Compiled in:
   CREWLINE_GOOGLE_CLIENT_ID=1234-abc.apps.googleusercontent.com \
   CREWLINE_GOOGLE_CLIENT_SECRET=GOCSPX-... ./scripts/build-static.sh
   # Or the file beside the binary in the desktop package:
   CREWLINE_GOOGLE_CLIENT_JSON=~/Downloads/client_secret_1234-abc.json ./scripts/build-static.sh
   (cd desktop && npm run dist)
   ```

   Keep the JSON file out of git (`google-client.json` is in `.gitignore`).
   For a quick try without a rebuild, start the app with the two variables
   set, or drop the file in the data folder as `google-client.json`.

## On just this computer, with your own client ("Only me")

You make one Google client, once, and only your own Google account can use it.
Crewline shows this when the build has no bundled client: drop or pick the
JSON file in the compact zone, **Open Google's setup page** opens the page in
step 1, and **Show me how** unfolds these steps.

1. Sign in to Google Cloud console with the Google account whose calendar you
   want, and open the personal setup page:
   <https://console.cloud.google.com/auth/overview/personal>.
   It makes a project and a **Desktop app** OAuth client in one step. Only the
   Google account that made it can connect: no review, no warning screen, no
   cap. The project can never change audience later.
2. Download the client's JSON file straight away. Google shows the client
   secret only once. (For a Desktop app client the secret is not really
   secret: Google treats desktop apps as public clients.)
3. Turn on the Google Calendar API for that project, if it is not on already:
   <https://console.cloud.google.com/apis/library/calendar-json.googleapis.com>,
   then **Enable**.
4. In Crewline: **Settings → Calendar feeds and Google Calendar**. Under Google
   Calendar, drop the JSON file on the zone (or choose it): it is saved at
   once.
5. Press **Connect Google Calendar**. It sends **My tasks**; to send all tasks
   of some projects instead, open **Options** first. Your normal browser opens Google's page
   (never a Crewline window: Google refuses embedded browsers).
6. On Google's page, pick your account and leave the box for Crewline's own
   calendars ticked. Google then sends the browser to a one-time address on
   `127.0.0.1`, which says "Go back to Crewline and confirm".
7. Back in Crewline, it asks **Connect <your address>?**. Press the button if
   the address is right. If it is the wrong account, press Cancel (Crewline
   revokes the access Google just gave it), switch account in the browser,
   and connect again.

Within a few seconds a calendar named **Crewline: <workspace>** appears in
Google Calendar with your tasks. It may need a reload of Google Calendar.

## On a team server ("My team")

Google sends people back only to an **https** address with a public DNS name.
A server on plain http (`CREWLINE_ALLOW_INSECURE_HTTP`), an IP address or a
local name such as `.local` or `.lan` can't connect Google Calendar; Crewline
refuses such an address and says why.

1. In Google Cloud console, create a project
   (<https://console.cloud.google.com/projectcreate>), then turn on the Google
   Calendar API (link above).
2. **Branding** (<https://console.cloud.google.com/auth/branding>): the app
   name (for example "Crewline, Northwind Studio") and a support email.
3. **Audience** (<https://console.cloud.google.com/auth/audience>):
   - **Internal** if everyone uses one Google Workspace. The project must
     belong to that organisation, and its admin may need to approve the app.
     No review, no cap.
   - Otherwise **External**, then **Publish app**. Never leave it in
     **Testing**: Google ends test connections after 7 days, and everyone then
     sees "Reconnect Google".
4. **Data Access** (<https://console.cloud.google.com/auth/scopes>): add
   `.../auth/calendar.app.created`, `openid` and `.../auth/userinfo.email`.
5. **Clients** (<https://console.cloud.google.com/auth/clients>): create a
   **Web application** client. Under **Authorised redirect URIs** add exactly
   the address Crewline shows, which is your server's address followed by
   `/api/calendar/google/callback`, for example
   `https://plan.example.com/api/calendar/google/callback`.
6. In Crewline, **Settings → Calendar feeds and Google Calendar**, choose
   **My team**, enter the server's address, and choose the client's JSON file
   (or paste its ID and secret). Here the secret is a real secret: it lives in
   the secrets file, never in the database.
7. Under **For everyone in this workspace**, choose the policy: **Off**,
   **My tasks only** (the default) or **Members choose**, and optionally
   "Only Google accounts at <domain>" (checked against the account's address
   and Google Workspace domain). Turning it off, or adding a domain, disconnects
   every connection it no longer allows; narrowing to My tasks takes the
   project tasks out of people's calendars at the next push.

People then connect from the same page, as in steps 5 to 7 of "Only me".

## Day to day

- Each change reaches Google a few seconds after it is saved, while the app (or
  server) runs. A desktop that was closed catches up when it starts.
- **Check now** compares the whole calendar with Crewline: events moved,
  edited or deleted in Google are put back, and events you added stay. The
  same check runs daily, after a reconnect and after a restore.
- **Reconnect Google** shows when Google refuses Crewline's access (you removed
  it in your Google account, the token went unused for six months, a Workspace
  admin blocked it, or the client was left in Testing). Reconnecting keeps the
  same calendar and brings it up to date. Reconnecting as a different Google
  account ends the old account's link first, as Disconnect does, and makes a
  new calendar in the new account.
- **Make the calendar again** shows if the whole calendar was deleted in
  Google (and only then).
- **Disconnect** removes Crewline's events, revokes Crewline's access at
  Google and forgets it. The calendar itself stays, because Crewline can't tell
  whether you put events of your own in it; delete it in Google Calendar if you
  like. Crewline remembers only that calendar's id: connecting the same Google
  account again later fills the same calendar instead of making a second
  "Crewline: <workspace>". If Google can't be reached at that moment,
  Crewline forgets nothing: the panel shows **Disconnecting**, nothing more is
  sent, and Crewline removes its events, revokes its access and forgets it as
  soon as Google answers (or press **Try again now**). Only a token Google
  already refuses is forgotten without that.
- A person who is disabled or removed loses their Google link at the next
  push, as if they had pressed Disconnect, whatever that link's status.
- The Google client can't be changed to another client ID while anyone is
  connected: tokens work only with the client that issued them. Its secret
  and the server's address can change at any time.
- "Revoke every API token and calendar link", the moves off this machine
  (Move to a server and the like), a restore, and ending a disabled person's
  subscribe links are ready as calls in the calendar code
  (`features::calendar::{revoke_person_feeds, disconnect_person,
  revoke_all_feeds, disconnect_all, after_restore}`). They take effect once
  the screens that do those things call them; until then, nothing calls
  them. `disconnect_person` and `disconnect_all` take the admin who chose
  them, for the log, and say which links wait for Google (they have stopped,
  and the pusher finishes them once Google answers). `after_restore` is for
  every change of this copy's epoch: links another copy paused read the
  fence again then.
- If another copy of the workspace (a restored server, say) took the calendar
  over, this copy stops and says "Another copy of this workspace now updates
  this calendar". The fence line at the end of the calendar's description
  decides that; leave it in place.

## Your steps (the live run, plan M6)

Nothing below can be done without your Google account. Use a fresh data folder
for a first try, so your real workspace is untouched:

```bash
trial=$(mktemp -d)
npm --prefix desktop start -- --data-dir="$trial/data" --profile-dir="$trial/profile"
```

(The installed app takes the same `--data-dir=` and `--profile-dir=`.)

1. **Only me:** follow "On just this computer" above with your own account.
   Time the steps (the plan wants the setup page to quote that time).
2. Check in Google Calendar: a calendar **Crewline: <workspace>** with your
   tasks as all-day events ending on their planned end, marked free.
3. Rename a project's key in Crewline: its events are retitled within a minute.
4. Move one event in Google Calendar and add an event of your own to the
   Crewline calendar. Press **Check now**: the moved event goes back, yours
   stays.
5. In <https://myaccount.google.com/connections>, remove Crewline's access.
   Make a change in Crewline: the panel shows **Reconnect Google**. Reconnect
   with the same account: the same calendar comes up to date.
6. Press **Disconnect**: Crewline's events go, the calendar and your own event
   stay, and the panel says why.
7. **My team** (needs a server with a public https name; the server slice
   builds it): follow "On a team server", set the policy to **Members choose**,
   connect with **All tasks in these projects** for one project, drag a task
   with successors (schedule slice), and watch all of them move in Google
   within a minute.
8. **Spike 29** (is `calendar.app.created` sensitive?): in Data Access, after
   adding the scope, read the category Google gives it, and note what a person
   sees under Personal, Internal and External in production. If it is
   sensitive, External shows Google's unverified-app warning and takes at most
   100 people unless verified; the setup page should then recommend Personal or
   Internal.
9. **Spike 30** (event ids after a deletion): delete one Crewline event in
   Google, then **Check now**. Crewline asks Google to insert the same id
   again and, when Google answers 409 (the id still exists as a deleted event),
   sends the event again under that id as confirmed. The fake behaves that way;
   check that real Google does. If it doesn't, the fallback is a generation
   number in the event id, kept in `google_event`.

Write the results (times, the spike answers, any surprise) into the plan's M6
notes.

## For developers: the fake Google

`CREWLINE_GOOGLE_BASE=http://127.0.0.1:<port>` points a `crewline serve`
process at a fake that serves `/o/oauth2/v2/auth`, `/token`, `/revoke` and
`/calendar/v3/...`. The Rust fake is in
`crates/core/tests/calendar_google_fake.rs`; a smaller Node one is in
`ui/e2e/calendar.spec.ts`. Never set it on a real install.

## When something goes wrong

| What you see | Why, and what to do |
|---|---|
| Google says `redirect_uri_mismatch` | The client's redirect address differs from the one Crewline shows. For My team, copy it exactly. For Only me, make sure the client is a **Desktop app** client. |
| "Google Calendar access was not allowed on Google's page" | The box for Crewline's own calendars was unticked. Connect again and leave it ticked. Crewline kept nothing. |
| "Your workspace allows only Google accounts at …" | The admin set a domain. Sign in to an account in that domain. |
| Everyone sees **Reconnect Google** after a week | The client is in Testing. Publish it (Audience → Publish app), then reconnect. |
| `admin_policy_enforced` in the panel's problem line | A Google Workspace admin blocked the app. They can allow it in the Admin console (Security → API controls). |
