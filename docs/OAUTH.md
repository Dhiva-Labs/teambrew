# OAuth for /mcp (M6)

Crewline's own OAuth 2.1 authorization server, so each member of a team
connects Claude as themselves, with no token to paste. It is the plan's
section 11.4 ("OAuth 2.1 (M6)"), with 11.2, D9 and section 10.

The engine lives in `crates/core/src/features/oauth/`. Its schema is step 12
(`crates/core/migrations/0012_oauth.sql`). Its tests are
`crates/core/tests/oauth_*.rs`. Until the integration wave it is not wired
into any router: see [Hooks](#hooks-for-the-integration-wave).

## Where it runs

- **Only on a server on public HTTPS.** `OAuthConfig::new(public_url)` and
  `OAuthEngine::new` refuse anything else: plain http, a private or
  loopback address, a `.local` or single-label name, or a URL with a path.
- **A LAN host keeps personal tokens only (D9).** So does a desktop, and a
  server on plain http. claude.ai cannot reach them anyway (11.2). A LAN box
  behind a public tunnel counts as a server (9.2), so it can run OAuth on
  its public https address.
- **Other MCP clients** without client ID metadata documents keep using
  personal tokens, as before.

## How Claude connects

Both Claude apps sign in through a client ID metadata document (CIMD).
There is no dynamic client registration: the server advertises
`client_id_metadata_document_supported: true` and
`token_endpoint_auth_methods_supported: ["none"]`, which is what makes
Claude pick CIMD.

| App | Its client_id | Where it sends you back |
|---|---|---|
| claude.ai, Claude Desktop and mobile custom connectors | `https://claude.ai/oauth/mcp-oauth-client-metadata` | `https://claude.ai/api/mcp/auth_callback` |
| Claude Code | `https://claude.ai/oauth/claude-code-client-metadata` | `http://localhost/callback` or `http://127.0.0.1/callback`, on any port |

Both documents were checked on 2026-12-18; `cimd.rs` keeps copies as test
cases.

### claude.ai and Claude Desktop custom connectors

1. Add a custom connector with the URL `https://<server>/mcp`, written
   exactly like that: no trailing slash, the same host the server uses.
   Leave the OAuth client ID and secret empty.
2. Claude calls /mcp, gets a 401, reads the protected resource metadata and
   the authorization server metadata, and opens Crewline's sign-in page.
3. Sign in to Crewline (with two-factor if you have it). The consent page
   names the app, its host, you and the workspace. Untick "Also let it make
   changes" to give read only. Choose Allow.
4. Claude is connected as you. What it changes is logged under your name,
   with the AI badge.

**On Claude Team and Enterprise,** an org Owner adds the connector once.
Each member then connects it and signs in as themselves, so every AI
change is logged under the right person, and revoking one member cuts off
only that member. This replaces the shared request header, which logged
every change as one person (11.4).

### Claude Code

```bash
claude mcp add --transport http crewline https://<server>/mcp
```

Then, in Claude Code, run `/mcp`, pick `crewline` and authenticate. The
browser opens Crewline's sign-in and consent pages, and sends you back to
Claude Code on `http://localhost:<port>/callback`. The consent page warns
that this returns to a program on this computer, since any program there
could have started it.

Don't add a `--header "Authorization: ..."` for OAuth: a personal token in
a header is the other route, and still works.

### After a change of address

Tokens are bound to the server's /mcp URL. After the server moves, or a
LAN box gets a public address, every connection must be added again at the
new address (11.4). The old tokens are refused as "for another server".

## The flow, step by step

| Method and path | What |
|---|---|
| `GET /.well-known/oauth-protected-resource/mcp` (and without `/mcp`) | Protected resource metadata (RFC 9728): `resource` is exactly `https://<server>/mcp`, and the only authorization server is this one |
| `GET /.well-known/oauth-authorization-server` | Authorization server metadata (RFC 8414): S256 only, `none` auth, CIMD, the `iss` response parameter, no registration endpoint, no `client_credentials` |
| `GET /oauth/authorize` | Checks the request's shape. A browser arriving from claude.ai doesn't bring a `SameSite=Strict` session cookie, so without one it answers a small page of ours that continues to /oauth/consent, where the cookie does come |
| `GET /oauth/consent` | Signed out (or two-factor still owed): to the sign-in page, coming back here. Signed in: fetches the client's document, checks the redirect URI, PKCE, scope and resource, and shows the consent page |
| `POST /oauth/consent` | The answer. Same-origin only, single-use, and only by the member the page was shown to. Allow: back to the client with `code`, `state` and `iss`. Deny: `access_denied` |
| `POST /oauth/token` | `authorization_code` and `refresh_token` grants, form-encoded only |
| `POST /oauth/revoke` | Token revocation (RFC 7009): revokes the whole grant the token belongs to |

Errors before the redirect URI is known to be the client's own are shown
on an error page and never sent to the redirect URI (OAuth 2.1, 4.1.2.1).

**Same-origin, for the answer:** `Origin` must be this server. `Origin:
null` passes only with `Sec-Fetch-Site: same-origin`, and with no `Origin`
at all `Sec-Fetch-Site: same-origin` decides alone. Anything else gets a
403. The pages' referrer policy is `same-origin`, so browsers send the real
origin: under `no-referrer` they send `Origin: null` even to the page's own
origin (Fetch, "append a request Origin header"). Chromium was seen doing
both on 2026-12-18, with a local page that copied these headers. If a
browser or an extension forces `no-referrer` and the browser does not send
`Sec-Fetch-Site` either, the answer is refused: it fails closed.

## What it guarantees

**The client's document (CIMD) and the SSRF guard** (`ssrf.rs`, `cimd.rs`):
- The document is fetched only after the member is signed in, so a
  signed-out visitor can never make the server fetch anything.
- https only. The URL reader refuses user info, fragments, backslashes, bad
  escapes, dot segments and odd IPv4 spellings (`127.1`, `0x7f.0.0.1`).
- The name is resolved once. Every address must be public: never loopback,
  private, CGNAT, link-local (cloud metadata), documentation, multicast,
  NAT64, 6to4 or unique-local, with IPv4-mapped addresses judged as IPv4.
  A name with one public and one private address is refused. The
  connection goes to exactly the checked addresses, so DNS rebinding has no
  window.
- TLS with the web's public roots, and SNI and the certificate checked
  against the name.
- One GET with no cookies or credentials. Redirects are refused, wherever
  they point.
- Status 200 and a JSON media type only. The body is capped at 5 KB while
  it streams, whatever Content-Length says. One 5 second deadline covers
  DNS, connecting and reading. At most four fetches run at once.
- The document's `client_id` must equal the URL it came from. It must be a
  public client (`none`, no secret), list 1 to 20 redirect URIs (https, or
  http to a loopback address), and allow the `code` response type and the
  `authorization_code` grant.
- A good document is kept in memory for its `Cache-Control` max-age (5
  minutes when it says nothing, an hour at most); failures are never kept.
- The consent error page never shows what happened below HTTP: a private
  address a name resolved to, DNS, connect and TLS errors, and timeouts all
  read "Crewline could not reach the app's description at <host>." The
  detail goes to the server's log. So a signed-in member cannot use the
  page to map the server's network. An HTTP answer (status, redirect,
  media type, size) is still shown. How long the page takes is not hidden:
  a closed port answers sooner than a filtered one.

