# Google Calendar and Google Drive

Teambrew keeps your tasks in a calendar it makes in your Google account, and
keeps backups and reports in a folder it makes in your Google Drive (plan,
D23 and section 8). People never see Google Cloud: they press **Connect
Google Calendar** or **Connect Google Drive**, see Google's consent screen for
"Teambrew", press **Allow**, and are done. Teambrew is the truth for
everything but dates: with "Bring date changes back from Google" on (the
default), moving a task's event in Google changes the task's dates (see
"Two-way dates" below); every other change made in Google is put back.

Everything here is built and tested against a fake Google
(`crates/core/tests/calendar_google_fake.rs`, `crates/core/tests/calendar_drive.rs`
and the Google tests in `ui/e2e/calendar.spec.ts`). **It has not been run
against real Google yet**: that needs the Dhiva Labs Google Cloud project
below, and a real account ("Your steps").

## What Teambrew asks Google for, and what leaves

- Scopes, and nothing broader, ever:
  - `https://www.googleapis.com/auth/calendar.app.created`: only calendars
    Teambrew made itself, never your other calendars or events.
  - `https://www.googleapis.com/auth/drive.file`: only files Teambrew made
    itself, never your other files. Asked only when someone turns Drive on
    (incremental consent, below).
  - `openid` and `email`: Google's basic sign-in scopes, so the card can say
    "Connected as <address>" and an admin's domain check can run.
- What goes into the calendar is section 8's event rule: for each task, its
  key and title, its dates, and in the event's description the project,
  status, assignee and deadline. Never descriptions, comments, emails or
  history. Events are all-day, end on the planned end, are marked free and
  have no alarms. Each carries a private tag (`crewline_task`,
  `crewline_instance`), so Teambrew touches only its own events.
- What goes into Drive: what a person saves (the Done report as CSV or as a
  page that prints well, the tasks CSV, the workspace JSON for admins), and,
  when an owner or admin turns it on, the workspace's backups, **encrypted**.
- Refresh tokens are encrypted (XChaCha20-Poly1305) with a key in the data
  folder's `secrets.json` (mode 600). They are never in the activity log, an
  export, a Drive backup, a URL or a process argument.

## The design, and why (what Google's documentation allows)