**Redirect URIs:** matched exactly, by string. Only a loopback http URI
matches on any port, with host, path and query still exact (RFC 8252). A
non-loopback redirect URI must also be on the client id's own origin
(`same_origin_redirects`, on by default), so a document on one site cannot
send people to another.

**Codes and tokens** (`secrets.rs`, `service.rs`):
- Every secret is 256 random bits, shown once, stored only as its SHA-256.
  Prefixes tell them apart before any lookup: `crwo_` access, `crwr_`
  refresh, `crwc_` code, `crwq_` consent page. Personal tokens keep `crw_`.
- PKCE S256 is required; `plain` is refused.
- A code lives 2 minutes and is burnt on its first use, whatever happens.
  A code used twice revokes the grant its first use made.
- A code is bound to its client, redirect URI, PKCE challenge, member and
  resource.
- Access tokens live 1 hour. Refresh tokens rotate on every use and lapse
  after 30 days unused. A refresh token used a second time revokes the
  whole grant, so whoever holds the newer one is cut off too.
- One exception, for a client racing itself (two of its workers refreshing
  at once, or a retry): the same refresh token again within
  `refresh_reuse_grace` (30 seconds) of its rotation, from the same client,
  while the token that rotation issued is still unused, is refused with
  `invalid_grant` but revokes nothing. The first request's tokens keep
  working. The cost: a thief who uses a copied token first, and wins the
  race inside the window, is not caught by reuse detection. Set the window
  to zero to turn it off.
- Every token is bound to `https://<server>/mcp` (resource indicators). A
  request naming another resource gets `invalid_target`, and
  `verify_access_token` refuses a token presented anywhere else.

**Scopes:** `read` and `write` (write includes read); `offline_access` is
accepted and ignored; no scope asks for both. The member can grant less
than asked. A refresh can narrow the access token, never widen it.

**Grants:** one per member and connection. Revoking one, or all of one
member's, leaves everyone else connected. A disabled or deleted member's
tokens stop at once, before any revoke.

**The log** (plan, section 5): a grant made and a grant revoked are
`api_token` events (`created`, `updated`), with the grant's id as the
entity id, never with a secret or a secret's hash. Consent pages, codes,
token rotation and "last used" are sign-in churn and are not logged. The
oauth tables are not content (`oauth::NOT_CONTENT`), so they are never
synced or exported, and the completeness test skips them. `NOT_CONTENT`
lists them in a safe delete order (`oauth_request`, `oauth_code`,
`oauth_token`, `oauth_grant`): codes and tokens point at grants, so a
strip that empties them in that order works with foreign keys on.

**The pages:** no framing, no caching, no referrer to any other site
(`Referrer-Policy: same-origin`; the redirect to the client carries
`no-referrer`), nothing loaded from anywhere, and a content security
policy whose `form-action` allows only this server and the redirect URI's
origin. One exception: CSP cannot name an IPv6 address, and browsers drop
a source such as `http://[::1]:5555`, which would block the redirect after
Allow. So for a redirect URI on an IPv6 literal (a native app's
`http://[::1]` loopback) `form-action` names the scheme instead: `http:`,
or `https:` for an https one.
On those pages only, it no longer limits where a form could post.
Claude Code uses `localhost` and `127.0.0.1`, which keep the exact origin.

## Settings

`OAuthConfig::new(public_url)` gives the defaults; the server may change
them before building the engine.

| Field | Default | What |
|---|---|---|
| `code_ttl` | 2 minutes | An authorization code's life |
| `request_ttl` | 10 minutes | How long a consent page can be answered |
| `access_ttl` | 1 hour | An access token's life |
| `refresh_ttl` | 30 days | A refresh token's life unused; each refresh starts it again |
| `refresh_reuse_grace` | 30 seconds | A client's own refresh race in this window is refused without revoking the grant; zero turns it off |
| `same_origin_redirects` | on | A non-loopback redirect URI must share the client id's origin |
| `client_hosts` | any | Only client ids on these hosts, for example `["claude.ai"]` |

## Hooks for the integration wave

The engine owns none of these; each names who fills it.

**Server slice:**
- Implement `oauth::SignInGate`: `session()` returns `SignedIn` only for a
  fully signed-in, active member (two-factor done), `NeedsTwoFactor` while
  the second factor is owed. `sign_in_url(next)` returns the sign-in page,
  which must come back to `next` (always a path starting
  `/oauth/consent?`) and accept only same-origin paths there.
- At start, on a server whose public address is https, build
  `OAuthEngine::new(OAuthConfig::new(public_url)?, services, gate, link,
  FetchPolicy::strict())`, with `services` returning `app.service()`. Merge
  `oauth::routes(engine)` into the server's router. On a LAN host or plain
  http, don't build it (it refuses anyway).
- Let `oauth::is_open_on_server(method, path)` through the server's guard
  with no session, token or CSRF check: the pages and endpoints do their
  own checks.
- Apply section 10's limits to `/oauth/token` and `/oauth/revoke`: the
  failed-token budget and per-address limits, with Anthropic's connector
  ranges as one group that is never banned.
- Inside the command that disables or removes a member, call
  `oauth::service::revoke_for_user(w, link, user_id, reason)`. Tokens of a
  disabled member already stop working, so this is for the record and the
  ApiToken rows.
- In "Revoke every API token and calendar link" (D19), call
  `oauth::service::revoke_all(w, link, reason)` in the same command.

**ai slice:**
- At /mcp, with no token or a refused one, answer 401 with
  `WWW-Authenticate: engine.www_authenticate(refusal)`; Claude starts
  sign-in only from a 401.