- **Desktop (Microsoft Store, snap, .deb, the unpacked app): Dhiva Labs'
  Desktop app client, bundled in the build.** Google's guide for installed
  apps (<https://developers.google.com/identity/protocols/oauth2/native-app>)
  has the app open the system browser, use PKCE, and receive the reply on a
  loopback address (`http://127.0.0.1:<port>`); it says installed apps "cannot
  keep secrets", so the client secret of a Desktop app client is not treated
  as confidential. Teambrew does exactly that: a one-time listener on
  127.0.0.1, a fresh PKCE verifier and single-use state per attempt. Shipping
  that client inside every release is how Google expects installed apps to work.
- **Self-hosted team servers: Dhiva Labs' relay.** A server is reached at its
  own domain, so the browser can't come back to a loopback address, and
  Google retired the out-of-band copy-the-code flow
  (<https://developers.google.com/identity/protocols/oauth2/resources/oob-migration>).
  That leaves a Web application client, whose redirect address "must exactly
  match one of the authorized redirect URIs"
  (<https://developers.google.com/identity/protocols/oauth2/web-server>, Step 1
  and "Redirect URI validation rules"): thousands of servers on their own
  domains can't all be registered. Google's page lists `client_secret` as
  optional in the code exchange and the refresh; whether a Web application
  client accepts PKCE without its secret is to be confirmed in the live run.
  Until then the relay holds the secret and does both, which works either way;
  if Google accepts PKCE alone, the exchange can move to each server and the
  relay shrinks to the redirect step. So one stateless relay at one
  fixed address (`https://auth.dhivalabs.com/google/callback`, the only
  redirect address registered) holds the Web client's secret and does three
  things; the server does everything else. See "Team servers: the relay".
- **A company whose policy needs its own Google Cloud client** can still use
  one: Settings, Calendar and Google Drive, **Advanced** (owners and admins on
  a server). It replaces the bundled client or the relay for that install.
  People never see this unless they open it.
- **Calendar and Drive share one Google link per person.** Google says a
  revoke "removes all OAuth 2.0 scopes previously granted to a project", and
  that for a combined (incremental) authorization "access to all of that
  authorization's scopes ... are revoked simultaneously"
  (<https://developers.google.com/identity/protocols/oauth2/web-server>,
  "Revoke a token" and "Incremental authorization").
  Adding Drive asks Google for exactly the scopes the link will use (Calendar's
  and `drive.file`) with `include_granted_scopes=true`
  (<https://developers.google.com/identity/protocols/oauth2/web-server#incrementalAuth>),
  and the new token replaces the old one without revoking it. Turning one off
  leaves the grant for the other; Teambrew revokes only when both are off.
  The quotes above were read from Google's pages on 2026-12-20 (the
  installed-app guide says "Desktop apps are public clients and cannot keep
  secrets confidential" and "Always use PKCE"); re-check them when Google
  changes the pages.

## The owner's one-time setup (Dhiva Labs)

**Status (2026-12-20): done.** Project `dhivalabs-crewline`; consent screen
"Teambrew", External, In production; scopes `calendar.app.created` and
`drive.file` (both listed by Google as non-sensitive for this project);
authorised domain `dhivalabs.com`; the Calendar and Drive APIs on. The two
client files live outside every repository, mode 600:

- `~/.config/crewline-release/google-desktop-client.json`: the **Desktop app**
  client (`{"installed": ...}`), bundled in desktop builds.
- `~/.config/crewline-release/google-web-relay-client.json`: the **Web
  application** client (`{"web": ...}`, redirect
  `https://auth.dhivalabs.com/google/callback`), for the relay only. The relay
  is not deployed yet (`auth.dhivalabs.com` does not resolve), so team servers
  without their own client can't connect until it is.

Never copy their contents into a repository, a test, a log or a screenshot;
use them only through the environment or the file lookup below. The steps
below are what was done, kept for a rebuild or a second project.

Done once, by whoever owns the Dhiva Labs Google Cloud organisation. Until it
is done, a build without a bundled client says "Google connection isn't
available in this build of Teambrew", and a server without the relay says the
same with a pointer to Advanced.

1. **Project.** Create "Teambrew" in the Dhiva Labs organisation:
   <https://console.cloud.google.com/projectcreate>.
2. **APIs.** Turn on the Google Calendar API
   (<https://console.cloud.google.com/apis/library/calendar-json.googleapis.com>)
   and the Google Drive API
   (<https://console.cloud.google.com/apis/library/drive.googleapis.com>).
3. **Branding** (<https://console.cloud.google.com/auth/branding>): app name
   **Teambrew**; the user support email; the logo (square, 120 x 120 px); the
   home page, privacy policy and terms pages, all on a Dhiva Labs domain (for
   example <https://dhivalabs.com/teambrew>, `/privacy`, `/terms`); the
   authorised domain `dhivalabs.com`, verified for the same Google account in
   Search Console (<https://search.google.com/search-console>). The privacy
   policy must say what Teambrew does with Google data: calendar events of its
   own, files of its own, nothing else, and that tokens stay on the person's
   computer or server.
4. **Audience** (<https://console.cloud.google.com/auth/audience>): user type
   **External**, then **Publish app**, so the status is **In production**.
   Never leave it in **Testing**: Google lets only listed test users in, and
   ends their connections after 7 days.
5. **Data Access** (<https://console.cloud.google.com/auth/scopes>): add only
   `.../auth/calendar.app.created`, `.../auth/drive.file`, `openid` and
   `.../auth/userinfo.email`.
6. **Brand verification.** Both scopes are non-sensitive here (Data Access
   shows the category; this also answers the plan's spike 29), so no scope
   review and no security assessment are needed. Brand verification (domain,
   logo, links) is still needed for the consent screen to show the Teambrew
   name and logo instead of the project's domain; submit it in the
   Verification centre (<https://console.cloud.google.com/auth/verification>),
   usually a few business days. If a sensitive scope is ever added, the
   unverified-app screen and the cap of 100 users
   (<https://support.google.com/cloud/answer/7454865>) apply until it is
   verified.
7. **The Desktop app client** (<https://console.cloud.google.com/auth/clients>):
   **Create client**, type **Desktop app**, name "Teambrew desktop". Download
   the JSON at once. It needs no redirect address. This is the client every
   desktop release embeds (below).
8. **The Web application client for the relay**: **Create client**, type
   **Web application**, name "Teambrew relay", **Authorised redirect URIs**:
   exactly `https://auth.dhivalabs.com/google/callback`. No JavaScript origins.
   Its secret goes only to the relay's environment (below).
9. **Android, later** (no code yet): an **Android** client per app id, with the
   package name (for example `com.dhivalabs.teambrew`) and the SHA-1 of the
   signing certificate, one for the Play app signing key (Play Console, Test
   and release, App integrity) and one for the upload or debug key
   (`keytool -list -v -keystore <keystore> -alias <alias>`). Android clients
   have no secret and no redirect address; the app gets consent through
   Google's Authorization API on Android
   (<https://developers.google.com/identity/authorization/android>) with the
   same two scopes.

### Embedding the Desktop client in a release (CI)

The client comes with Teambrew in one of three ways; Teambrew takes the first
it finds, and an install's own client (Advanced) always wins:

1. The running program's environment: `TEAMBREW_GOOGLE_CLIENT_ID` and
   `TEAMBREW_GOOGLE_CLIENT_SECRET` (the desktop app passes its environment on
   to `teambrew`; empty values are dropped).
2. `google-client.json`, exactly as Google lets you download it
   (`{"installed": {...}}`), beside the `teambrew` binary (the desktop package
   puts it there) or in the data folder.
3. Compiled in: the same two variables set while `cargo build` runs.

In CI keep the two values (or the whole JSON) as encrypted secrets, never in
git (`google-client.json` is in `.gitignore`), and never echo them. For
GitHub Actions, add them once from the owner's machine (the values go
straight from the file to GitHub, not through the shell history):

```bash
f=~/.config/crewline-release/google-desktop-client.json
jq -r .installed.client_id "$f"     | gh secret set GOOGLE_DESKTOP_CLIENT_ID     --repo Dhiva-Labs/crewline
jq -r .installed.client_secret "$f" | gh secret set GOOGLE_DESKTOP_CLIENT_SECRET --repo Dhiva-Labs/crewline
gh secret set GOOGLE_DESKTOP_CLIENT_JSON --repo Dhiva-Labs/crewline < "$f"
```

and use them in the release job (`env: GOOGLE_DESKTOP_CLIENT_ID: ${{ secrets.GOOGLE_DESKTOP_CLIENT_ID }}`
and so on); GitHub masks them in logs. A local release build reads the file
directly:

```bash
f=~/.config/crewline-release/google-desktop-client.json
TEAMBREW_GOOGLE_CLIENT_JSON="$f" ./scripts/build-static.sh   # copied beside the binary in the package
```

The release job:

```bash
# GitHub Actions, for example: secrets.GOOGLE_DESKTOP_CLIENT_ID / _SECRET
TEAMBREW_GOOGLE_CLIENT_ID="$GOOGLE_DESKTOP_CLIENT_ID" \
TEAMBREW_GOOGLE_CLIENT_SECRET="$GOOGLE_DESKTOP_CLIENT_SECRET" \
  ./scripts/build-static.sh
# or the file, written from a secret to a temp path:
printf '%s' "$GOOGLE_DESKTOP_CLIENT_JSON" > "$RUNNER_TEMP/google-client.json"
TEAMBREW_GOOGLE_CLIENT_JSON="$RUNNER_TEMP/google-client.json" ./scripts/build-static.sh
(cd desktop && npm run dist)
```

The snap and Microsoft Store builds take the compiled-in way (no file next to
the binary needed). The status API answers `"bundled": true` for this client
and never its secret; the card says "Uses the Google connection that comes
with Teambrew".

## Team servers: the relay

Server side: a team server with no client of its own uses the relay at
`TEAMBREW_GOOGLE_RELAY` (default `https://auth.dhivalabs.com`, or what the
build set in `TEAMBREW_GOOGLE_RELAY_URL`; `off` turns it off). It needs its
public https address (set at server setup); a server on plain http, an IP
address or a local name can't connect Google, and says so.

The flow:

1. The server makes a single-use state and a PKCE verifier, keeps both (the
   state only as a hash, bound to the browser session by a short-lived
   cookie), and asks the relay, server to relay over https,
   `POST /google/start` with its public address and its state.
2. The relay checks the address (https, a public DNS name, no path, no user
   part, no IP or local name) and answers the client id, its redirect address
   and a **signed state**: base64url of `{server address, server state,
   expiry in 10 minutes}` with an HMAC-SHA256 under the relay's key.
3. The browser goes to Google with the relay's client id and redirect
   address, the signed state and the server's PKCE challenge.
4. Google sends the browser to `https://auth.dhivalabs.com/google/callback`.
   The relay checks the HMAC and the expiry, and answers a 303 to
   `https://<that server>/api/calendar/google/callback?code=...&state=<server state>`.
   Nothing else: no state, a forged one or an expired one gets a plain error page.
5. The server's callback checks its own state (single-use, same browser
   session), then calls the relay `POST /google/token` with the code and its
   verifier. The relay adds the client id and secret, passes the exchange to
   Google, and answers Google's reply. Refreshes go the same way
   (`POST /google/refresh`). Revokes go to Google directly: they need no secret.

The relay keeps nothing: no database, no log of codes, states or tokens.

### Threat model

| Threat | What stops it |
|---|---|
| A forged redirect: the relay sending a browser somewhere no server asked for | The relay forwards only to the address inside a state it signed itself within 10 minutes, only to https with a public name, and only to the fixed callback path. |
| **Phishing through the relay (open by design): anyone with a public https host can ask `/google/start` for a signed state naming their host** | Not stopped by the relay as built. An attacker can send someone a link to Google's real "Teambrew" consent screen; after Allow, the code goes to the attacker's host, which exchanges it through `/google/token` (it has its own verifier) and gets that person's Teambrew calendar and Teambrew-made Drive files, including saved reports and workspace JSON. **Owner's decision before deploying `auth.dhivalabs.com`**: (a) an interstitial on the relay's callback, "Continue to plan.example.com?", one extra click for team-server users; (b) an allowlist of registered servers (`TEAMBREW_RELAY_ALLOW_HOSTS`, not built yet); or (c) accept it, as any public OAuth client does. Desktop builds don't use the relay and are not affected. |
| Code injection: an attacker's code pushed into someone's flow (linking the attacker's Google account) | The server's state is single-use and bound to the browser session that started; and the code was issued for the attacker's PKCE challenge, so the exchange with the victim server's verifier fails. |
| A code stolen on the way (history, logs, a proxy) | Useless without the PKCE verifier, which never leaves the server except in its own back-channel call to the relay; codes are single-use. |
| A forged or altered state | HMAC-SHA256 with the relay's key, compared in constant time; any change to the address or state breaks it. |
| The relay's secret or key leaking | They live only in the relay's environment. Rotate: a new key invalidates only connect attempts in flight; a new client secret needs a relay restart and nothing on any server. |
| The relay seeing tokens | It sees access and refresh tokens in transit (it must, to add the secret), over https, and keeps none. A server that would rather no third party ever sees them uses its own client (Advanced). |
| Abuse: the relay as a token-refresh oracle | It refreshes only tokens the caller already holds, for Teambrew's client and scopes. Put it behind a rate limit (the proxy below). |

### Deploying the relay

The relay is `teambrew google-relay`, part of the normal `teambrew` binary.
Run it behind an https proxy; it speaks plain http on loopback only.

Deploying `auth.dhivalabs.com`, step by step:

1. DNS: an `A`/`AAAA` record for `auth.dhivalabs.com` to the relay host (any
   small VPS; it holds no data).
2. Copy the static `teambrew` binary to `/usr/local/bin/teambrew` and the Web
   client file to `/etc/teambrew-relay/google-web-relay-client.json`
   (`install -m 600 -o teambrew-relay`), from
   `~/.config/crewline-release/google-web-relay-client.json`.
3. Make the key once: `openssl rand -hex 32`, into the env file below.
4. The service and the proxy below; `systemctl enable --now teambrew-relay`.
5. Check: `curl https://auth.dhivalabs.com/healthz` answers `ok`, and
   `curl -i 'https://auth.dhivalabs.com/google/callback?state=x'` answers 400.

```bash
# /etc/teambrew-relay.env (mode 600, owned by the service user)
TEAMBREW_RELAY_PUBLIC_URL=https://auth.dhivalabs.com
TEAMBREW_RELAY_CLIENT_JSON=/etc/teambrew-relay/google-web-relay-client.json
# or TEAMBREW_RELAY_CLIENT_ID=... and TEAMBREW_RELAY_CLIENT_SECRET=...
TEAMBREW_RELAY_KEY=<the 64 hex characters from openssl rand -hex 32>

# systemd: ExecStart=/usr/local/bin/teambrew google-relay --listen 127.0.0.1:8095
#          EnvironmentFile=/etc/teambrew-relay.env
# Caddy:
#   auth.dhivalabs.com {
#     rate_limit {remote.ip} 60r/m     # with the rate-limit plugin, or the CDN's
#     reverse_proxy 127.0.0.1:8095
#   }
```

`GET /healthz` answers `ok`. Logs carry only the listen line. Check it with a
real server: Settings, Calendar and Google Drive shows "Connects through Dhiva
Labs (auth.dhivalabs.com)", and Connect Google Calendar comes back to the
server after Allow.

## Google Drive

- **Connect Google Drive** adds `drive.file` to the person's Google link (the
  same account as Google Calendar; another account is refused, never switched
  silently). Unticking the box on Google's page keeps nothing new and leaves
  Calendar working.
- Teambrew makes a folder **Teambrew – <workspace>** with **Backups** and
  **Reports** in it, once. It finds the folders again by their ids, or by a
  private tag on them, before it makes new ones; a folder trashed in Drive is
  made again.
- **Backups** (owners and admins; on a server from the Drive of the one who
  turned them on): **Also keep backups in Google Drive** uploads the newest
  daily (desktop) or nightly (server) backup once it exists, with **Back up to
  Drive now** for a fresh one at once, and keeps the last 14 (or the number
  chosen) in Drive; older ones go to Drive's trash (30 days to recover). A
  file over 5 MB goes up as a resumable upload. Each upload holds only the
  manifest and the database copy, with every Google refresh token taken out
  and the copy rewritten: never `secrets.json`, never the LAN keys.
- **Encryption.** The upload is encrypted (XChaCha20-Poly1305, in 1 MiB
  chunks that can't be moved, dropped or cut off) with the backup key,
  `drive_backup_key` in `secrets.json`. That key never leaves the computer.
  **Restoring on another computer needs it**: **Export backup key** downloads
  it as a file, plainly or wrapped with a passphrase (Argon2id). Keep that file
  apart from the Google account. Without it, a backup in Drive can't be read
  by anyone, Dhiva Labs included.
- **Restore from Drive** lists this workspace's backups in Drive. On just this
  computer it downloads one, decrypts it (with the key file, for a backup
  from another computer), and hands it to the same restore flow as a backup
  chosen on disk, with the same checks of hostile files. On a team server it
  checks it the same way and keeps it in `backups/`, with the
  `teambrew restore` command to run with the server stopped. Google
  connections in a restored workspace show Reconnect: backups never carry
  Google's tokens.
- **Reports**: on the Reports page, **Save CSV to Google Drive** and **Save page
  to Google Drive** (a self-contained page, every value escaped, no scripts)
  for the Done report, and **Save to Google Drive** for the tasks CSV and, for
  admins, the workspace JSON. **Save the weekly Done report to Drive every
  Monday** saves last week's report (page and CSV) on the first run on or
  after each Monday.
- **Saved in Google Drive** (on the Drive card and the Reports page) lists each
  file with **Open in Drive** and **Copy link**. **Refresh** marks files
  deleted or trashed in Drive. Every saved file is a `drive_file` row, written
  through the one write path with a logged event (never a token).
- **Disconnect Google Drive** stops Drive and keeps the files in Drive. With
  Calendar on, nothing is revoked (the grant is shared); with Calendar off too,
  Teambrew's access is revoked at Google. Disconnect Google Calendar likewise
  keeps the link for Drive.
- An offline copy, or a workspace that moved away or is read-only here, saves
  nothing to Drive, and the card says why.

## Advanced: your own client on just this computer

Optional, for a company whose policy needs its own Google Cloud client. Under
**Advanced**, **Use your own Google client** shows a compact drop zone for the
client JSON, **Open Google's setup page** (step 1) and **Show me how** with
these steps.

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
4. In Teambrew: **Settings → Calendar feeds and Google Calendar**. Under Google
   Calendar, drop the JSON file on the zone (or choose it): it is saved at
   once.
5. Press **Connect Google Calendar**. It sends **My tasks**; to send all tasks
   of some projects instead, open **Options** first. Your normal browser opens Google's page
   (never a Teambrew window: Google refuses embedded browsers).
6. On Google's page, pick your account and leave the box for Teambrew's own
   calendars ticked. Google then sends the browser to a one-time address on
   `127.0.0.1`, which says "Go back to Teambrew and confirm".
7. Back in Teambrew, it asks **Connect <your address>?**. Press the button if
   the address is right. If it is the wrong account, press Cancel (Teambrew
   revokes the access Google just gave it), switch account in the browser,
   and connect again.

Within a few seconds a calendar named **Teambrew: <workspace>** appears in
Google Calendar with your tasks. It may need a reload of Google Calendar.

## Advanced: your own client on a team server

Google sends people back only to an **https** address with a public DNS name.
A server on plain http (`TEAMBREW_ALLOW_INSECURE_HTTP`), an IP address or a
local name such as `.local` or `.lan` can't connect Google Calendar; Teambrew
refuses such an address and says why.

1. In Google Cloud console, create a project
   (<https://console.cloud.google.com/projectcreate>), then turn on the Google
   Calendar API (link above).
2. **Branding** (<https://console.cloud.google.com/auth/branding>): the app
   name (for example "Teambrew, Northwind Studio") and a support email.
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
   the address Teambrew shows, which is your server's address followed by
   `/api/calendar/google/callback`, for example
   `https://plan.example.com/api/calendar/google/callback`.
6. In Teambrew, **Settings → Calendar feeds and Google Calendar**, choose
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
- **Check now** first takes any date changes made in Google (when two-way
  dates are on), then compares the whole calendar with Teambrew: events
  edited or deleted in Google are put back, and events you added stay. The
  same check runs daily, after a reconnect and after a restore.
- **Two-way dates** (schema step 18, `google/pull.rs`). Each worker pass,
  and every push, lists the calendar's changes with Google's sync token
  (a 410 lists everything again). An event Teambrew made (matched by its
  `crewline_task` and `crewline_instance` properties) whose dates differ
  from what Teambrew last sent changes the task: both planned dates, the
  one planned date it has, or its deadline, logged as the calendar's owner
  through `Service::command` and checked with their project role. Titles
  and descriptions are put back, a deleted event never deletes the task, a
  task whose dates also changed in Teambrew since the last push keeps
  Teambrew's, and nothing is pulled in an offline copy or a locked
  workspace. With no sync token yet (a new link, or the switch turned back
  on), Teambrew only takes one. Turning the switch off is logged.
- **Reconnect Google** shows when Google refuses Teambrew's access (you removed
  it in your Google account, the token went unused for six months, a Workspace
  admin blocked it, or the client was left in Testing). Reconnecting keeps the
  same calendar and brings it up to date. Reconnecting as a different Google
  account ends the old account's link first, as Disconnect does, and makes a
  new calendar in the new account.
- **Make the calendar again** shows if the whole calendar was deleted in
  Google (and only then).
- **Disconnect** removes Teambrew's events, revokes Teambrew's access at
  Google and forgets it. The calendar itself stays, because Teambrew can't tell
  whether you put events of your own in it; delete it in Google Calendar if you
  like. Teambrew remembers only that calendar's id: connecting the same Google
  account again later fills the same calendar instead of making a second
  "Teambrew: <workspace>". If Google can't be reached at that moment,
  Teambrew forgets nothing: the panel shows **Disconnecting**, nothing more is
  sent, and Teambrew removes its events, revokes its access and forgets it as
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

1. **One click:** start a build with the Dhiva Labs Desktop client bundled
   (the preview build, or `TEAMBREW_GOOGLE_CLIENT_JSON` as above), press
   **Connect Google Calendar**, check Google's consent screen names Teambrew
   and asks only for Teambrew's own calendars (and your email), press
   **Allow**, then confirm in Teambrew. Then **Connect Google Drive**: the
   consent screen asks only for the Drive files Teambrew uses. Note the exact
   wording here.
2. Check in Google Calendar: a calendar **Teambrew: <workspace>** with your
   tasks as all-day events ending on their planned end, marked free.
3. Rename a project's key in Teambrew: its events are retitled within a minute.
4. Move one event in Google Calendar and add an event of your own to the
   Teambrew calendar. Press **Check now**: the moved event goes back, yours
   stays.
5. In <https://myaccount.google.com/connections>, remove Teambrew's access.
   Make a change in Teambrew: the panel shows **Reconnect Google**. Reconnect
   with the same account: the same calendar comes up to date.
6. Press **Disconnect**: Teambrew's events go, the calendar and your own event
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
9. **Spike 30** (event ids after a deletion): delete one Teambrew event in
   Google, then **Check now**. Teambrew asks Google to insert the same id
   again and, when Google answers 409 (the id still exists as a deleted event),
   sends the event again under that id as confirmed. The fake behaves that way;
   check that real Google does. If it doesn't, the fallback is a generation
   number in the event id, kept in `google_event`.

10. **Drive:** check the folder **Teambrew – <workspace>** with Backups and
    Reports; turn on backups and press **Back up to Drive now** (the file is
    `teambrew-backup-....tar.crwl`, unreadable without the key); **Export backup
    key** with a passphrase; **Restore from Drive** in a second trial data
    folder with that key file; save the Done report as a page and open it in
    Drive; trash it in Drive and press **Refresh**; **Disconnect Google Drive**
    and check Calendar still works and the files stay; connect Drive again,
    then **Disconnect** Google Calendar and check Drive still saves (nothing
    was revoked: myaccount.google.com/connections still lists Teambrew).
11. **Relay** (after deploying `auth.dhivalabs.com`): on a team server with a
    public https name and no own client, connect Calendar and Drive; the browser
    passes `auth.dhivalabs.com` on its way back.

Write the results (times, the spike answers, any surprise) into the plan's M6
notes.

## For developers: the fake Google

`TEAMBREW_GOOGLE_BASE=http://127.0.0.1:<port>` points a `teambrew serve`
process at a fake that serves `/o/oauth2/v2/auth`, `/token`, `/revoke`,
`/calendar/v3/...`, `/drive/v3/...` and `/upload/drive/v3/...`. The Rust fakes
are in `crates/core/tests/calendar_google_fake.rs` (Calendar) and
`crates/core/tests/calendar_drive.rs` (one grant per account, as at Google;
Drive with multipart and resumable uploads; the relay end to end); a smaller
Node one is in `ui/e2e/calendar.spec.ts`. `TEAMBREW_GOOGLE_RELAY` takes
`http://127.0.0.1:<port>` for a test relay. Never set these on a real install.

## When something goes wrong

| What you see | Why, and what to do |
|---|---|
| Google says `redirect_uri_mismatch` | The client's redirect address differs from the one Teambrew shows. For My team, copy it exactly. For Only me, make sure the client is a **Desktop app** client. |
| "Google Calendar access was not allowed on Google's page" | The box for Teambrew's own calendars was unticked. Connect again and leave it ticked. Teambrew kept nothing. |
| "Your workspace allows only Google accounts at …" | The admin set a domain. Sign in to an account in that domain. |
| Everyone sees **Reconnect Google** after a week | The client is in Testing. Publish it (Audience → Publish app), then reconnect. |
| `admin_policy_enforced` in the panel's problem line | A Google Workspace admin blocked the app. They can allow it in the Admin console (Security → API controls). |