- If `oauth::is_access_token(bearer)`, check it with
  `engine.verify_access_token(conn, bearer, &engine.config().mcp_url)` on
  every call and again inside each write transaction. Act as
  `grant.actor(Via::Mcp)`; its agent is the connection's name ("Claude
  (claude.ai)"), so the AI badge shows. Call `engine.note_used(svc,
  &grant.grant_id)` after serving.
- A read-only grant (`!grant.can_write()`) that tries to write gets 403
  with `WWW-Authenticate: engine.insufficient_scope()`.
- Implement `oauth::ApiTokenLink` on `api_token`: make the row with the
  grant's id as its own id, source `oauth`, channel `http`, and a
  `token_hash` that can never match a bearer token (such as `oauth:` and
  the grant id). Don't log another event: the engine logs the grant. The
  tokens panel's revoke of such a row calls
  `oauth::service::revoke_by_api_token`.
- The Connect Claude screen lists `oauth::list_grants(conn,
  Some(user_id))`; "Disconnect" calls `oauth::service::revoke_grant(w,
  link, grant_id, Some(user_id), reason)`, and an admin's revoke passes
  `None`. The screen and `docs/MCP.md` now point Team and Enterprise
  owners to OAuth (M6's cleanup).

**Integration:**
- Steps 10 and 11 are comment-only placeholders here
  (`0010_lan_placeholder.sql`, `0011_sync_placeholder.sql`); put the LAN
  and sync branches' real files in their place. OAuth stays step 12.
- `features::not_content_tables()` already includes `oauth::NOT_CONTENT`.
  If the server keeps the engine on `App`, add an `oauth` field to
  `SliceState`.
- Imported bundles (section 10) delete every row of `oauth_request`,
  `oauth_code`, `oauth_token` and `oauth_grant`, in that order (the order
  of `oauth::NOT_CONTENT`), as they do every other token. A restore keeps
  them; "Revoke every API token" then covers them.
- Exports and the sync feed leave the oauth tables out (they are not
  content, and api_token events are not on the sync allow-list).
- `Cargo.toml`: `tokio-rustls` is pinned to `=0.26.6`, as on the LAN
  branch. `sha2` is `=0.11.3` here and on the ai and calendar branches, but
  `=0.10.9` on the server branch; pick one at merge.

## Tests

`cargo test -p crewline-core --test oauth_flow --test oauth_metadata --test oauth_ssrf`

- A fake client host serves metadata documents over real TLS on
  127.0.0.1, with a throwaway root. Only the SSRF guard's test override
  reaches it: the `oauth-test-override` feature, turned on only by the
  core's dev-dependency on itself, allows one exact loopback socket
  address, trusts one extra root, and answers chosen names from a list
  instead of DNS. Those answers still pass the address check, so the tests
  can show that names resolving to private addresses are refused. A shipped
  build has none of this.
- `oauth_metadata.rs`: both metadata documents, the 401 and 403 headers, the
  refusal to run off public HTTPS, and the open paths.
- `oauth_flow.rs`: the whole flow for a web and a native client, sign-in
  before any fetch, consent (origin, `Origin: null`, owner, single use,
  deny), PKCE failures, code reuse and expiry, redirect mismatches, an
  IPv6 loopback redirect and its CSP, client host limits, scopes and
  resource indicators, refresh rotation, reuse detection and a client's
  own refresh race, revocation, per-member grants and disabled members, AI
  changes logged under the member, the oauth tables emptied in
  `NOT_CONTENT` order with foreign keys on, an error page that does not
  map the network, and no secret in the log, op receipts or tables.
- `oauth_ssrf.rs`: private and special addresses, names resolving to them,
  redirects (also to allowed addresses), oversized bodies with and without
  Content-Length, status, media type, the deadline, and TLS roots and
  names.

## Live test (needs a public server)

The owner runs this once the integration wave has wired the hooks, on a
server with a public https address on port 443 (claude.ai connects from
Anthropic's servers, so a LAN address cannot work).

1. Check discovery from outside:

   ```bash
   curl -s https://<server>/.well-known/oauth-protected-resource/mcp
   curl -s https://<server>/.well-known/oauth-authorization-server
   curl -si -X POST https://<server>/mcp | grep -i www-authenticate
   ```

   The first shows `"resource":"https://<server>/mcp"`; the second
   `"client_id_metadata_document_supported":true` and no
   `registration_endpoint`; the third a 401 with `resource_metadata=`.
2. **claude.ai:** add a custom connector with `https://<server>/mcp`, no
   client ID. Connect, sign in to Crewline (with two-factor), Allow. Ask
   Claude to list your projects, then to create a task. In History the
   task shows your name and the AI badge.
3. **Read only:** disconnect, connect again and untick "Also let it make
   changes". Asking for a change must be refused (a 403 with
   `insufficient_scope`), and reading must still work.
4. **Claude Code:** `claude mcp add --transport http crewline
   https://<server>/mcp`, then `/mcp` and authenticate. The consent page
   shows the loopback warning. Ask it to list projects.
5. **Team or Enterprise:** the Owner adds the connector once; two members
   each connect and sign in. Each one's AI changes carry their own name.
   Revoke one member's connection (admin page, or their own Connect
   Claude screen): that member's Claude gets "sign in again", the other's
   keeps working.
6. **Revocation and refresh:** leave a connection idle over an hour (the
   access token expires) and use it again: it works without a new sign-in.
   Disable a member: their Claude stops at once.
7. **Audit:** the audit page shows one api_token "created" per connection
   and one "updated" per revocation, and the log holds no token.
8. Write down the results, with the date and the Claude app versions, in
   this file, and flip the reach table's OAuth cells (11.2) only for what
   passed.

Before release: an outside security review covers OAuth (M6, S2).
