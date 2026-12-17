# Offline copies and offline edits: the build spec (S1 and S2)

This page is what S1 (read-only offline copies) and S2 (offline edits) build.
It turns the plan's rules into tables, endpoints, files, functions and tests.
The plan is `~/dhiva-labs/notes/team-planner-plan.md`; section numbers below
are the plan's (2.4, 2.5, 2.8, D15, D17, D19 to D22, 4, 5, 8, 9.5, 9.6, 10,
11.3, 11.5 and the S1 and S2 milestones in 13). Where this page and the plan
differ, the plan wins and this page is fixed.

It is written against the groundwork commit `2a78e20` and the branches as
they stood on 2026-12-18 at the commits below (re-checked that day against
each branch's head). Facts from branches that are not merged yet are marked
with the branch and commit:

| Branch | Commit | What this page relies on |
|---|---|---|
| `feat/server` | `2a5ddba` | `instance.epoch_counter` and `epoch_nonce` (step 4); `credential`, `session`; `server::crypto::{new_token, sha256_hex, token_shape_ok, verify_password, totp_check}` (`crypto.rs`); the sign-in limiter (`limiter.rs`) and hash cap; the server guard's open list, `server::guard::open_route`; setup Step 1 (`routes_setup::import_workspace`, setup token in `X-Setup-Token`); `server::auth::lookup` for sessions; `server::service::set_disabled(w, user_id, disabled)` |
| `feat/moves` | `7cb9b5a` | `instance.lock`, `moved_to`, `locked_at` (step 5); `moves::lock_state` and `moves::check_write`, which refuse every write under any lock reason; `moves::service::{lock, unlock}`; `moves::bundle::export_bundle(svc, actor, dir, out, moved_to)`, which locks as `moved` unless the file is already locked; `<data>/teams.json` and `moves::teams::Team`; `moves::import_desktop(lock, bundle)`, which imports into the server's existing file |
| `feat/team` | `e73ada8` | the live `Hub` at `app.slices.team.live` (`team::live`, with `Msg::Change` and `Msg::Reload`) and `team::live::epoch(c)`; `team::revert(w, event_id, batch, confirm) -> RevertOutcome`; `team::service::comments::add(w, task_id, body)`; `team::service::board::{place, set_watching}`; the `notification` table |
| `feat/schedule` | `38e0c89` | `schedule::service::{push_from, set_dates, shift, add_dependency, update_dependency, remove_dependency, take_baseline}` with `ShiftInput`, `NewDependency`, `NewBaseline` (`service.rs`); the `/api/schedule/...` routes |
| `feat/ai` | `bc54183` | `ai::mcp::CrewlineMcp` (`stdio`, `http`), `ai::http::check_http_token`, `ai::tools::call` and its tool names, the `task_fts` table and its triggers (step 9) |
| `feat/calendar` | `2c6b406` | the Google tables (step 8); `calendar::google::push::disconnect(svc, &app.slices.calendar.google, kind, link_id, why)` |
| `feat/lan-engine` | `c63095d` | step 10 (`0010_lan.sql`: `sealed_at`, `sealed_seq`, `highest_epoch_seen`, `lock_proof`, ...); `lan::identity` (the signed hello and moved-to notice, `verify_hello`, `verify_moved_to`, `Epoch::compare`); `lan::pin::{CaPin, PinnedVerifier}`; `lan::tls::TlsManager::leaf_spki_sha256`; `lan::LanState::answer(nonce)` (section 1.1) |
| `feat/oauth` | `9055433` | step 12 is `0012_oauth.sql`, with comment-only placeholders for steps 10 and 11 (section 1); its HTTPS client is hyper with tokio-rustls and webpki-roots (section 7.3) |

## 1. Shape: a seventh slice

Sync is built as a seventh slice, `sync`, under the rules of
[SLICES.md](SLICES.md). It starts after the six slices and L1 are merged.

| | |
|---|---|
| Schema steps | `crates/core/migrations/0011_sync.sql` (S1) and `0012_sync_edits.sql` (S2). Step 10 is L1's (`0010_lan.sql`). See the note on step 12 below. |
| Rust | `crates/core/src/features/sync/` (both sides), `crates/cli/src/slices/sync.rs` |
| UI | `ui/src/features/sync/` (with its own `styles.css`) |
| Desktop shell | `desktop/src/copies.js` (the copy windows), `desktop/test/copies.test.js` |
| Tests | `crates/core/tests/sync_*.rs`, `ui/e2e/sync.spec.ts` |
| Test ports | 47220 to 47229 (a reviewer uses 47230 to 47239) |
| Route prefixes | `/api/sync/v1/...` on an authority; `/api/sync/local/...` on the desktop app's own listener; `/api/sync/view/...` on a copy-view listener |
| `NOT_CONTENT` | `device`, `import_link` (S1); `sync_client`, `sync_hold` (S2) |

**Step numbers, and the clash at 12.** `feat/oauth` (`9055433`) already
registers step 12 as `0012_oauth.sql` (OAuth for `/mcp`, M6), with
comment-only placeholders `0010_lan_placeholder.sql` and
`0011_sync_placeholder.sql`, so `migrate::STEPS` stays contiguous on that
branch.
- **Step 11 is sync's.** S1 deletes `0011_sync_placeholder.sql` and adds
  `0011_sync.sql` in its place, keeping `Step { version: 11, name: "sync" }`.
  A database that ran the placeholder is at version 11 with nothing in it,
  so the integration wave must merge S1 before any build that ran oauth's
  placeholder ships. No release does that, because M6 and S1 ship in the
  same 1.0 (D14).
- **S2's step cannot also be 12.** Whichever of oauth and S2 lands second
  renumbers. M6 lands before S2, so S2's file most likely becomes
  `0013_sync_edits.sql`, `Step { version: 13, name: "sync_edits" }`. The SQL
  in 4.2 does not depend on its number: it was checked to apply after
  oauth's step 12 (4.1). This page keeps calling it step 12 and
  `0012_sync_edits.sql`, as the brief does; read "the S2 step" wherever it
  says so.

Shared files sync touches, each additively and named in the slice's summary:

| File | Change |
|---|---|
| `crates/core/src/features/mod.rs` | `pub mod sync;`, `sync::State` in `SliceState`, `.merge(sync::routes())`, `sync::is_open`, `sync::NOT_CONTENT` |
| `crates/core/src/db/migrate.rs` | step 11 (replacing oauth's placeholder line) and the S2 step |
| `crates/core/src/service/fields.rs` | `BOOKKEEPING` gains `row_seq` and `access_version`; `WORKSPACE` gains `offline_copies` (Text) and `offline_max_days` (Int) |
| `crates/core/src/service/mod.rs` | S2: `W` gains `origin_device_id`, `client_at` and `copy: CopyMode` (appended fields), `W::event` writes the two new columns, `prune_receipts` keeps receipts of live devices, and `Service::sync_command` (section 12.6) |
| `crates/core/src/service/task.rs` | S2: `NewTask` gains `id: Option<String>`; `create` uses it when given, and in a working copy gives `number` a negative placeholder instead of calling `next_number` (section 12.8) |
| `crates/core/src/service/query.rs` | S2: a task whose `number` is below 1 shows `key` null and `provisional_key` `WEB-•3f2a`; a negative number never reaches an answer |
| `crates/core/src/api/actor.rs` | `AppKind::Copy`: on a copy-view listener the actor is the copy's person (`replica_meta.user_id`), `via = app` |
| `crates/core/src/ops/backup.rs`, `restore.rs` | nothing new: a test proves `replicas/`, `outbox/` and `sync/` are never in an archive, and that a replica is refused |
| `crates/cli/src/slices/server.rs` | `crewline admin list-devices` and `revoke-device <id>`, calling `sync::authority::device` |
| `crates/cli/src/slices/ai.rs` | `crewline mcp --team <instance_id>`, calling `sync::client::bridge::run` |
| server slice: `features/server/guard.rs` | `open_route` gains the four open sync paths (6.5); every other `/api/sync/v1/` path skips the session check and goes to sync's own extractors |
| server slice: `features/server/service.rs` | `set_disabled(w, user_id, true)` calls `sync::authority::device::revoke_for_user(w, user_id, "disabled")` in the same transaction |
| server slice: setup Step 1 | the "Send from the Crewline app" box: makes and shows the import link (section 10.1) |
| `features/lan` (wave 2) | sync's hello reads the authority's `lan::LanState`; until wave 2 keeps one on `App`, sync makes its own (1.1) |
| server slice: Admin page and My account | render `<DevicesPanel scope="all" />` and `<DevicesPanel scope="mine" />`; Admin → Workspace renders `<OfflineCopiesPolicy />` |
| `ui/src/components/Shell.tsx` | the copy banner, the "Changes to review" badge (`<SyncHeader />`) and, in S2, `<PendingBadge>` on task rows |
| `ui/src/components/SettingsPage.tsx` | Settings → This computer → `<OfflineCopiesPanel />` |
| `desktop/src/main.js` (moves) | requires `copies.js` and hands it the core's `sync.*` messages |

### 1.1 What sync takes from L1, and the hello

L1 (`feat/lan-engine` `c63095d`) built the instance key, the signed hello,
the signed moved-to notice and CA pinning. Sync calls them and never
rebuilds them. Where L1's code and this page differ, L1's code wins and this
page is fixed.

**What L1 built, and sync uses:**

- **L1's hello** is `GET /api/instance?nonce=<32 bytes, base64url>`, open.
  It answers L1's `lan::identity::InstanceAnswer`:

  ```json
  {"protocol": 1, "instance_id": "0193f1c2-...", "epoch": {"counter": 3, "nonce": "b5c1e2f04a9d"}, "public_key": "<Ed25519 public key, base64url>", "ca_display": "3F2A 91C0 ...", "hello": {"context": "crewline hello v1", "instance_id": "0193f1c2-...", "epoch": {"counter": 3, "nonce": "b5c1e2f04a9d"}, "nonce": "<the device's nonce>", "public_url": "https://team.example.com", "public_key": "<base64url>", "signature": "<Ed25519, base64url>"}}
  ```

  - In `hello`, `public_url` is present where the authority has one, and
    `leaf_key_sha256` (base64url) where it has built-in TLS. Each is left
    out otherwise.
  - `protocol` is the hello's own version (`identity::PROTOCOL`), not the
    sync protocol.
- **The signed bytes** are `lan::identity::hello_message(HELLO_CONTEXT,
  nonce, instance_id, epoch, binding)`. That is a u32 big-endian
  length-prefixed context, then the 32-byte nonce, then length-prefixed
  fields, with presence bytes for `public_url` and the leaf key (D17). Sync
  never builds these bytes itself.
- **`lan::identity::verify_hello(&SignedHello, &HelloCheck) ->
  Result<VerifiedHello, IdentityError>`.** `HelloCheck` is `{nonce,
  connected_url, seen_leaf_sha256, expected_key, expected_instance_id}`. It
  checks the context, the stored key, the signature, the nonce, the instance
  and the address binding:
  - on a LAN, the signed leaf key must equal the leaf this connection saw
  - elsewhere, the signed `public_url` must equal the connected origin
    (`same_origin`)

  It does **not** compare epochs. The engine does that with
  `Epoch::compare(&max_epoch) -> EpochOrder {Higher, Lower, Same,
  TwoClaims}` (9.1).
- **`lan::identity::verify_moved_to(&MovedToNotice, &stored_key,
  instance_id)`**, and `InstanceKey::sign_moved_to(instance_id, epoch,
  new_address)` on the authority.
- **Pinning:** `lan::pin::CaPin::{from_b64url, to_b64url}`,
  `PinnedVerifier::new(pin)`, its `client_config() -> rustls::ClientConfig`
  and `last_leaf()`, and `lan::pin::spki_sha256(&cert)`.
- **`lan::LanState { key, info, tls }`** and `LanState::answer(&nonce) ->
  InstanceAnswer`.
- **Not used by sync:** `lan::client::{get, fetch_hello}`. They are GET only,
  one request per connection, capped at 256 KiB and 5 s. That suits joining
  and fencing, but not sync's POSTs, the NDJSON snapshot, the SSE poke or
  the upload. Sync has its own transport (7.3).

**What sync adds: `POST /api/sync/v1/hello`.** The plan names this route
(2.8, and section 10's open routes), and has the authority state its sync
protocol range in the hello (9.5). L1 did not register it, and no branch
does, so sync registers it, in `authority/hello.rs`.

- Request: `{"nonce": "<32 bytes, base64url>"}`, in the body, not the URL.
- 200:

  ```json
  {
    "instance": {"protocol": 1, "instance_id": "0193f1c2-...", "epoch": {"counter": 3, "nonce": "b5c1e2f04a9d"}, "public_key": "<base64url>", "hello": {"context": "crewline hello v1", "instance_id": "0193f1c2-...", "epoch": {"counter": 3, "nonce": "b5c1e2f04a9d"}, "nonce": "<the device's nonce>", "public_url": "https://team.example.com", "public_key": "<base64url>", "signature": "<base64url>"}},
    "sync_protocols": {"min": 1, "max": 2},
    "app_version": "1.0.0",
    "moved_to": null
  }
  ```

- `instance` is exactly `LanState::answer(&nonce)`, unchanged.
- `sync_protocols` and `app_version` are not signed. TLS covers them, and a
  wrong range can only stop sync.
- `moved_to` is null or L1's signed `MovedToNotice`. It is present when the
  `instance` row has `lock` `moved` or `relocated`, or `sealed_at` set, and
  `moved_to` names an address. The device checks it with `verify_moved_to`
  against its stored key before following it (9.1).
- 400 `invalid` for a nonce that is not 32 bytes. No other error: the route
  is open, takes no credential, and answers on a locked or sealed authority,
  which is how devices learn where it went. A retired LAN listener (2.6),
  which answers only the signed hello and one notice page, must pass this
  route too (a contract with wave 2).
- **Where the `LanState` comes from.** Wave 2 keeps one per authority for
  L1's `/api/instance`, and sync uses it once it exists. Until then, and on
  a standalone server where wave 2 made none, `sync::State` builds one on
  first use and keeps it in a `OnceLock<Arc<LanState>>`:
  - the key from `InstanceKey::load_or_create(&app.dir)`
    (`<data>/lan/instance.key.pem`)
  - `info` from the `instance` row (`instance_id`, `epoch_counter`,
    `epoch_nonce`) and the server's `public_url`
  - `tls: None`, because Caddy or nginx terminate TLS there

  Before each answer the handler re-reads the `instance` row into
  `info`, so a restore's new epoch is served at once.
- The key must travel in backups (9.6 of the plan: the secrets part holds
  the instance key). That is L1's and the server's to wire.

**Teams on this computer.** `moves::teams::Team` gains these fields, each
with `#[serde(default)]`. Wave 2 and sync add the same fields; whichever
lands first adds them.
- `instance_id`
- `instance_key`: the Ed25519 public key, base64url
- `ca_sha256`: `CaPin::to_b64url`, LAN only
- `max_epoch`: `{counter, nonce}`
- `addresses`: every address the team has used
- `last_hello`: the latest verified `SignedHello`, kept as proof for
  fencing (2.7)

**Trust on first use.** A LAN team stores its key when it is joined (L1's
invite carries the CA pin and the instance id). A team on a public server,
joined through the moves window, has no `instance_key` yet. Turning on a
copy then fetches `POST /api/sync/v1/hello` over normal webpki TLS, checks
it with `expected_key: None`, and stores its key only after the sign-in
form has shown the team's name and address. That is trust on first use
over a valid certificate, as a browser does. From then on every hello must
verify against the stored key.

## 2. Words

| Word | Meaning |
|---|---|
| authority | the server, LAN box or desktop host that holds the team's real file (2.5) |
| device | one computer that keeps an offline copy of one team; a `device` row on the authority |
| copy, confirmed copy | `replicas/<instance_id>.db`: only rows and events the authority confirmed |
| working copy | S2: `replicas/<instance_id>.working.db`, made from the confirmed copy only while commands are pending |
| outbox | S2: `outbox/<instance_id>.db`, the only home of pending edits |
| cursor | `{instance_id, epoch, seq, event_id}`: how far the confirmed copy has read the authority's log |
| level | `off`, `read_only` or `read_edit`: what this computer keeps (the person's choice, capped by the policy) |
| engine | the copy engine inside the desktop app's `crewline serve --desktop`, one worker per team with a copy |
| copy view | the read-only (S1) or editable (S2) window onto a copy, served by the engine on its own 127.0.0.1 port |

## 3. Module map

```text
crates/core/src/features/sync/
  mod.rs          routes(), is_open(), NOT_CONTENT, State { engine: Option<client::engine::Engine> }
  protocol.rs     every wire type below, shared by both sides (serde); PROTOCOL = 1 in S1, 2 in S2; MIN_PROTOCOL = max(1, PROTOCOL - 1)
  error.rs        SyncError { status, code, message, extra } -> the sync error body (section 6.2)
  authority/
    mod.rs        the /api/sync/v1 routes
    hello.rs      POST /api/sync/v1/hello: lan_state(app), answer() (section 1.1)
    auth.rs       extractors: DeviceCaller (device token), SyncCaller (device token or session), ImportCaller, ApiTokenCaller
    level.rs      copy_level(c, user_id) -> Level; why_not(c, user_id) -> Option<Reason>
    feed.rs       FEED_TABLES, FEED_EVENT_TYPES, row_json(), event_json(); the copy filter (section 5)
    device.rs     sign_in(), check(), touch(), revoke(), revoke_for_user(), list()
    snapshot.rs   stream(app, device) -> impl Stream<Item = Bytes> (one read transaction)
    pull.rs       pull(c, device, req) -> PullResponse; check_cursor()
    poke.rs       the device SSE stream on the team Hub
    import_link.rs make(), upload(), status() (section 10.1)
    push.rs       S2: push(), run_one(), check_base(), preview_hash()
    holds.rs      S2: list(), resolve()
    preview.rs    S2: preview(c, actor, cmd) in a rolled-back transaction
    commands.rs   S2: the command catalogue (section 12.1): name -> (versions, args parser, runner)
  client/
    mod.rs        the /api/sync/local routes
    engine.rs     Engine, TeamWorker: hello, snapshot, pull, poke, push, back-off, reachability
    settings.rs   sync/<instance_id>.json (section 7.2)
    keyring.rs    SecretStore, KeyringStore, SessionStore, FileStore, probe()
    transport.rs  trait Transport; HttpTransport (hyper + tokio-rustls, section 7.3); LeafBound; InProcess (tests: an axum Router)
    replica.rs    build_schema(), apply_snapshot(), apply_page(), swap(), open_read()
    validate.rs   checks every incoming line and page before it touches SQLite
    view.rs       start_view(), the copy-view guard, status, the S1 write refusal, the S2 write intercept
    archive.rs    archive_copy(), export_lost(), purge_old_archives()
    pending.rs    export_pending() (JSON and a readable list)
    moves.rs      move_and_keep_synced_copy(), link_this_computer()
    bridge.rs     crewline mcp --team
    outbox.rs     S2: Outbox (synchronous = FULL), enqueue(), next_batch(), record_result(), renumber()
    working.rs    S2: ensure(), run_local(), rebuild(), discard()
    commands.rs   S2: from_rest(method, path, body) -> Option<Command>; to_set_ops()
    undo.rs       S2: the Ctrl+Z stack and inverse commands
    fault.rs      test-only kill points (cfg(debug_assertions)), read from CREWLINE_SYNC_FAULT
```

`protocol.rs` is the one place a wire shape is written down; both sides
use it, and `tests/sync_protocol.rs` checks every example in this page
against it.

## 4. Schema

### 4.1 Step 11, `0011_sync.sql` (S1)

Step 11 uses only tables from steps 1 to 3 and its own. Its order matters.
The updated_at triggers are recreated before the backfill, or the backfill
would rewrite every row's `updated_at`.

```sql
-- Crewline schema step 11: offline copies, read-only (S1; docs/dev/SYNC.md). Sync slice only.

-- 1. row_seq: the seq of the event that last changed the row (plan, section 4).
ALTER TABLE workspace  ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE user       ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE project    ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE task       ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE label      ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE membership ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE dependency ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE comment    ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE baseline   ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE holiday    ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;

-- 2. access_version (plan, section 8): goes up on any change of role,
-- membership, guest status, sign-in or disabling. Bookkeeping, never logged.
ALTER TABLE user ADD COLUMN access_version INTEGER NOT NULL DEFAULT 1;

-- 3. The workspace policy (D20). Logged workspace fields.
ALTER TABLE workspace ADD COLUMN offline_copies TEXT NOT NULL DEFAULT 'members_choose'; -- not_allowed | read_only | members_choose; checked in code
ALTER TABLE workspace ADD COLUMN offline_max_days INTEGER;                              -- NULL: no courtesy lock

-- 4. updated_at triggers: recreated so that stamping row_seq or bumping
-- access_version never rewrites updated_at. Must come before the backfill.
DROP TRIGGER workspace_updated_at;
CREATE TRIGGER workspace_updated_at AFTER UPDATE ON workspace FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE workspace SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER user_updated_at;
CREATE TRIGGER user_updated_at AFTER UPDATE ON user FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq AND NEW.access_version IS OLD.access_version
  BEGIN UPDATE user SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER project_updated_at;
CREATE TRIGGER project_updated_at AFTER UPDATE ON project FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE project SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER task_updated_at;
CREATE TRIGGER task_updated_at AFTER UPDATE ON task FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE task SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER label_updated_at;
CREATE TRIGGER label_updated_at AFTER UPDATE ON label FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE label SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER membership_updated_at;
CREATE TRIGGER membership_updated_at AFTER UPDATE ON membership FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE membership SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER dependency_updated_at;
CREATE TRIGGER dependency_updated_at AFTER UPDATE ON dependency FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE dependency SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER comment_updated_at;
CREATE TRIGGER comment_updated_at AFTER UPDATE ON comment FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE comment SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER holiday_updated_at;
CREATE TRIGGER holiday_updated_at AFTER UPDATE ON holiday FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE holiday SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER baseline_updated_at;
CREATE TRIGGER baseline_updated_at AFTER UPDATE ON baseline FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE baseline SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;

-- 5. Backfill, once: the newest event naming each row; 0 when none does.
UPDATE workspace  SET row_seq = COALESCE((SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'workspace'  AND e.entity_id = workspace.id), 0);
UPDATE user       SET row_seq = COALESCE((SELECT max(e.seq) FROM activity_event e WHERE e.entity_type IN ('user', 'user_access') AND e.entity_id = user.id), 0);
UPDATE project    SET row_seq = COALESCE((SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'project'    AND e.entity_id = project.id), 0);
UPDATE task       SET row_seq = COALESCE((SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'task'       AND e.entity_id = task.id), 0);
UPDATE label      SET row_seq = COALESCE((SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'label'      AND e.entity_id = label.id), 0);
UPDATE membership SET row_seq = COALESCE((SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'membership' AND e.entity_id = membership.id), 0);
UPDATE dependency SET row_seq = COALESCE((SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'dependency' AND e.entity_id = dependency.id), 0);
UPDATE comment    SET row_seq = COALESCE((SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'comment'    AND e.entity_id = comment.id), 0);
UPDATE baseline   SET row_seq = COALESCE((SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'baseline'   AND e.entity_id = baseline.id), 0);
UPDATE holiday    SET row_seq = COALESCE((SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'holiday'    AND e.entity_id = holiday.id), 0);

CREATE INDEX workspace_row_seq  ON workspace(row_seq);
CREATE INDEX user_row_seq       ON user(row_seq);
CREATE INDEX project_row_seq    ON project(row_seq);
CREATE INDEX task_row_seq       ON task(row_seq);
CREATE INDEX label_row_seq      ON label(row_seq);
CREATE INDEX membership_row_seq ON membership(row_seq);
CREATE INDEX dependency_row_seq ON dependency(row_seq);
CREATE INDEX comment_row_seq    ON comment(row_seq);
CREATE INDEX baseline_row_seq   ON baseline(row_seq);
CREATE INDEX holiday_row_seq    ON holiday(row_seq);

-- 6. From now on every event stamps its row, in the same transaction, from
-- any writer (the service layer, imports, crewline mcp, admin commands).
-- The log itself is not changed: this trigger only reads NEW.
CREATE TRIGGER activity_event_row_seq AFTER INSERT ON activity_event FOR EACH ROW BEGIN
  UPDATE workspace  SET row_seq = NEW.seq WHERE NEW.entity_type = 'workspace'  AND id = NEW.entity_id;
  UPDATE user       SET row_seq = NEW.seq WHERE NEW.entity_type IN ('user', 'user_access') AND id = NEW.entity_id;
  UPDATE project    SET row_seq = NEW.seq WHERE NEW.entity_type = 'project'    AND id = NEW.entity_id;
  UPDATE task       SET row_seq = NEW.seq WHERE NEW.entity_type = 'task'       AND id = NEW.entity_id;
  UPDATE label      SET row_seq = NEW.seq WHERE NEW.entity_type = 'label'      AND id = NEW.entity_id;
  UPDATE membership SET row_seq = NEW.seq WHERE NEW.entity_type = 'membership' AND id = NEW.entity_id;
  UPDATE dependency SET row_seq = NEW.seq WHERE NEW.entity_type = 'dependency' AND id = NEW.entity_id;
  UPDATE comment    SET row_seq = NEW.seq WHERE NEW.entity_type = 'comment'    AND id = NEW.entity_id;
  UPDATE baseline   SET row_seq = NEW.seq WHERE NEW.entity_type = 'baseline'   AND id = NEW.entity_id;
  UPDATE holiday    SET row_seq = NEW.seq WHERE NEW.entity_type = 'holiday'    AND id = NEW.entity_id;
END;

-- 7. access_version follows every access change, from any writer.
CREATE TRIGGER user_access_version AFTER UPDATE OF role, can_sign_in, disabled ON user FOR EACH ROW
  WHEN NEW.role IS NOT OLD.role OR NEW.can_sign_in IS NOT OLD.can_sign_in OR NEW.disabled IS NOT OLD.disabled
  BEGIN UPDATE user SET access_version = access_version + 1 WHERE id = NEW.id; END;
CREATE TRIGGER membership_access_version_insert AFTER INSERT ON membership FOR EACH ROW
  BEGIN UPDATE user SET access_version = access_version + 1 WHERE id = NEW.user_id; END;
CREATE TRIGGER membership_access_version_update AFTER UPDATE OF role, deleted_at, user_id ON membership FOR EACH ROW
  WHEN NEW.role IS NOT OLD.role OR NEW.deleted_at IS NOT OLD.deleted_at OR NEW.user_id IS NOT OLD.user_id
  BEGIN
    UPDATE user SET access_version = access_version + 1 WHERE id = NEW.user_id;
    UPDATE user SET access_version = access_version + 1 WHERE id = OLD.user_id AND OLD.user_id IS NOT NEW.user_id;
  END;

-- 8. Devices: one row per computer that keeps an offline copy (plan,
-- section 8). Not content: never logged as content, synced or exported.
CREATE TABLE device (
  id             TEXT PRIMARY KEY,          -- UUIDv7
  user_id        TEXT NOT NULL REFERENCES user(id),
  name           TEXT NOT NULL,             -- "Ravi's ThinkPad", from the sign-in form
  token_hash     TEXT NOT NULL,             -- SHA-256 hex of the device token
  epoch_counter  INTEGER NOT NULL,          -- the epoch the token is bound to (D17, D19)
  epoch_nonce    TEXT NOT NULL,
  app_version    TEXT NOT NULL,
  sync_protocol  INTEGER NOT NULL,
  offline_level  TEXT NOT NULL,             -- read_only | read_edit: what the person chose; checked in code
  created_at     TEXT NOT NULL,
  signed_in_at   TEXT NOT NULL,             -- the last device sign-in (a re-sign-in keeps the row)
  last_seen_at   TEXT NOT NULL,             -- 30 days after this, the token is expired
  last_seen_ip   TEXT,
  revoked_at     TEXT,
  revoked_by     TEXT,                      -- a user id, 'server-admin' or 'system'
  revoked_reason TEXT                       -- revoked | disabled | made_guest | policy | signed_out
);
CREATE UNIQUE INDEX device_token ON device(token_hash);
CREATE INDEX device_user ON device(user_id, revoked_at);

-- 9. The one-time import link for "Move and keep a synced copy" (2.4, 9.3
-- Step 1): single-use for the upload, 10 minutes; status for 7 days.
CREATE TABLE import_link (
  id                TEXT PRIMARY KEY,       -- UUIDv7
  token_hash        TEXT NOT NULL,          -- SHA-256 hex; the token is only ever after '#'
  created_at        TEXT NOT NULL,
  upload_expires_at TEXT NOT NULL,          -- created_at + 10 minutes
  used_at           TEXT,                   -- the upload started
  status_expires_at TEXT,                   -- used_at + 7 days
  state             TEXT NOT NULL,          -- waiting | uploading | importing | imported | refused; checked in code
  reason            TEXT,                   -- why it was refused, in words
  owner_ready_at    TEXT                    -- the owner set an email and password
);
CREATE UNIQUE INDEX import_link_token ON import_link(token_hash);
```

Why each part is built this way:

- **`row_seq` is stamped by one trigger on the log, not in `W::event`.**
  Every writer of the log reaches it: the service layer, `crewline mcp`,
  admin commands and `moves::import_desktop`. That holds even if a writer
  inserts events without going through `W`.
  - The trigger only reads `NEW`, and the log is never updated or rebuilt.
    Adding a trigger is not a rebuild (`migrate.rs`'s
    `no_step_rebuilds_the_log` still passes), and the whole-schema check
    covers it.
  - The rule it needs: **a command writes the row before the row's event.**
    `task::create` already does this (insert, then `w.event`), and so do
    update, delete and restore.
  - `tests/sync_row_seq.rs::row_seq_matches_log` runs the completeness suite
    and then checks every content row. Its `row_seq` must equal the newest
    seq of an event naming it (`user_access` counts for `user`), or 0 when
    no event does. A command that wrote its event first fails that test.
- **Why the updated_at triggers are recreated.** Stamping `row_seq` is an
  UPDATE that leaves `updated_at` alone, so the old trigger would set it to
  the local time. Each recreated trigger skips an UPDATE that changed
  `row_seq` (and, for `user`, `access_version`). A content UPDATE that
  forgets `updated_at` still gets it, as before.
- **`access_version` is moved by triggers too.** That covers the server's
  role and disable code, team's membership code, imports and admin
  commands, with no contract to forget. It counts changes to role (guest
  status is the role `guest`), `can_sign_in`, `disabled`, and every
  membership insert and every change of its role, removal or person.
- **Bookkeeping columns.** `row_seq` and `access_version` join
  `fields::BOOKKEEPING`, so no event lists them and `log_rules.rs` keeps
  passing. `offline_copies` and `offline_max_days` are logged workspace
  fields: changing the policy writes a `workspace` `updated` event.
- **Rows changed without an event.** Only `project.next_task_number` is
  changed without an event. It is not in the feed (section 5).
- **The contract every writer keeps:** a change to a content row is logged
  with `entity_type` equal to the row's table (`user_access` for a
  person's access fields) and `entity_id` equal to its id. Checked on
  2026-12-18 by reading every `w.event(` in the team, schedule, server,
  moves, calendar and ai branches at their earlier commits (`850534d`,
  `d5fc50a`, `30fb17c`, `debf82a`, `69a755c`, `4fa4f62`). Then every
  `w.event(` added since, up to the heads in the table at the top, and on
  `feat/lan-engine` and `feat/oauth`, was read too:
  - Each content write follows the rule, writing the row before its event:
    moves' first-launch working days, and team's Board followers and
    comment edit and delete.
  - The new non-content events (server's `credential` restore notice,
    oauth's `api_token` grants) name no content row.
  - Moves logs its lock and import under `instance`, which names no content
    row and never reaches a copy.
  - `moves::import_desktop` (`service/import.rs`, `copy_table`) copies the
    content tables first, then the events in seq order, dropping `seq`, so
    the server gives each event a new seq. `row_seq` is one of
    `copy_table`'s shared columns, so a row first arrives with the
    desktop's value. Each imported event then stamps its row with the
    server's new seq. A row that no event names has 0 on both sides.
- Checked on 2026-12-18 with Python's sqlite3 (SQLite 3.46.1), in this
  order:
  - steps 1 to 3 from `2a78e20`
  - steps 4 to 9 from the branch heads in the table at the top
  - L1's step 10 (`c63095d`)
  - this step 11
  - `feat/oauth`'s step 12
  - the S2 step

  Every step applied, with these results:
  - An event stamps its row's `row_seq` and leaves `updated_at` alone.
  - A plain UPDATE still sets `updated_at`.
  - A role change bumps `access_version` (the role UPDATE itself sets
    `updated_at`, as any content change does).
  - A membership insert and a membership role change each bump
    `access_version`.
  - A `user_access` event stamps the person's `row_seq`.
  - The log stays append-only, and VACUUM keeps the seqs and all 18
    triggers.

### 4.2 Step 12, `0012_sync_edits.sql` (S2)

```sql
-- Crewline schema step 12: offline edits (S2; docs/dev/SYNC.md). Sync slice only.

-- One client lineage per copy of the app folder (plan, 2.8, Push).
-- last_device_seq is never pruned, and moves in the same transaction as
-- the command's effect and its op_receipt row.
CREATE TABLE sync_client (
  client_id       TEXT PRIMARY KEY,         -- UUIDv7, made by the device
  device_id       TEXT NOT NULL REFERENCES device(id),
  user_id         TEXT NOT NULL REFERENCES user(id),
  last_device_seq INTEGER NOT NULL DEFAULT 0,
  created_at      TEXT NOT NULL,
  last_push_at    TEXT
);
CREATE INDEX sync_client_device ON sync_client(device_id);

-- A change held for its person (2.8, D21). Settled from any device or a browser.
CREATE TABLE sync_hold (
  id               TEXT PRIMARY KEY,        -- UUIDv7
  user_id          TEXT NOT NULL REFERENCES user(id),
  device_id        TEXT NOT NULL REFERENCES device(id),
  client_id        TEXT NOT NULL,
  device_seq       INTEGER NOT NULL,
  client_op_id     TEXT NOT NULL,
  group_id         TEXT NOT NULL,           -- the first hold's id; later holds on the same field join it
  project_id       TEXT,                    -- for listing; NULL only for workspace-level commands
  command          TEXT NOT NULL,           -- JSON: the command as pushed (cmd, cmd_v, args, base, seen_row_seq, preview_hash, client_at)
  kind             TEXT NOT NULL,           -- field | push_changed | deleted_target; checked in code
  reason           TEXT NOT NULL,           -- the sentence the panel shows
  authority_values TEXT NOT NULL,           -- JSON: per entity and field, base / mine / theirs, and who changed it when
  preview          TEXT,                    -- JSON: the authority's push set, for push_changed and bulk holds
  preview_hash     TEXT,
  created_at       TEXT NOT NULL,
  resolved_at      TEXT,
  resolved_by      TEXT,
  resolution       TEXT,                    -- apply_mine | keep_theirs | discard | restore_and_apply | apply_all | apply_without_conflicts; checked in code
  resolution_op_id TEXT                     -- the client_op_id of the command a resolution ran
);
CREATE UNIQUE INDEX sync_hold_op ON sync_hold(client_op_id);
CREATE INDEX sync_hold_open ON sync_hold(user_id, resolved_at);
CREATE INDEX sync_hold_group ON sync_hold(group_id);

-- op_receipt gains the client lineage (plan, section 4).
ALTER TABLE op_receipt ADD COLUMN client_id TEXT;
ALTER TABLE op_receipt ADD COLUMN device_seq INTEGER;
CREATE UNIQUE INDEX op_receipt_client_seq ON op_receipt(client_id, device_seq) WHERE client_id IS NOT NULL;

-- The two nullable log columns of S2 (plan, section 5). Old events rightly have none.
ALTER TABLE activity_event ADD COLUMN origin_device_id TEXT;
ALTER TABLE activity_event ADD COLUMN client_at TEXT;
```

- **`sync_hold` columns beyond section 4's list:**
  - `client_id`, `device_seq` and `client_op_id`, so a resent command finds
    its hold (section 12.6).
  - `group_id`, for "a later offline command on the same field is held too,
    in the same group".
  - `project_id`, for listing.
  - `preview` and `preview_hash`, for push_changed holds and bulk holds.
  - `resolved_by` and `resolution_op_id`, so a resolution is traceable.
- **Not added:** a column on content tables, or a pending flag on the
  authority. Pending exists only on devices.

### 4.3 What a desktop keeps (never on an authority)

The replica, the working copy and the outbox are separate SQLite files with
their own schemas (sections 7.4 and 12.3). They never run the workspace
migrations' checks: `ops::upgrade::check_open_file` and
`ops::restore::check_hostile` refuse them by mode (`replica`), and
`tests/sync_files.rs::restore_and_import_refuse_replicas` proves it.

## 5. Who may keep a copy, and what it holds

### 5.1 The level

`authority::level::copy_level(c, user_id) -> Level` is the only place that
decides who may keep a copy and at what level. Every device call runs it.

| The person | Level |
|---|---|
| guest (`role = 'guest'`) | none: reason `guest` |
| disabled, or `can_sign_in = 0` | none: reason `disabled` or `no_sign_in` |
| owner, admin or member, policy `not_allowed` | none: reason `policy` |
| owner, admin or member, policy `read_only` | `read_only` |
| owner, admin or member, policy `members_choose` | `read_edit` |

- The policy, "Offline copies on members' computers" (D20), covers
  everyone who may keep a copy: owners and admins as well as members. That
  is the plain reading of section 8 of the plan, and the safer default. It
  is a judgment, listed in section 15.
- The device keeps `min(person's choice, level)`. A level of none on any
  call revokes that device row (`revoked_by = 'system'`, reason
  `made_guest`, `disabled` or `policy`) and answers `copy_not_allowed`
  (section 6.2). The device then offers "Export pending changes" and deletes
  the copy (section 9.4).
- A level that drops to `read_only` keeps the copy. The outbox still
  pushes, and the authority checks every command as usual. New offline
  edits are blocked on the device (2.8).

### 5.2 The copy filter

`authority::feed` is an allow-list. A table, column or entity type that is
not listed here never leaves the authority. Adding one is a protocol change
(section 6.4).

| Table | Columns sent | Rows sent |
|---|---|---|
| `workspace` | `id, name, timezone, working_days, offline_copies, offline_max_days, created_at, updated_at, row_seq` | the one row |
| `user` | `id, workspace_id, name, colour, timezone, role, disabled, created_at, updated_at, deleted_at, row_seq` | every row |
| `project` | every column except `next_task_number` | every row, deleted ones included |
| `task` | every column | every row, deleted ones included |
| `label`, `membership`, `dependency`, `comment`, `baseline`, `holiday` | every column | every row, deleted ones included |

- **Left out of `user`:** `email`, `can_sign_in` and `access_version`.
  `role` and `disabled` go, so an offline copy can grey out what a person
  may not do and mark a disabled assignee. Email stays on the authority (a
  judgment, in the open points).
- **Left out of `workspace`:** `google_calendar` and `google_domain`.
- **Never sent:** `credential`, `session`, `api_token`, `invite`,
  `reset_link`, `feed_token`, `google_client`, `google_link`,
  `google_event`, `oauth_*` (step 12 of `feat/oauth`), `device`,
  `import_link`, `notification`, `notification_setting`, `team_cursor`,
  `revert_link`, `op_receipt`, `sync_client`, `sync_hold`,
  `pending_confirmation`, `server_setting` and `task_fts`. A copy therefore
  holds no token hash (plan, section 10).
- **`revert_link`** is team's record of which batch reverted which event.
  It is not content and not in the plan's allow-list, so it stays empty in
  a copy. History there shows reverts as `reverted` events, without
  team's "Reverted by" and "Reverts event N" links (`team::query`'s audit
  join). That is a judgment, listed in section 15.
- **Columns are listed by name in `FEED_TABLES`, never `SELECT *`.** "Every
  column" means the columns the build knows. A new column joins the feed only
  when it is added to the list, with the protocol rule in 6.4.
- **Events** go to a device only if `entity_type` is one of `task`,
  `project`, `dependency`, `comment`, `baseline`, `label`, `holiday`,
  `membership`, `workspace` or `user`.
  - A `user` event keeps only changes to `name`, `colour`, `timezone` and
    `deleted_at`, and is dropped if none remain.
  - Event fields sent: `seq, id, workspace_id, project_id, at, actor_id,
    via, agent, entity_type, entity_id, action, changes, batch_id,
    imported_at`, plus `client_at` from protocol 2. Never sent:
    `client_op_id`, `import_batch_id` and `origin_device_id`.
- **Which projects.** In v1 owners, admins and members see every project
  (plan, section 8), and guests get nothing. So `feed::visible_projects(c, user)`
  returns `All` for anyone who reaches it. It is still one function, so
  that limiting projects later changes one place.
- `tests/sync_feed.rs` checks all of this (section 13.3).

## 6. The protocol

### 6.1 Rules for every call

- **Transport.** HTTPS only: pinned to the team's CA on a LAN (L1),
  webpki on a public server. A server running with
  `CREWLINE_ALLOW_INSECURE_HTTP` (9.2) refuses every `/api/sync/v1/` route
  except hello, with 403 `insecure_transport`. Copies need TLS. Tests use
  the in-process transport (section 13.1).
- **Hello first.** The engine sends no device token, password or session to
  an address until a hello from that address has verified (section 1.1).
  It checks once per connection: at start, after a network change, and
  after any transport error. On a LAN every later connection must present
  the leaf the verified hello signed (`LeafBound`, 7.3); another leaf means
  a new hello first.
- **Headers.**
  - `Authorization: Bearer <device token>` on device calls.
  - `Crewline-Sync-Protocol: <n>` on every call.
  - `Content-Type: application/json` on bodies.
  - Tokens never go in a URL (plan, section 10).
- **Device token.** `crwd_` followed by 43 base64url characters (32 random
  bytes). The authority stores only `sha256_hex(token)` and looks it up
  through `device_token`. `server::crypto::token_shape_ok` (20 to 128
  characters of `[A-Za-z0-9_-]`, so it accepts the prefix) rejects bad
  shapes before any lookup. `device::check` also requires the `crwd_`
  prefix, so a session id or API token never reaches the device lookup. A failed check counts against the server's
  failed-token budget, global and per address (plan, section 10).
- **Every device call** runs `device::check(c, token, now)` in this order:
  1. token shape
  2. row found
  3. `revoked_at`
  4. epoch: the row's `epoch_counter` and `epoch_nonce` must equal the
     instance's, else `epoch_changed`
  5. `last_seen_at` within 30 days, else `expired`
  6. `copy_level`, else `copy_not_allowed`

  It then updates `last_seen_at` and `last_seen_ip` at most once a minute.
  This is not logged (plan, section 5).
- **Locks.** On an authority with `instance.lock` set (moving, moved,
  made_local, relocated, superseded) or `sealed_at` set (L1), hello still
  answers and carries `moved_to`. Snapshot and pull still serve reads.
  Push answers 409 `locked` (section 12).
- **Body limit.** 1 MiB for every JSON body, as the desktop router sets,
  except the import upload (section 10.1).

### 6.2 Errors

A failed sync call answers a JSON body with a machine code. It extends the
core's `{"error": msg}` shape and does not change `ApiError`; sync answers
through its own `SyncError`.

```json
{"error": "This computer's offline copy was revoked.", "code": "revoked"}
```

| Status | `code` | Extra fields | When | What the device does |
|---|---|---|---|---|
| 400 | `invalid` | `field` | malformed body or arguments | logs it; a bug, never retried |
| 401 | `unauthorized` | | no token, bad shape, or unknown token | asks the person to sign in again; keeps the copy and the outbox |
| 401 | `revoked` | | `device.revoked_at` is set | offers "Export pending changes", then deletes the copy (9.4) |
| 401 | `expired` | | more than 30 days since `last_seen_at` | "Sign in to refresh this offline copy"; keeps the copy and the outbox |
| 401 | `epoch_changed` | `epoch` | the token's epoch is not the instance's | sign in again, then reset (9.2) |
| 401 | `bad_credentials` | | sign-in: wrong email or password, the same answer for both | the form shows it |
| 401 | `two_factor_required` | | sign-in: the password is right and a code is needed | the form asks for the code |
| 401 | `bad_code` | | sign-in: wrong or reused code | the form shows it |
| 403 | `copy_not_allowed` | `reason`: `guest`, `disabled`, `no_sign_in` or `policy` | `copy_level` is none | as `revoked`, with the reason in words |
| 403 | `insecure_transport` | | plain-http server | "Offline copies need HTTPS on <team>" |
| 403 | `forbidden` | | a session asks for all devices, or revokes another person's device, without being an owner or admin | shown |
| 404 | `not_found` | | hold, device or import link not found | shown |
| 409 | `locked` | `lock`, `moved_to` | push to a locked or sealed authority | sync stops; banner "<team> moved to <url>" or "<team> is read-only" |
| 409 | `already_set_up` | | import link asked for on a server that has an owner or a workspace | "Start a fresh server to move into" |
| 409 | `out_of_order` | `last_device_seq` | push skipped ahead | resend from `last_device_seq + 1` (12.6) |
| 409 | `client_state_mismatch` | `device_seq`, `last_device_seq` | push: a device_seq at or below the last one, with another client_op_id | new client_id, resend (12.6) |
| 409 | `needs_confirmation` | `preview`, `preview_hash` | resolving a hold whose push set changed or is large | asks the person, resends with `confirm` |
| 410 | `import_link_gone` | | import link used, expired or unknown | "Make a new link on the server's setup page" |
| 413 | `too_large` | `limit` | import upload over the limit | shown |
| 426 | `update_needed` | `protocols: {min, max}`, `app_version` | `Crewline-Sync-Protocol` outside the authority's range | "Update this app" (device older) or "Ask <owner> to update Crewline on <host>" (authority older); the copy stays readable |
| 429 | `rate_limited` | `retry_after_s` | the server's limiter | waits |
| 503 | `unavailable` | `retry_after_s` | authority in recovery or upgrading ("The host is updating") | back-off |

### 6.3 Shared shapes

```json
{"counter": 3, "nonce": "b5c1e2f04a9d"}
```

An **epoch** is compared by counter first. An equal counter with another
nonce is a different history (D17). The SSE id writes it as
`<counter>.<nonce>`, as `team::live::epoch` does.

```json
{"instance_id": "0193f1c2-...", "epoch": {"counter": 3, "nonce": "b5c1e2f04a9d"}, "seq": 1234, "event_id": "0193f1d9-..."}
```

A **cursor**. `event_id` is the id of the event at `seq` in the authority's
whole log, even when that event is not sent to the device: a security event,
say. It is null only when `seq` is 0. The id is a UUIDv7, so it reveals the
time of an event the device cannot read. That is accepted, and listed in
section 15.

A **row** is a JSON object keyed by column name, with SQLite's values: text,
integer, real or null. JSON columns (`statuses`, `labels`, `watchers`,
`mentions`, `tasks`) travel as the text the table holds, not parsed, so a
row round-trips byte for byte.

An **event** has the fields listed in 5.2. `changes` is parsed JSON.

### 6.4 Protocol versions (9.5)

- `protocol::PROTOCOL` is a plain integer, kept apart from the app version
  and the schema version. S1 ships 1. S2 ships 2, which adds push, preview,
  holds and the `client_at` event field.
- An authority serves `PROTOCOL` and `PROTOCOL - 1`, and says so in hello's
  `sync_protocols`. The device uses the highest protocol both sides support.
  A protocol-1 device on a protocol-2 authority keeps a read-only copy
  working.
- A device outside the range keeps its copy readable and stops syncing, with
  the 426 message.
- What a protocol number fixes: `FEED_TABLES`, the event fields, every body
  on this page and the command catalogue's versions. Changing any of them
  bumps `PROTOCOL`. Schema changes to synced tables go expand, migrate,
  contract across two releases (9.5), so one release always serves both.
- Commands carry `cmd_v`. The authority accepts the current and the previous
  version of each command. Anything older is rejected ("This change was
  made by an older Crewline that <team> no longer accepts") and goes to
  "Couldn't be applied".

### 6.5 Endpoints

| Method and path | Auth | Ships | Section |
|---|---|---|---|
| `POST /api/sync/v1/hello` | open | S1 (wraps L1's `LanState::answer`) | 1.1 |
| `POST /api/sync/v1/device/sign-in` | open (credentials in body) | S1 | 6.6 |
| `GET /api/sync/v1/snapshot` | device | S1 | 6.7 |
| `POST /api/sync/v1/pull` | device | S1 | 6.8 |
| `GET /api/sync/v1/poke` | device | S1 | 6.9 |
| `POST /api/sync/v1/device/revoke` | device (itself) | S1 | 6.10 |
| `GET /api/sync/v1/devices` | session | S1 | 6.10 |
| `POST /api/sync/v1/devices/{id}/revoke` | session | S1 | 6.10 |
| `GET /api/sync/v1/whoami` | API token (`http`) | S1 | 11 |
| `POST /api/sync/v1/import/link` | setup token | S1 | 10.1 |
| `POST /api/sync/v1/import/upload` | import token | S1 | 10.1 |
| `GET /api/sync/v1/import/status` | import token | S1 | 10.1 |
| `POST /api/sync/v1/push` | device | S2 | 6.11, 12.6 |
| `POST /api/sync/v1/preview` | device | S2 | 6.12 |
| `GET /api/sync/v1/holds` | device or session | S2 | 6.13 |
| `POST /api/sync/v1/holds/{id}/resolve` | device or session | S2 | 6.13 |

- **Only an authority answers them.** Every `/api/sync/v1/` handler
  answers 404 unless `app.kind == AppKind::Server`. That covers a standalone
  server, a LAN box, and a desktop host's `serve --hosted`. The desktop
  app's own 127.0.0.1 listener and every copy-view listener never serve
  them.
- **Open routes.** `sync::is_open` returns false for every path, because
  `features::is_open` opens paths on the desktop guard. Instead the server
  slice's `server::guard::open_route` (`feat/server` `2a5ddba`) gains five
  paths that carry no session: `POST` hello, `POST` device sign-in, `POST`
  `import/link` (setup token), `POST` `import/upload` and `GET`
  `import/status` (import token). Open routes pass the guard's setup mode
  too, which the import routes need (10.1).
  - Every other `/api/sync/v1/` path skips the guard's session lookup and
    goes to sync's extractors in `authority/auth.rs`. The guard's Host,
    Origin and secret-header checks still run first.
  - The extractors accept only the credential the table names. A session
    never opens a device route, and a device token never opens a session
    route.
  - `import/link` checks the setup token itself, as
    `routes_setup::import_workspace` does (`X-Setup-Token`, the same
    limiter), and answers only before an owner exists.
- **On a desktop host** they are served on the LAN listener. The owner's
  loopback window never uses them.

### 6.6 Device sign-in

`POST /api/sync/v1/device/sign-in`

```json
{
  "email": "ravi@example.com",
  "password": "…",
  "code": "123456",
  "device_id": "0193f2aa-...",
  "name": "Ravi's ThinkPad",
  "app_version": "1.0.0",
  "offline_level": "read_edit"
}
```

- `code` may be a TOTP code or a recovery code, and is left out on the
  first try. `device_id` is sent only when the device already has a row on
  this authority (a sign-in after `expired` or `epoch_changed`).
- Checks, in order:
  1. the server's sign-in rate limits, per account and per address, and its
     cap on concurrent hashes
  2. the password, with `server::crypto::verify_password`; an unknown email
     runs the dummy hash and gets the same `bad_credentials`
  3. two-factor, if enabled: `two_factor_required` when `code` is missing,
     `bad_code` when it is wrong or reused (`totp_last_step`)
  4. `copy_level`
- **Re-sign-in.** If `device_id` names a row of the same person that is not
  revoked, that row gets a new token, the instance's current epoch, the new
  `app_version`, `sync_protocol` and `offline_level`, and `signed_in_at`.
  Its `sync_client` rows and receipts carry on. Otherwise a new row is made.
- Writes, in one transaction: the device row, plus one event, `device`
  `created` (or `updated` on a re-sign-in). Its changes are `name`,
  `offline_level`, `app_version` and the epoch, and never the token or its
  hash.
- 200:

  ```json
  {
    "device_id": "0193f2aa-...",
    "token": "crwd_…",
    "user": {"id": "0193...", "name": "Ravi", "role": "member"},
    "level": "read_edit",
    "instance_id": "0193f1c2-...",
    "epoch": {"counter": 3, "nonce": "b5c1e2f04a9d"},
    "access_version": 7,
    "expires_after_idle_days": 30
  }
  ```

- Errors: `bad_credentials`, `two_factor_required`, `bad_code`,
  `copy_not_allowed`, `rate_limited`, `update_needed`, `invalid`.
- The token is shown once and goes straight to `client::keyring`. Electron
  never sees it (section 8).

### 6.7 Snapshot

`GET /api/sync/v1/snapshot` answers 200 `application/x-ndjson`, streamed
from one read transaction: `spawn_blocking` on a reader connection, feeding
a bounded channel that becomes the body. Each line is one JSON object:

```json
{"type": "header", "protocol": 1, "instance_id": "…", "workspace_id": "…", "epoch": {"counter": 3, "nonce": "…"}, "user_id": "…", "access_version": 7, "level": "read_edit", "head_seq": 9000, "head_event_id": "…", "at": "2026-12-18T10:42:00.123Z", "tables": {"task": ["id", "workspace_id", "project_id", "number", "…"], "…": []}}
{"type": "row", "table": "workspace", "row": {"id": "…", "name": "…", "row_seq": 12}}
{"type": "event", "event": {"seq": 17, "id": "…", "entity_type": "task", "…": "…"}}
{"type": "end", "rows": 12345, "events": 67890}
```

- Rows come table by table in a fixed order: workspace, user, project,
  label, membership, task, dependency, comment, baseline, holiday. Then
  every visible event, in seq order. `head_seq` is `max(seq)` of the whole
  log inside the same transaction.
- `header.tables` lists the columns for this protocol. The device refuses
  a header whose lists differ from its own `FEED_TABLES` for that protocol.
- The device builds into `<file>.building` while it reads (section 7.4). It
  keeps the file only if the stream ends with an `end` line whose counts
  match. Otherwise the file is deleted and the engine backs off.
- Errors before the first line: the 401 and 403 rows of 6.2, and 426.

### 6.8 Pull

`POST /api/sync/v1/pull`

```json
{
  "cursor": {"instance_id": "…", "epoch": {"counter": 3, "nonce": "…"}, "seq": 1234, "event_id": "…"},
  "after": {"seq": 1234, "event_id": "…"},
  "access_version": 7
}
```

`after` equals the cursor on the first page. On later pages it is the
previous page's `to_seq` and `to_event_id`.

The authority's checks, in order:
1. The cursor's `instance_id` is not this instance's: 200 `reset`, why
   `instance`.
2. The epoch differs: 200 `reset`, why `epoch`.
3. `cursor.seq` or `after.seq` is past `max(seq)`: 200 `reset`, why
   `past_head`.
4. The event at `cursor.seq` or `after.seq` does not have that id: 200
   `reset`, why `event_mismatch` (an authority that was rolled back).
5. `access_version` differs from the person's: 200 `rebuild`.

Then a page. `to_seq` is the 5,000th seq after `after.seq` in the whole
log, or `max(seq)` when fewer remain:

```sql
SELECT seq FROM activity_event WHERE seq > ?1 ORDER BY seq LIMIT 1 OFFSET 4999
```

The page holds:
- every feed row with `row_seq` in `(after.seq, to_seq]`, through each
  table's `*_row_seq` index
- every visible event with `seq` in that range

Each event stamps at most one row, so a page holds at most 5,000 rows, and
every page ends on a seq boundary.

```json
{
  "kind": "rows",
  "from_seq": 1234,
  "to_seq": 6233,
  "to_event_id": "…",
  "head_seq": 9000,
  "more": true,
  "level": "read_edit",
  "access_version": 7,
  "rows": {"task": [{"id": "…", "row_seq": 1301}], "comment": []},
  "events": [{"seq": 1235, "id": "…"}],
  "holds_changed": false
}
```

```json
{"kind": "reset", "why": "epoch", "epoch": {"counter": 4, "nonce": "…"}, "head_seq": 8800}
{"kind": "rebuild", "access_version": 8}
```

- **On the device.** The engine opens one write transaction on the confirmed
  copy, applies each page as it arrives (`replica::apply_page`: upsert each
  row by id, insert each event), and commits after the page with
  `more: false`. Only then does it set the cursor to `to_seq` and
  `to_event_id`, in that same transaction. A failure before that rolls back
  the whole pull. Readers see the old copy throughout (WAL).
- **Why the pages add up.** The ranges are contiguous and each page is read
  in its own transaction. A row that changed again after its page was read
  has a newer `row_seq`, so a later page carries it. The copy therefore ends
  exactly at the authority's state at `to_seq` of the last page.
- `holds_changed` (protocol 2) is true when the person's open holds changed
  since `after`. The device then fetches `GET /holds`.
- Errors: the 401 and 403 rows, 426, 429, 503.

### 6.9 Poke

`GET /api/sync/v1/poke` is a server-sent event stream for one device.

```text
event: head
id: 3.b5c1e2f04a9d:9001:0193f3…
data: {"epoch": {"counter": 3, "nonce": "b5c1e2f04a9d"}, "seq": 9001, "event_id": "0193f3…"}

event: reload
data: {}
```

- It subscribes to team's live `Hub` (`app.slices.team.live`: `ensure_running(&app)`, then `subscribe()`), which
  already sees every writer through `PRAGMA data_version` (section 7, rule
  7). Each `Msg::Change` becomes `head`, at most one per 250 ms. Each
  `Msg::Reload` (a file swap) becomes `reload`. A keep-alive comment goes
  out every 15 s.
- No content travels on the poke. The device pulls when `seq` is past its
  cursor or the epoch differs, with at most one pull in flight.
- Every 60 s the stream re-runs `device::check`. If the check fails, the
  stream ends with `event: refused` and the 6.2 body as data, and the
  device makes one pull to see the code.
- The device polls (pulls) every 60 s while the stream is down.

### 6.10 Revoking devices, and the device lists

- `POST /api/sync/v1/device/revoke`, device token, body `{}`. A device
  revokes itself when the person turns the copy off or signs out.
  - 200 `{"revoked": true}`. Already revoked also gives 200.
  - It writes `revoked_reason = 'signed_out'` and a `device` `deleted`
    event.
- `GET /api/sync/v1/devices?scope=mine|all`, session. `all` is for owners
  and admins; anyone else gets 403. It answers 200:

  ```json
  {"devices": [{"id": "…", "user": {"id": "…", "name": "Ravi"}, "name": "Ravi's ThinkPad", "created_at": "…", "last_seen_at": "…", "app_version": "1.0.0", "sync_protocol": 2, "offline_level": "read_edit", "revoked_at": null, "revoked_reason": null}]}
  ```

- `POST /api/sync/v1/devices/{id}/revoke`, session. Anyone may revoke their
  own device; owners and admins may revoke any. It answers 200 with the
  device, or 404 `not_found`, or 403 `forbidden` for someone else's device
  when the caller is not an owner or admin.
- **`device::revoke(w, id, by, reason)`** does all of this in one
  transaction, and is the only way a device is revoked:
  - sets `revoked_at`, `revoked_by` and `revoked_reason`
  - deletes the `op_receipt` rows of the device's `sync_client`s (section
    4: "pruned when it is revoked"); the `sync_client` rows stay
  - writes the event
- **`device::revoke_for_user(w, user_id, reason)`** revokes every live
  device of one person. The server's `server::service::set_disabled(w,
  user_id, true)` calls it in the same transaction, so the admin page,
  `crewline admin disable-user` and every other caller are covered.
- From a shell, `crewline admin list-devices` and `crewline admin
  revoke-device <id>` log `via = cli`, with actor `server-admin`.

### 6.11 Push (S2)

`POST /api/sync/v1/push`

```json
{
  "client_id": "0193f400-...",
  "commands": [
    {
      "device_seq": 4,
      "client_op_id": "0193f401-...",
      "cmd": "update_task",
      "cmd_v": 1,
      "args": {"id": "0193…", "patch": {"planned_start": "2027-01-12", "planned_end": "2027-01-15"}},
      "base": {"task:0193…": {"planned_start": "2027-01-05", "planned_end": "2027-01-08", "deleted_at": null}},
      "seen_row_seq": {"task:0193…": 8120},
      "preview_hash": "9f2c…",
      "client_at": "2026-12-18T09:14:03.511Z"
    },
    {"device_seq": 5, "client_op_id": "0193f402-...", "abandon": true}
  ]
}
```

- At most 100 commands. They run in `device_seq` order, each in its own
  transaction (section 12.6).
- Processing stops at the first `retry`. Commands after it are not
  processed and get no result; the device sends them again later.
- 200:

  ```json
  {
    "last_device_seq": 5,
    "results": [
      {"device_seq": 4, "client_op_id": "…", "status": "applied", "replayed": false,
       "events": [{"seq": 9002, "id": "…"}], "keys": {}},
      {"device_seq": 5, "client_op_id": "…", "status": "rejected", "replayed": false,
       "reason": "Given up after retries"}
    ],
    "head": {"seq": 9002, "event_id": "…"}
  }
  ```

  - `status` is one of `applied`, `held`, `rejected` or `retry`.
  - `held` carries `hold` (the 6.13 object).
  - `retry` carries `retry_after_s`.
  - `keys` maps the ids of tasks created by this command to their numbers,
    for example `{"0193…": 57}`.
  - `replayed` is true when the answer came from a receipt, a hold or the
    log, and nothing ran (section 12.6).
- Errors:
  - 409 `out_of_order` and `client_state_mismatch` (nothing in the request
    ran)
  - 409 `locked`
  - the 401 and 403 rows, and 426
  - 400 `invalid` for a body that does not parse; a command whose arguments
    do not parse is `rejected` instead, so the queue moves on

### 6.12 Preview (S2)

`POST /api/sync/v1/preview` takes `{"cmd": "shift_project", "cmd_v": 1,
"args": {…}}`.

- It runs the command as the person inside a transaction that is always
  rolled back. The same runner as push does this, so the preview and the
  push see the same pushes.
- 200:

  ```json
  {"preview_hash": "9f2c…", "moves": [{"task_id": "…", "key": "WEB-42", "planned_start": ["2027-01-05", "2027-01-12"], "planned_end": ["2027-01-08", "2027-01-15"]}], "count": 4}
  ```

- Online, an editable copy asks this before any bulk command (section 7,
  rule 5). Offline, the working copy computes the same shape and the UI
  labels it "estimate".

### 6.13 Holds (S2)

`GET /api/sync/v1/holds?state=open|all` returns the person's own holds, by
device token or session.

```json
{"holds": [{
  "id": "…", "group_id": "…", "kind": "field", "created_at": "…",
  "device": {"id": "…", "name": "Ravi's ThinkPad"},
  "cmd": "update_task", "client_at": "2026-12-18T09:14:03.511Z",
  "project_id": "…",
  "reason": "While you were offline, Asha moved WEB-42 to 19 Jan at 10:05. You moved it to 12 Jan.",
  "items": [{"entity": "task:0193…", "key": "WEB-42", "field": "planned_start", "base": "2027-01-05", "mine": "2027-01-12", "theirs": "2027-01-19", "by": {"id": "…", "name": "Asha"}, "at": "2026-12-18T10:05:00.000Z", "event_id": "…"}],
  "preview": null,
  "actions": ["apply_mine", "keep_theirs", "open_task"],
  "resolved_at": null, "resolution": null
}]}
```

`POST /api/sync/v1/holds/{id}/resolve` takes `{"resolution": "apply_mine",
"confirm": "9f2c…"}`. `confirm` is the preview hash, needed only after
`needs_confirmation`.

| Resolution | For | What runs, in one transaction |
|---|---|---|
| `keep_theirs` | field, push_changed | marks the hold resolved; nothing else |
| `discard` | any | marks the hold resolved |
| `apply_mine` | field, push_changed | the held command again, as the person, with `base` replaced by the authority's current values. Its pushes are previewed first: 409 `needs_confirmation` if they differ from the hold's stored preview or move more than 5 tasks, unless `confirm` matches. Events use client_op_id `hold-<id>-apply`, so a double click applies once. |
| `restore_and_apply` | deleted_target | `restore_task`, then as `apply_mine` |
| `apply_all` | bulk holds | the bulk command with fresh bases, through the same preview rule |
| `apply_without_conflicts` | bulk holds | the bulk command limited to the items with no conflict |

- Resolving one hold of a group resolves the whole group the same way.
- Only the hold's person may resolve it.
- It answers 200 with the hold, now resolved, plus `events` and `keys` as
  in a push result.
- Errors: 404 `not_found`, 409 `needs_confirmation`, and 400 `invalid` for
  a resolution the kind does not offer. An already resolved hold answers
  200 with its stored resolution.
- Resolving needs a connection. Offline, the panel's buttons are disabled
  with "Needs a connection to <team>".

## 7. This computer: files and the engine

### 7.1 Files

Everything sits in the desktop app's data folder. Folders are 0700 and
files 0600 (`config::tighten_file`). None of it is ever in a backup, a
bundle or an export, and `crewline backup` skips these folders by name.

```text
<data>/
  teams.json                                   moves (+ L1's fields): the joined teams
  sync/<instance_id>.json                      this computer's settings for one team's copy (7.2)
  sync/<instance_id>.token                     only with "Save on this computer without encryption" (8)
  replicas/<instance_id>.db                    the confirmed copy, instance.mode = 'replica'
  replicas/<instance_id>.db.building           a copy being built; removed at start if found
  replicas/<instance_id>.working.db            S2: the working copy, only while commands are pending
  replicas/archive/<instance_id>-e<counter>-<stamp>.db   a copy archived by a reset; read-only, 30 days
  outbox/<instance_id>.db                      S2: pending, held and failed commands; synchronous = FULL
```

- A data folder inside a Dropbox, OneDrive or Syncthing folder keeps no
  copy. `config::sync_folder(dir)` refuses turning one on, with the folder's
  name (plan, section 10).
- At start the engine runs `client::engine::tidy(dir)`, which:
  - removes `*.building` files and any `-wal` or `-shm` with no main file
  - removes archives older than 30 days
  - removes replica, working and outbox files for teams no longer in
    `teams.json`, after the person has seen the "Export pending changes"
    offer if their outbox has rows

### 7.2 `sync/<instance_id>.json`

```json
{
  "instance_id": "0193f1c2-...",
  "team_id": "web-team",
  "choice": "read_edit",
  "level": "read_edit",
  "device_id": "0193f2aa-...",
  "user_id": "0193…",
  "token_storage": "keyring",
  "max_epoch": {"counter": 3, "nonce": "b5c1e2f04a9d"},
  "last_contact_at": "2026-12-18T10:42:00.000Z",
  "state": "ready",
  "bridge": {"token_sha256": "…", "user_id": "0193…", "checked_at": "…"},
  "archives": [{"file": "replicas/archive/…db", "epoch": {"counter": 2, "nonce": "…"}, "archived_at": "…", "why": "epoch"}]
}
```

- `choice` is what the person picked (`off`, `read_only` or `read_edit`).
  `level` is what the authority last allowed.
- `state` is one of `off`, `signing_in`, `building`, `ready`,
  `signin_needed`, `update_needed`, `locked` or `rebuild_offline`
  ("Connect once to rebuild your offline copy").
- The file is written atomically: write `.tmp`, fsync, then rename.
- `max_epoch` mirrors `teams.json`'s, and the higher one wins on read.

### 7.3 The engine

`client::engine::Engine` lives in `app.slices.sync` of the desktop app's
own `crewline serve --desktop`. It runs with or without a workspace of the
app's own (2.8). It runs one `TeamWorker` task per team whose `choice` is
not `off`. Each worker loops:

1. **Connect:** `POST /api/sync/v1/hello` with a fresh nonce, then
   `lan::identity::verify_hello` with the stored key, the instance id, the
   connected origin and, on a LAN, the leaf this connection saw. Then
   `verified.epoch.compare(&max_epoch)`:
   - `Lower` or `TwoClaims` stops the worker with 9.1's message.
   - `Higher` is kept in `max_epoch` (both files).
   - `Same` goes on.
   - A `moved_to` notice that verifies is handled as in 9.1.
   - A sync protocol range that excludes this build's sets
     `update_needed` (6.4).
2. **Credential:** read the token from its `SecretStore` (8). With none, the
   state is `signin_needed`, and the copy stays readable.
3. **Copy:** no replica, or the replica's `schema_tag` is not this build's:
   run snapshot (7.4).
4. **Push** (S2): if the outbox has sendable commands, run 12.5.
5. **Pull** until `more` is false.
6. **Wait** for a poke, the 60 s poll, an outbox submit (S2) or a network
   change.

**The transport** is `client::transport::HttpTransport`, one per team,
behind `trait Transport` (so tests swap in `InProcess`). L1's `lan::client`
is too small for sync (1.1).
- **TLS config:**
  - on a LAN, `Arc::new(PinnedVerifier::new(CaPin::from_b64url(&team.ca_sha256)?)).client_config()`
  - on a public server, rustls with `webpki-roots`, as `feat/oauth`'s
    guarded client does
- **The leaf binding.** The hello runs on its own connection, with its
  own `PinnedVerifier`, so `last_leaf()` is that connection's leaf. Every
  later connection to that team goes through `LeafBound`, a rustls
  `ServerCertVerifier` in `transport.rs` that runs the pinned check, then
  requires `spki_sha256(end_entity)` to equal the leaf key the hello
  signed. A reissued leaf (a new address, 2.7) fails it, and the engine says
  hello again. On a public server there is no leaf binding: the signed
  `public_url` must equal the origin.
- **The HTTP stack:** hyper 1 (`client::conn::http1`) over tokio-rustls,
  with `http-body-util` for streamed bodies. All three are already pinned
  in the tree (`feat/oauth`'s client, `feat/lan-engine`'s TLS), so sync adds
  no crate.
  - The plan's S1 spike, reqwest taking a preconfigured rustls
    `ClientConfig`, becomes optional. Take reqwest only if that spike
    passes and the integration wave wants one client for this and for
    rmcp's reqwest-based MCP client (11).
  - `feat/oauth` pins `rustls =0.23.37` and `tokio-rustls =0.26.4`;
    `feat/lan-engine` pins `=0.23.49` and `=0.26.6`. The integration wave
    picks one pair, and sync uses it.
- **What it carries:** JSON bodies; the snapshot as a body stream read
  line by line (no total cap; each line at most 1 MiB, 7.4); the poke as
  an SSE stream; and the import upload as a streamed request body.
- No redirects are followed, and no cookies are kept.

Errors and timeouts:

- Back-off after a transport error or 503: 2 s, then doubling to 5
  minutes, with ±20% jitter. The engine counts a team as unreachable after
  two failed attempts or 10 s without an answer.
- Timeouts: 30 s per request. The snapshot has no total limit, but fails
  after 60 s without a byte.

Each change of reachability, state, as-of time or pending count reaches the
desktop shell through `api::desktop::emit`:

```json
{"event": "sync.team", "team_id": "web-team", "instance_id": "…", "reachable": false, "state": "ready", "as_of": "2026-12-18T10:42:00.000Z", "pending": 0, "held": 0, "failed": 0}
```

### 7.4 The replica file

**Schema.** `replica::build_schema(conn)` makes the schema in a fresh
`.building` file:
1. Run every workspace migration step, 1 to `migrate::LATEST`, so every
   table the read routes use exists. Non-content tables stay empty.
2. Drop the triggers that are not the authority's business here:
   `activity_event_no_update`, `activity_event_no_delete`, every
   `*_updated_at`, `activity_event_row_seq`, `user_access_version` and the
   two `membership_access_version_*`. All times come from the authority
   (2.8). The `task_fts_*` triggers stay, so search works.
3. Keep `task` as it is. Nothing is rebuilt, so the `task_fts_*` triggers
   and every index stay. Provisional keys use negative placeholder numbers,
   which fit `number INTEGER NOT NULL` and `UNIQUE(project_id, number)`
   (12.8).
4. Add `activity_event.pending INTEGER NOT NULL DEFAULT 1`. The applier
   always writes 0. Anything a local command writes in a working copy is
   pending by default (12.4).
5. Add `replica_meta`:

   ```sql
   CREATE TABLE replica_meta (
     id              INTEGER PRIMARY KEY CHECK (id = 1),
     kind            TEXT NOT NULL,     -- confirmed | working | archived
     instance_id     TEXT NOT NULL,
     workspace_id    TEXT NOT NULL,
     user_id         TEXT NOT NULL,
     device_id       TEXT NOT NULL,
     epoch_counter   INTEGER NOT NULL,
     epoch_nonce     TEXT NOT NULL,
     cursor_seq      INTEGER NOT NULL,
     cursor_event_id TEXT,
     access_version  INTEGER NOT NULL,
     level           TEXT NOT NULL,     -- read_only | read_edit
     protocol        INTEGER NOT NULL,
     schema_tag      TEXT NOT NULL,     -- "<migrate::LATEST>/<REPLICA_OVERLAY>/<protocol>"; no app version, so an update that keeps the schema keeps the copy
     built_at        TEXT NOT NULL,
     synced_at       TEXT NOT NULL,     -- "Offline copy as of": the last pull that ended with more = false
     applied_local_seq INTEGER          -- working copies only (12.4)
   );
   ```

6. Write the one `instance` row: `mode = 'replica'`, the team's
   `instance_id`, and its epoch.

**Connections.** A replica connection uses WAL, `foreign_keys = OFF`
(rows arrive table by table) and `synchronous = NORMAL`. A copy is a cache,
rebuilt after a crash if needed. `replica::open_read(path)` checks, in
order:
- `quick_check`
- `instance.mode = 'replica'`
- `replica_meta.kind`
- `schema_tag` equal to this build's

A tag mismatch means rebuild, never migrate (9.6).

**Snapshot.** `replica::apply_snapshot(lines)` validates and inserts the
lines into `.building` in one transaction. It writes `replica_meta` from the
header, with the cursor at `head_seq` and `head_event_id`, and runs
`PRAGMA integrity_check`. Then it swaps the file in (7.5).

**Validation** (`client::validate`), before any SQL:
- Every line is at most 1 MiB, and an object of the expected `type`.
- `table` is in `FEED_TABLES` for the protocol.
- Row keys are exactly that table's columns, and values have the column's
  type.
- `id` values are UUIDs.
- `row_seq` is not past `head_seq`.
- Events have every field, an allowed `entity_type`, an allowed `action`,
  `changes` as an array of `{field, old, new}`, and a `seq` that rises.

Inserts use prepared statements with column names from the device's own
list. Nothing the authority sends is ever run as SQL, and a snapshot is
never opened as a SQLite file (plan, section 10).

**Pull pages** run through the same validation, then `INSERT ... ON
CONFLICT(id) DO UPDATE` for rows and plain `INSERT` for events. An event
seq already present is a protocol error, and the engine rebuilds.

**Never:** migrated, purged row by row, backed up, or written by anything
but the engine (and, for the working copy, by 12.4).

### 7.5 File swaps and readers

Every replica swap (the first build, a rebuild, a reset) follows section
4's file-swap rule. `replica::swap(team)` does, in order:

1. On Windows, emits `sync.view_close` and waits up to 5 s for
   `copies.js`'s ack. The copy window shows "Refreshing the offline copy…".
2. Takes the copy view's service out (`App.mode` set to `Recovery` with
   reason `refreshing`), so in-flight reads finish and no new ones start.
   This drops the view's `Store`, closing its connections.
3. Checkpoints the new file with TRUNCATE, closes it, and checks that it
   has no `-wal` or `-shm` beside it.
4. Removes the old file's `-wal` and `-shm`, then renames `.building` over
   `<instance_id>.db`. On Windows the rename is retried for up to 5 s.
5. Reopens the view's `Store` and sets `Mode::Normal`. Then it emits
   `sync.view_reopen` and a `reload` on the view's live stream.

`crewline mcp --team` is a separate process. It never holds the replica
open between tool calls: each call opens it read-only (`query_only`), reads
and closes it. If the open fails during a rename it retries once after 200
ms. So it sees either the old file or the new one, never half of either. On
POSIX, an already open handle keeps reading the old file until it closes.

### 7.6 The copy view

`client::view::start_view(app, instance_id) -> ViewHandle { port, secret }`
starts a second loopback listener for one copy, on `127.0.0.1:0`.

- It is an `App` built with `App::new(Mode::Normal(replica_service), port,
  secret, lock.clone(), storage).with_kind(AppKind::Copy)`.
- It is served through the core's `api::router`, so the desktop guard
  applies unchanged:
  - Host and Origin are exactly `127.0.0.1:<port>`
  - the launch secret is a per-view random 256-bit value, which reaches
    Electron only in the `sync.view` message on the core's stdout
  - sessions and tokens are not accepted
  - the security headers are sent
- **Reads** use the core's and the slices' read routes as they are, on the
  replica's `Service`. Search uses `task_fts`.
- **`GET /api/sync/view/status`** is how the UI knows it is a copy. It
  answers `{team, instance_id, level, reachable, as_of, state, pending,
  held, failed, locked}`. `/api/instance` answers `mode: "replica"`.
- **Writes, S1.** `view::write_guard` is a layer that runs before routing.
  Every method other than GET and HEAD answers 409:

  ```json
  {"error": "This is a read-only offline copy of <team>.", "code": "read_only_copy"}
  ```

  The S1 test walks every registered write route and expects this answer.
- **Writes, S2.** The same layer maps a write to a command (12.2). A write
  with no mapping answers 409 `not_in_offline_copy`: "Not available in an
  offline copy: open <team> online to do this". Core and slice write
  handlers are never reached on a copy-view listener.
- **Live updates.** After each applied pull or local command, the engine
  sends a head on the view's `App.live`, so the open window refreshes as
  any window does.
- **The courtesy lock.** When `workspace.offline_max_days` is set and
  `last_contact_at` is older than that many days, every `/api/` read
  except `/api/sync/view/status` answers 423 `copy_locked`. The UI then
  shows "This offline copy is locked until you connect to <team>". It runs
  on a clock the person controls, and the text never calls it security
  (section 8 of the plan).

**S1, in the desktop shell** (`desktop/src/copies.js`):
- While the team is reachable, the team's own "Join a team" window
  (`persist:team-<id>`) stays live, exactly as with the switch off.
- On `sync.team` with `reachable: false`, `copies.js` opens the copy window
  in its own partition, `persist:copy-<team-id>`. It is sandboxed, with no
  preload, the secret injected only for exactly
  `http://127.0.0.1:<view port>`, and navigation locked to that origin. It
  takes the team window's place and size, and the team window is hidden.
- The banner reads "Offline copy as of 10:42". Reading, search, timeline,
  calendar, History and export all work.
- On `reachable: true` the team window is reloaded and shown, and the copy
  window closes.

**S2:** for a team set to "Read and edit", the copy window is the team's
only window, online and offline, so pending changes can show (2.8). "Open
<team>" opens it, and the "Join a team" window is not used for that team.

### 7.7 Turning a copy on and off

Turning it on happens in the app's own window, under Settings → This
computer → Offline copies (`<OfflineCopiesPanel />`), served on the main
listener under `/api/sync/local/`. It shows even with no workspace of the
app's own, and each team window's menu links to it.

| Local route | Does |
|---|---|
| `GET /api/sync/local/copies` | one row per joined team: `{team_id, name, instance_id, choice, level, allowed: ["off", "read_only", "read_edit"], why_not, state, as_of, pending, held, failed}` |
| `POST /api/sync/local/copies/{team_id}/choice` `{choice}` | sets `choice`. A new copy goes to `signing_in`; `off` runs the turning-off steps below |
| `POST /api/sync/local/copies/{team_id}/sign-in` `{email, password, code, token_storage}` | hello and verify, then 6.6, then stores the token (8), then snapshot |
| `POST /api/sync/local/copies/{team_id}/off` `{then: "send_now" or "export" or "discard"}` | the turning-off steps |
| `GET /api/sync/local/copies/{team_id}/export-pending` | 9.7 |
| `GET /api/sync/local/copies/{team_id}/export-lost?archive=…` | 9.3 |
| `POST /api/sync/local/copies/{team_id}/open` | starts the view if needed; answers `{url}` and emits `sync.view` to the shell |
| `POST /api/sync/local/move` `{link}` | "Move and keep a synced copy" (10.1); answers at once with `{state: "moving"}` and runs in the background |
| `GET /api/sync/local/move` | `{state, server, reason, owner_ready}`; `state` is `idle`, `disconnecting_google`, `writing`, `uploading`, `waiting` (answer lost, asking status), `imported`, `refused` or `forked` (unlocked while moving) |
| `POST /api/sync/local/link` `{address}` | "Link this computer to the server" (10.2) |

**Choices are greyed out with a reason** from `level::why_not`, which the
device learns at sign-in and on each pull: "Your team's admin allows
read-only copies", "Guests can't keep offline copies", "Offline copies are
turned off for <team>". Before sign-in, the choices are shown, and a
refusal at sign-in greys them out.

**Turning on:**
1. The person picks Read-only, or Read and edit.
2. They sign in to the team in the app's form: email, password and
   two-factor (6.6). With no usable keyring, they choose one of 8's two
   options.
3. The snapshot downloads, and Settings shows "Offline copy as of <time>".

**Turning off:**
1. Send the outbox (S2).
2. If anything is still pending, held or couldn't be applied, ask "Send
   now", "Export pending changes" or "Discard".
3. Call `/device/revoke`, best effort.
4. Delete the token, the replica, the working copy, the outbox and this
   team's archives, and set `choice = off`.

**Expiry:** after 30 days unused, the authority answers `expired`. The copy
stays readable with "Sign in to refresh this offline copy", and the outbox
is kept. Signing in sends `device_id`, so the same device row, its
`sync_client` and its receipts carry on.

## 8. Device tokens on this computer: the keyring

`client::keyring` keeps the token in the Rust core. Electron never holds it.

```rust
pub trait SecretStore: Send + Sync {
    fn get(&self, instance_id: &str) -> Result<Option<String>>;
    fn set(&self, instance_id: &str, token: &str) -> Result<()>;
    fn delete(&self, instance_id: &str) -> Result<()>;
}
pub enum TokenStorage { Keyring, Session, File }
pub fn store_for(dir: &Path, storage: TokenStorage) -> Box<dyn SecretStore>;
pub fn probe() -> Result<(), KeyringUnavailable>; // set, get, delete a random entry
```

- **`Keyring`** uses `keyring-core` with the platform store, under service
  `Crewline` and account `device-token:<instance_id>`.
  - Linux: `oo7`, which uses the Secret portal inside a strict snap and the
    Secret Service on D-Bus otherwise.
  - Windows: `windows-native-keyring-store`, with Local persistence, inside
    the MSIX.
  - If no adapter joins keyring-core to oo7, `KeyringStore` calls oo7
    directly behind the same trait. That is S1's keyring spike.
- **With no usable keyring**, when `probe()` fails at sign-in, the form asks
  the plan's two questions (section 8):
  - **"Sign in each time Crewline opens"** is `SessionStore`: the token is
    kept only in the engine's memory. After a restart the copy is readable,
    and the state is `signin_needed`.
  - **"Save on this computer without encryption"** is `FileStore`:
    `sync/<instance_id>.token`, 0600, written atomically. The settings
    screen says it is readable by anything running as this OS user.
- The choice is stored as `token_storage` in 7.2, and can be changed in
  Settings → This computer.
- Crates are added with exact pins (`=x.y.z`) at S1's start, after the
  spike. This page names no versions.
- Tests use `SessionStore` and `FileStore`, plus keyring-core's mock store
  for the `Keyring` path. Tests never touch the real keyring.

## 9. Epochs, resets, rebuilds and revocation

### 9.1 The highest epoch

- The device keeps the highest epoch it has seen for each instance, in
  `teams.json` (L1) and in `sync/<id>.json`, and refuses a lower one
  (D17).
- The engine compares with `Epoch::compare` (L1), since `verify_hello` does
  not look at epochs (1.1).
- A hello or pull with a lower counter (`Lower`) stops the worker with "This
  address is answering with an older copy of <team>." The copy stays
  readable. Nothing is pushed or pulled there. The device's newer
  `last_hello` goes to L1's fencing on that host (wave 2's route, checked
  there by `identity::check_proof`, 2.7).
- An equal counter with another nonce (`TwoClaims`) stops the worker with
  "Two computers claim <team>; the owner picks one."
- **A moved-to notice** in the hello answer (1.1) that passes
  `verify_moved_to` adds its address to `Team.addresses` and makes it the
  team's address. The engine then accepts, at that address only, a hello
  whose signed `public_url` equals it and whose epoch is higher (9.6 of the
  plan). Device tokens are bound to the epoch, so the next call answers
  `epoch_changed` and the reset in 9.2 runs. A copy whose cursor was at or
  before the sealed head finds nothing lost there (9.3), so no "Export what
  the server lost" is offered.

### 9.2 Reset

A reset happens when a pull answers `reset`, or any call answers
`epoch_changed`. `client::engine::reset(team, why)` then:

1. On `epoch_changed`: sets the state to `signin_needed` and waits for the
   person to sign in again. Device tokens are bound to the epoch (D19). The
   sign-in sends `device_id`, and the authority re-binds the row to the new
   epoch, or makes a new one if the restored file predates it.
2. Offers "Export pending changes" (9.7) when the outbox has rows, before
   anything changes.
3. Archives the confirmed copy: `replica_meta.kind = 'archived'`, then a
   rename to `replicas/archive/<instance_id>-e<old counter>-<stamp>.db`,
   added to `archives` in 7.2. It is kept read-only for 30 days, or deleted
   at once if the device was revoked (9.6 of the plan).
4. Discards the working copy (S2) and keeps the outbox.
5. Starts a new `client_id` (S2). The outbox's pending commands are
   renumbered from `device_seq` 1 under it (`outbox::renumber`). The device
   never follows a "resend from" reply across an epoch change.
6. Builds a fresh copy from a snapshot.
7. When the new copy is in, compares it with the archive (9.3). If anything
   was lost, it shows "<team> was restored from an earlier copy. N changes
   this computer had seen are not on <team> now." with "Export what the
   server lost".
8. Pushes the outbox (S2). client_op_id dedupes what had already applied
   before the restore. Stale commands are held by their bases. Nothing from
   the archive is pushed.

A reset for `past_head` or `event_mismatch` within the same epoch (a power
cut that rolled the authority back) runs the same steps, apart from 1.
`instance` (another instance at this address) does not reset: it stops the
worker with "This address now answers for a different workspace", because
the team was replaced.

### 9.3 "Export what the server lost"

`client::archive::export_lost(archive, current) -> LostReport` finds where
the two histories split, then exports what lies past it.

1. **Fork point.** `fork_seq` is the highest `seq` among the archive's
   events whose `id` is also in the current copy. If none match, it is 0.
2. **Lost events** are the archive's events with `seq > fork_seq` whose
   `id` is not in the current copy.
3. **Lost rows** are the archive's rows with `row_seq > fork_seq`. Each is
   shown beside the current copy's row with the same id, or as "missing
   now".

The export writes `crewline-<team>-lost-<stamp>/` through the save dialog:

| File | Holds |
|---|---|
| `events.json` | the lost events, with `actor_name` |
| `events.csv` | the same, one row per change |
| `rows.json` | each lost row as `{table, id, key, then, now}` |
| `rows.csv` | the same |
| `README.txt` | what this is, the old and new epochs, and the backup time if hello gave one; and that nothing was sent back to <team> and an admin re-enters what matters |

- Nothing is pushed back automatically (9.6).
- Archives can also be exported from Settings → This computer while they
  last.
- `export_lost` reads only the two files, never the network.

### 9.4 Revocation and loss of access

- **The trigger.** A call answering `revoked`, or `copy_not_allowed` for a
  guest, a disabled person, someone with no sign-in, or the policy.
- **The steps**, in `client::engine::wipe(team, why)`:
  1. Stops the worker.
  2. If the outbox has rows, shows "Export pending changes" first, with the
     reason ("This computer's offline copy was revoked by <admin>",
     "You're now a guest in <team>", "Offline copies are turned off for
     <team>"). Their queued edits are rejected; the authority refuses them
     anyway.
  3. Deletes the token, the replica, the working copy, the outbox and this
     team's archives, and sets `choice = off`.
- **Advisory, and said so.** A laptop that never reconnects keeps what it
  had, and a modified client can ignore the wipe (section 8 of the plan).
  The Devices pages say so next to Revoke.
- **When it happens.** At the next contact: the next pull, poke or push.
  The poke re-checks every 60 s, so a connected device is wiped within a
  minute of a revoke.

### 9.5 Rebuild

A rebuild happens when a pull answers `rebuild` (the person's
`access_version` changed but they may still keep a copy). The engine
builds a new snapshot into `.building` and swaps it in. Nothing is archived:
the history is the same, and only what the person may see changed. The
outbox is kept.

### 9.6 App updates

- A new build whose `schema_tag` differs rebuilds the copy from a snapshot
  at its first connection.
- Offline, the copy is not served, because its tables no longer match the
  build's queries. The state is `rebuild_offline`, with "Connect once to
  rebuild your offline copy" (9.5 of the plan).
- The outbox survives updates. Its commands are versioned JSON (12.3), and
  commands older than the authority accepts go to "Couldn't be applied",
  with Export.

### 9.7 "Export pending changes"

`client::pending::export_pending(team) -> (json, text)` writes
`crewline-<team>-pending-<stamp>.json` and a readable `.txt` beside it. It
holds every outbox command not yet applied, every open hold (from the hold
cache) and everything under "Couldn't be applied":

```json
{"team": "…", "instance_id": "…", "exported_at": "…", "commands": [{"client_op_id": "…", "cmd": "update_task", "cmd_v": 1, "args": {}, "base": {}, "client_at": "…", "state": "queued", "summary": "Move WEB-42 to 12 Jan"}], "holds": [], "failed": []}
```

It is offered:
- before any reset
- before a sign-out, or turning the copy off with anything pending
- before a revocation wipe
- from the "Changes to review" panel (2.8)

In S1 the outbox does not exist, and the export is empty.

## 10. Moves

### 10.1 "Move and keep a synced copy" (S1)

**On the new server** (setup Step 1, server slice's page):
- Owners on an un-set-up server see "Send from the Crewline app". It calls
  `POST /api/sync/v1/import/link` with the setup token in `X-Setup-Token`,
  checked as `routes_setup::import_workspace` checks it (shape, match, the
  link limiter). It answers:

  ```json
  {"link": "https://team.example.com/setup/import#t=<token>&ca=<CA SHA-256, base64url>", "expires_at": "…"}
  ```

  `ca=` is present only when the server has its own CA, as invites carry it
  (9.3 of the plan).
- The token is 32 random bytes; only its hash is kept, in `import_link`.
  A new link replaces any waiting one.
- Once an owner exists, or the file holds a workspace, the route answers
  409 `already_set_up` "This server already has a workspace".

**`POST /api/sync/v1/import/upload`**:
- Auth is `Authorization: Bearer <import token>`. The body is the desktop
  bundle, `application/octet-stream`, with the same size limit as setup's
  file import.
- The first byte marks the link used: `used_at`, `state = uploading`,
  `status_expires_at = used_at + 7 days`. A second upload answers 410.
- The server stages the body as `<data>/.import-<stamp>` (0600) and runs
  `moves::import_desktop(&app.lock, &staged)` in `spawn_blocking`, exactly
  as `routes_setup::import_workspace` does: the hostile-file checks, then
  the import (section 10 of the plan). `state = importing` while it runs.
  Then:
  - success: `state = imported`, and 200
    `{"state": "imported", "instance_id": "…", "instance_key": "…", "owner_setup": "https://team.example.com/setup"}`.
    `instance_id` is the server's own (the import keeps it), and
    `instance_key` is the public key of the hello's `LanState` (1.1).
  - refused: `state = refused` with `reason`, and 200
    `{"state": "refused", "reason": "…"}`
- `import_desktop` imports into the server's existing file
  (`bundle::open_server_target`), so the `import_link` row survives. If
  moves ever swaps the file there, it copies the row across.

**`GET /api/sync/v1/import/status`** uses the same token, and answers while
`status_expires_at` has not passed:

```json
{"state": "imported", "reason": null, "instance_id": "…", "instance_key": "…", "owner_ready": false}
```

`state` is `uploading`, `importing`, `imported` or `refused`, and
`owner_ready` turns true once the owner has set an email and password. An
unknown or expired token answers 410.

**On the desktop**, Settings → "Where this workspace lives" → "Change…" →
"Move and keep a synced copy" calls `POST /api/sync/local/move {link}`
(7.7), which runs `client::moves::move_and_keep_synced_copy(app, link)`:

1. Parses the link. It pins `ca=` when present, otherwise uses webpki.
2. From M6, disconnects every Google link first, while it still holds the
   tokens (D23). For each `google_link` row (a desktop has at most the
   owner's) it calls `calendar::google::push::disconnect(&svc,
   &app.slices.calendar.google, AppKind::Desktop, link_id, "move")`, and the
   screen says so. If a disconnect fails, the move stops there with the
   error, and offers "Move anyway (the Crewline calendar stays in Google
   until you delete it)" or "Cancel". The bundle strips Google links
   either way.
3. Locks the file as `moving` before the first byte is sent:
   `client::moves::lock_moving(w, origin)`, one command on the desktop file.
   It sets `instance.lock = 'moving'`, `moved_to` and `locked_at`, and logs
   an `instance` `updated` event (`lock: null → moving`, `moved_to`), the
   same shape as `moves::service::lock`, which knows only `moved`. From then
   on `moves::check_write` refuses every write, in the window and in
   `crewline mcp`.
4. Writes the bundle with `moves::bundle::export_bundle(&svc, &actor, dir,
   Some(<data>/exports/.sync-move-<stamp>.tar), None)`. That function finds
   the lock already set, so it leaves the lock alone and only writes the
   stripped bundle. Then it uploads the bundle, and deletes the file when
   the lock settles.
5. Settles the lock:

   | Answer | Lock |
   |---|---|
   | failed before the first byte was sent (the bundle write, or no connection to the server) | `moves::service::unlock(w)`: nothing reached the server, so the file takes edits again, and the error is shown |
   | `imported` | `client::moves::settle_moved(w)`: `lock = 'moved'`, logged as `lock: moving → moved` |
   | `refused` | `moves::service::unlock(w)`: lock and `moved_to` cleared, and the reason shown |
   | lost (transport error after the upload started, or no answer) | stays `moving`; `import/status` is asked every 30 s while the app is open, for up to 7 days |

   "Unlock and keep editing here" (moves' `POST /api/moves/unlock`), with the
   fork warning, stays available throughout (2.4).

   **On the import side**, the bundle's `instance` row says `moving`.
   Moves' importer sets `ImportReport.source_moved` only for `moved`
   (`service/import.rs`, `feat/moves` `7cb9b5a`), and would then print "this
   file was not written by Move to a server". So moves gains
   `LOCK_MOVING = "moving"`, and `source_moved` is true for either reason (a
   contract, 15). Once the lock is no
   longer `moving`, the status polling stops. A later `imported` answer
   then only shows "<server> imported this workspace, but this computer's
   copy was unlocked first and is a separate fork now".
6. Stores the `instance_id` and `instance_key` from the import answer in a
   new `teams.json` entry. The key is trusted because the single-use import
   token over pinned TLS vouches for it. From now on, hellos must verify
   against it.
7. Shows "Finish setting up <server> in your browser: set the owner's email
   and password there", with an "Open setup" button. When `owner_ready` is
   true, it shows the device sign-in form (6.6) with `choice = read_only`.
   The snapshot downloads, and the locked banner now reads "Moved to
   <server>. This computer keeps a read-only offline copy", with "Open the
   offline copy".
8. The locked file stays this computer's own (locked) workspace, until the
   owner replaces it with "Replace with a backup or a new workspace…" (2.6).

### 10.2 "Link this computer to the server" (S1)

The banner of a file locked after a move by file (`lock = 'moved'` and no
synced copy) offers "Link this computer to the server". It calls `POST
/api/sync/local/link {address}` (7.7), which runs
`client::moves::link_this_computer(app, address)`:

1. Asks for the server's address, prefilled from `moved_to`.
2. Joins it as Teams → "Join a team" does by typed address (moves and L1):
   - a public certificate gives normal checks, and the instance key is
     taken from the first signed hello over that TLS
   - a LAN box's own CA goes through the fingerprint comparison (2.7)
3. Signs in as in 6.6, with `choice = read_only`, and takes a snapshot.
4. Changes the banner as in 10.1 step 7.

The lock stays as it is.

## 11. `crewline mcp --team` and `include_pending`

`crewline mcp --team <instance_id>` is a stdio bridge from this computer to
one joined team (11.3). It is a variant flag on ai's `mcp` command, and runs
`client::bridge::run(dir, instance_id, token)`. Claude still writes only to
the authority (D18).

- **Credential.** `CREWLINE_TOKEN` holds the person's own `http` API token,
  never the device token.
- **Each contact** first verifies a hello, then calls `GET
  /api/sync/v1/whoami` with the API token. That answers
  `{"user_id": "…", "token_id": "…", "access": "read_write", "instance_id": "…"}`,
  through ai's `check_http_token`.
  - If the user differs from the copy's `replica_meta.user_id`, every call
    answers "This token belongs to another person than this computer's
    offline copy".
  - On success, the bridge stores `bridge.token_sha256`, `user_id` and
    `checked_at` in 7.2. Offline reads rely on the last successful check
    for the same token hash, so a revoke takes effect at the next contact.
- **Online:** every call, reads included, is forwarded to `<origin>/mcp`
  with rmcp's streamable-HTTP client, built with
  `StreamableHttpClientTransport::with_client(client, config)`. Answers
  come back unchanged. `Authorization: Bearer <token>` goes on every
  request.
  - `client` is `bridge::McpHttp`, sync's implementation of rmcp's
    `StreamableHttpClient` trait (feature
    `transport-streamable-http-client`, no reqwest), on the same hyper and
    `LeafBound` TLS stack as the engine (7.3). rmcp's own hyper-based
    `UnixSocketHttpClient` is the model for it.
  - If the integration wave takes reqwest instead (7.3), `client` is a
    `reqwest::Client` built with `use_preconfigured_tls(config)`, and the
    feature is `transport-streamable-http-client-reqwest`. rmcp `=3.15.0`
    uses reqwest 0.13. That reqwest 0.13's `use_preconfigured_tls` still
    takes a rustls `ClientConfig` is **unverified**: it was read only in
    reqwest 0.12.28's source. Checking it is the plan's spike.
- **Offline:** "offline" means the forward fails to connect, or no answer
  comes within 10 s.
  - With a copy, the bridge serves the call from the replica through ai's
    tool code, with
    `ai::mcp::CrewlineMcp::copy(svc, CopyInfo { as_of, team, kept_on, pending: Option<Service> })`.
    That constructor is a new contract with the ai slice. It:
    - answers read tools, and adds `"offline_copy_as_of": "<time>"` to every
      result, plus a first text line "Offline copy as of 10:42"
    - answers every write tool with "Offline: Claude's changes need a
      connection to <team> (kept on <name>)." Here `<name>` is the
      authority's host name or address.
    - skips the token-table check, because a replica has no `api_token`
      rows. The bridge has done its own check above.
  - Without a copy, every call answers "Can't reach <team>".
  - A replica whose `schema_tag` is not this build's answers "Open Crewline
    to rebuild the offline copy".
- **`include_pending`** (S2) is an optional boolean on every read tool
  (plan, 11.5): `list_projects`, `get_project`, `search_tasks`, `get_task`,
  `my_work`, `get_timeline`, `get_workload` and `get_activity`. It is used
  only when answering from a copy. With it, `get_activity` adds the working
  copy's pending events, each marked `"pending": true`.
  - `false` (the default) reads the confirmed copy.
  - `true` reads the working copy, when one exists. Rows a pending command
    touched carry `"pending_sync": true`, and tasks made offline come back
    with `"key": null`, so Claude cites titles, not provisional keys
    (11.5).
  - Online, the argument is dropped before forwarding.
- **On Windows** it needs the console `crewline.exe` from M5's fallback.
- **The bridge spike** (Claude Desktop's local-server route and Claude Code)
  is S1's. Until it passes, the reach table says "not yet".

## 12. Offline edits (S2)

### 12.1 The commands

Upstream is named commands, never rows or events (2.8). Each one is the
service-layer command that already exists, run by `authority::commands` on
the authority and by `client::commands` on a working copy. Every command
from a copy carries `base` and `seen_row_seq`, even one sent while
connected (D21).

- `base` maps `"<entity>:<id>"` to the values the device saw for the
  guarded fields it touches. Dependencies by pair use
  `"dependency_pair:<predecessor>:<successor>"`.
- `seen_row_seq` maps the same keys to the confirmed copy's `row_seq`, or 0
  for something made offline.
- Guarded task fields (D21) are `planned_start`, `planned_end`, `deadline`,
  `assignee_id`, `status`, `project_id`, `parent_id` and `deleted_at`. For
  dependencies they are `lag_days`, `deleted_at` and existence.
- `deleted_at` is compared as set or not set.

| `cmd` (`cmd_v` 1) | `args` | `base` holds | `preview_hash` | Runs |
|---|---|---|---|---|
| `create_task` | `{id, project_id, parent_id?, title, …fields}` | the parent's `deleted_at`, if any | no | `service::task::create` with `NewTask.id` |
| `update_task` | `{id, patch, labels_add?, labels_remove?, watchers_add?, watchers_remove?}` | each guarded field in `patch`, and `deleted_at` | when `patch` changes planned dates | `service::task::update`; `service::task::move_to_project` when `patch` has `project_id`; `schedule::service::set_dates` when it has planned dates |
| `move_task` | `{id, planned_start, planned_end}` (a drag or stretch) | both dates and `deleted_at` | yes | `schedule::service::set_dates` (it runs `push_from`) |
| `move_tasks` | `{ids, days}` (working days; the filter is resolved to ids on the device) | each task's dates and `deleted_at` | yes | `schedule::service::move_tasks(w, ids, days)`, the body of ai's `move_tasks` tool moved into schedule so both call it (a contract) |
| `shift_project` | `{project_id, days, from?, assignee_id?, label_id?, include_done?}` (schedule's `ShiftInput`) | the dates it saw of every task the shift selects | yes | `schedule::service::shift` |
| `assign_task` | `{id, assignee_id}` | `assignee_id`, `deleted_at` | no | `service::task::update` with `assignee_id` (team's membership checks run there) |
| `set_status` | `{id, status}` | `status`, `deleted_at` | no | `service::task::update`; a Board drop (`team::service::board::place`) sends `update_task` with `status` and `sort_key` |
| `add_dependency` | `{id, predecessor_id, successor_id, lag_days}` | the pair's existence (`exists: false`), both tasks' `deleted_at` | yes | `schedule::service::add_dependency` (cycle check, pushes) |
| `update_dependency` | `{id, lag_days}` | `lag_days`, `deleted_at` | yes | `schedule::service::update_dependency` |
| `remove_dependency` | `{id}` | `lag_days`, `deleted_at` | no | `schedule::service::remove_dependency` |
| `add_comment` | `{id, task_id, body}` (mentions are parsed from the body) | the task's `deleted_at` | no | `team::service::comments::add` |
| `delete_task` | `{id}` | every guarded field | no | `service::task::delete` |
| `restore_task` | `{id}` | `deleted_at` as seen | no | `service::task::restore`; already restored is applied with no events |
| `take_baseline` | `{id, project_id, name}` | nothing | no | `schedule::service::take_baseline` |
| `revert_event` | `{event_id, batch: false}` | the event's new values | when dates change | `team::revert(w, event_id, false, false)` |
| `revert_batch` | `{batch_id}` | the batch's new values | when dates change | `team::revert(w, first_event, true, false)` |
| `undo` | `{of_client_op_id, steps: [{cmd, args}]}` | every field the steps set back, at the values my batch set | when dates change | each step, in one batch (12.10) |

- **Ids are chosen by the device** for `create_task`, `add_comment`,
  `add_dependency` and `take_baseline`, so references by id never need
  rewriting.
  - `NewTask` gains `id: Option<String>` (core).
  - `team::service::comments::add`, and `NewDependency` and `NewBaseline`
    in schedule, take the same optional id. These are contracts with those
    slices.
  - The authority checks the id's shape and that it is unused. An id that
    exists already is `rejected`, unless it is a replay (12.6).
- **`update_dependency`** is not in the plan's list. It is added because
  D21 guards lag, and schedule already has the function and route.
- **Watchers** set from the task page (`POST /api/tasks/{id}/watchers`,
  `team::service::board::set_watching`) travel as `update_task` with
  `watchers_add` or `watchers_remove`.
- **`preview_hash`** is
  `protocol::preview_hash(moves) = sha256_hex(canonical JSON of [{task_id, planned_start, planned_end}] sorted by task_id)`,
  over every task whose planned dates the command changes, its own targets
  included. Both sides call the same function.

### 12.2 Writes in the copy view

`client::commands::from_rest(method, path, body, conn) -> Option<Command>`
is the only map from the UI's writes to commands. It builds `base` and
`seen_row_seq` from the copy it reads.

| UI write (core and slice routes) | Command |
|---|---|
| `POST /api/projects/{id}/tasks` | `create_task` (the id is minted here) |
| `PATCH /api/tasks/{id}` with only `assignee_id` | `assign_task` |
| `PATCH /api/tasks/{id}` with only `status` | `set_status` |
| `PATCH /api/tasks/{id}` otherwise | `update_task`; whole `labels` and `watchers` arrays become `*_add` and `*_remove` against the copy's current value (`to_set_ops`) |
| `POST /api/tasks/{id}/move` (to another project) | `update_task` with `patch.project_id` |
| `DELETE /api/tasks/{id}` and `POST /api/tasks/{id}/restore` | `delete_task` and `restore_task` |
| `POST /api/schedule/tasks/{id}/dates` | `move_task` |
| `POST /api/schedule/projects/{id}/shift` | `shift_project` (`…/shift/preview` is answered by `/preview` online, by the working copy offline) |
| `POST /api/schedule/dependencies`, `PATCH` and `DELETE /api/schedule/dependencies/{id}` | `add_dependency`, `update_dependency`, `remove_dependency` |
| `POST /api/schedule/projects/{id}/baselines` | `take_baseline` |
| `POST /api/tasks/{id}/comments` | `add_comment` |
| `POST /api/tasks/{id}/watchers` | `update_task` with `watchers_add` or `watchers_remove` |
| `POST /api/team/board/{id}/place` | `update_task` with `status` and `sort_key` |
| `POST /api/events/{event_id}/revert` | `revert_event` or `revert_batch` |
| `POST /api/sync/view/undo` | `undo` (12.10) |
| any other write (people, projects, labels, holidays, working days, comment edits, `…/push`, settings) | 409 `not_in_offline_copy` |

**What an intercepted write answers.** The UI expects each route's normal
answer, so `view::intercept` gives one:
- **Success** (applied online, or queued offline) answers the status the
  core or slice handler would (201 for a create, 200 otherwise). The body
  is built by re-running that slice's own read for the entity on the copy
  the view now serves. `commands::answer_for(route, conn, ids)` maps each
  route to its read, for example `GET /api/tasks/{id}` after a task write.
- Offline answers also carry the header `Crewline-Pending: <client_op_id>`.
- A **hold** found online answers 409 `held`, with the hold object (6.13).
- A **rejection** answers the authority's status and message.
- A **local failure** answers the local error, and nothing is queued.

**The CI rule (2.8).** Every write on a copy produces one outbox command,
which ends as applied, held or rejected.
- `tests/sync_s2_ci_rule.rs` walks every write route `api::routes()`
  registers. Each must either map in this table, or answer
  `not_in_offline_copy` with no outbox row and no working-copy change.
- The working copy's `Service` is private to `client::working`, so nothing
  else can write it.

### 12.3 The outbox file

`outbox/<instance_id>.db` is WAL with `synchronous = FULL` on every
connection (checked at open: `PRAGMA synchronous` must read 2). It is the
only home of pending edits.

```sql
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
-- keys: schema ("1"), instance_id, user_id, device_id, client_id, next_device_seq

CREATE TABLE command (
  local_seq       INTEGER PRIMARY KEY AUTOINCREMENT, -- creation order, never reused
  client_op_id    TEXT NOT NULL UNIQUE,              -- UUIDv7; kept across client_id changes
  client_id       TEXT NOT NULL,
  device_seq      INTEGER NOT NULL,
  cmd             TEXT NOT NULL,
  cmd_v           INTEGER NOT NULL,
  args            TEXT NOT NULL,                     -- JSON
  base            TEXT NOT NULL,                     -- JSON
  seen_row_seq    TEXT NOT NULL,                     -- JSON
  preview_hash    TEXT,
  client_at       TEXT NOT NULL,
  batch_ref       TEXT NOT NULL,                     -- the local batch; what Ctrl+Z undoes
  summary         TEXT NOT NULL,                     -- "Move WEB-42 to 12 Jan", for the panel and exports
  state           TEXT NOT NULL,                     -- queued | sending | retry
  tries           INTEGER NOT NULL DEFAULT 0,
  retry_online_ms INTEGER NOT NULL DEFAULT 0,        -- time spent retrying while connected
  next_try_at     TEXT,
  last_error      TEXT,
  local_error     TEXT                               -- the working copy could not run it after a rebuild
);
CREATE UNIQUE INDEX command_client_seq ON command(client_id, device_seq);

-- "Couldn't be applied": rejected, given up, or too old for the authority.
CREATE TABLE failed (
  client_op_id TEXT PRIMARY KEY,
  cmd TEXT NOT NULL, cmd_v INTEGER NOT NULL, args TEXT NOT NULL, base TEXT NOT NULL,
  client_at TEXT NOT NULL, summary TEXT NOT NULL,
  reason TEXT NOT NULL, given_up INTEGER NOT NULL DEFAULT 0, failed_at TEXT NOT NULL,
  dismissed_at TEXT
);

-- The last GET /holds answer, so "Needs your decision" shows offline.
CREATE TABLE hold_cache (id TEXT PRIMARY KEY, group_id TEXT NOT NULL, hold TEXT NOT NULL, fetched_at TEXT NOT NULL);
```

- `AUTOINCREMENT` is used here, not in the log, so a deleted last row can
  never give its `local_seq` to a new command.
- A new outbox takes `client_id` = a fresh UUIDv7, and `next_device_seq` =
  1. `outbox::renumber(new_client_id)` gives every remaining command a new
  `device_seq` from 1, in `local_seq` order, in one transaction.
- The outbox survives app updates. Its rows are versioned by `cmd_v`, and
  the file by `meta.schema`.
- It is never backed up. "Export pending changes" is the only way to save
  it (9.6 of the plan).

### 12.4 The working copy, and the write order

The working copy is `replicas/<instance_id>.working.db`. It is made only
while commands are pending and only offline (12.5), by
`working::ensure(team)`:
1. SQLite's backup API (`rusqlite::backup::Backup`) copies the confirmed
   copy into `.working.db.building`.
2. It sets `replica_meta.kind = 'working'` and `applied_local_seq = 0`.
3. It replays any queued commands, then renames the file into place.
4. The copy view's `Service` switches to it (7.5's steps).

**A local command**, `working::run_local(team, command)`, in this order:
1. Read `base` and `seen_row_seq` from the working copy.
2. `BEGIN IMMEDIATE` on the working copy. Run the command through the
   service layer with a working `Service` (`Service::new_working(store)`,
   so `W.copy = CopyMode::Working`). This means:
   - `task::create` gives `number` a negative placeholder (12.8)
   - every event lands with `pending = 1`
   - offline pushes and previews are computed here and labelled "estimate"
3. If the command fails, roll back and return the error to the form.
   Nothing is queued.
4. Insert the outbox row and **commit the outbox first** (FULL).
5. Set `replica_meta.applied_local_seq` to the row's `local_seq` and
   **commit the working copy**.

A transaction across attached files is not atomic in WAL mode, so the two
files are never committed together. A crash between steps 4 and 5 loses
nothing, because recovery rebuilds the working copy from the outbox.

**Recovery** is `working::recover(team)`, run at start, after any working
copy error and after each pull that changed anything while commands are
pending. If the outbox has rows, the working copy must exist, have
`kind = 'working'`, and have `applied_local_seq` equal to the outbox's
highest `local_seq`. Otherwise `working::rebuild` runs:
1. A fresh backup of the confirmed copy into `.working.db.building`.
2. Every outbox command replayed in `local_seq` order, through steps 2 and
   5 only. A replay that now fails locally keeps its outbox row, with
   `local_error` set. The authority still decides; the panel shows "May not
   apply: <error>".
3. The swap.

**Discard.** When the outbox has no `queued`, `sending` or `retry` rows,
`working::discard(team)` switches the view back to the confirmed copy and
deletes the working file.

**The S2 spike** measures the backup copy, and a rebuild after a pull, on a
workspace of a few thousand tasks. If either is too slow, the fallback is
to pause pulls while commands are pending, and rebuild once after the push
succeeds.

### 12.5 Sending

`client::engine::submit(team, command)` decides between two paths.

**Online**: a "Read and edit" copy that is reachable, with an empty outbox:
1. Insert the outbox row with `state = sending` and commit (FULL).
2. Push it alone and wait up to 15 s. Bulk commands asked `/preview` first
   and carry the authority's `preview_hash`.
3. Act on the result:
   - `applied`: delete the row, pull, and return `{applied, keys}`. The
     change showed at once and is confirmed now.
   - `held`: delete the row, cache the hold, and show the hold in place.
   - `rejected`: delete the row, and return the error to the form, as a
     Connected window does. The form keeps what was typed.
   - No answer: the row stays `queued`, the team counts as unreachable, and
     the offline path takes over (`working::ensure`).

Online edits never make a working copy (S2 "Done looks like").

**Offline, or with a backlog**: `working::run_local` (12.4). Then:
- Pending rows show a "pending" badge in every view, read from
  `GET /api/sync/view/pending` (`{"entities": ["task:…", …]}`, the
  entities of events with `pending = 1`).
- The header badge counts held plus failed.

**Pushing the outbox** (`client::engine::push_outbox`) runs on reconnect,
and after each submit while a backlog exists:
1. Send up to 100 rows in `local_seq` order, skipping rows whose
   `next_try_at` is in the future (that also stops at them, since order
   holds).
2. Record every result in one outbox transaction:

   | Result | Outbox |
   |---|---|
   | `applied` | delete the row |
   | `held` | delete the row; add to `hold_cache` |
   | `rejected` | move to `failed` |
   | `retry` | `tries + 1`; next try after 5 s, 30 s, 2 min, 10 min, then every 30 min; add the connected time to `retry_online_ms` |

3. At 20 tries, or 24 hours of `retry_online_ms`, send
   `{"device_seq": n, "client_op_id": …, "abandon": true}`. The answer
   moves the row to `failed` with `given_up = 1` ("Couldn't be applied:
   given up after retries"). The device never skips a `device_seq` on its
   own.
4. Act on errors:
   - `out_of_order`: resend from `last_device_seq + 1`. Rows at or below it
     that are still in the outbox lost their answers, and are resent with
     the same `device_seq`, which replays them.
   - `client_state_mismatch`: `outbox::renumber(new client_id)`, then
     resend everything (12.6).
   - `locked`: stop, and show the banner.
5. Then pull, then `working::recover` or `working::discard`.

A failing command blocks only the commands after it, and only until its
limit (S2 "Done looks like").

**Read-only after editing.** If `level` drops to `read_only`, queued
commands are still pushed and checked. New writes in the view answer 409
`read_only_copy`, with "<team>'s admin allows read-only copies".

### 12.6 Push on the authority

`authority::push::push(app, device, req)` handles each command with
`Service::sync_command(actor, op, f)`. That is a new function in
`service/mod.rs`, beside `command_outcome`. It runs one `store.write`
transaction per command:

1. **Order.** It loads or creates `sync_client(client_id)`, which must
   belong to this device and person; an unknown `client_id` starts at 0.
   Then:
   - `device_seq` greater than `last_device_seq + 1`: 409 `out_of_order`
     with `last_device_seq`.
   - `device_seq` at or below `last_device_seq`: look up
     `op_receipt (client_id, device_seq)`. The same `client_op_id` returns
     the stored result with `replayed: true`.
   - A receipt with a different `client_op_id` gives 409
     `client_state_mismatch`.
   - No receipt there (it was pruned): run step 2's lookups by
     `client_op_id` and return what they find, with `replayed: true` and
     no change to `last_device_seq`. Only if they find nothing is the
     answer `client_state_mismatch`. Nothing is skipped silently.
2. **Has this change already been decided?** (`device_seq` is exactly
   `last + 1`.) It checks, in order:
   1. `op_receipt` by `client_op_id`. Another actor's receipt gives
      `rejected` "That change id was used by someone else". The same
      actor's gives the stored result, and the receipt moves to
      `(client_id, device_seq)`.
   2. `sync_hold` by `client_op_id`: `held`, with that hold.
   3. `activity_event` by `client_op_id`, indexed and never pruned, with
      `actor_id` the person: `applied` with those events and keys, read from
      the rows. The command is never run again.
3. **Abandon.** If nothing in step 2 matched, the abandon is recorded as
   `rejected` "Given up after retries". If something did, its stored
   result comes back: the command had applied after all.
4. **Run.** `SAVEPOINT sync_cmd`. A `W` is built with `client_op_id`,
   `origin_device_id` and `client_at` (S2's new `W` fields, written by
   `W::event`). `f(w)` is `push::run_one(w, device, cmd)`, which returns a
   `Ran`:
   - `Applied(result)`: `RELEASE sync_cmd`.
   - `Held(draft)`: `ROLLBACK TO sync_cmd; RELEASE sync_cmd`, clear
     `w.events`, then insert the `sync_hold`.
   - `Rejected(reason)`, or a permanent error (`Invalid`, `NotFound`,
     `Conflict`, `Refused`): roll back to the savepoint and record
     `rejected` with the message.
   - A temporary error (`Db` busy or locked, `Io`): return it. The whole
     transaction rolls back, the result is `retry`, and the push stops
     there.
5. **Record.** Insert `op_receipt` (`client_op_id`, `actor_id`,
   `batch_id`, `created_at`, `response` as the result JSON, `client_id`,
   `device_seq`). Set `sync_client.last_device_seq = device_seq` and
   `last_push_at`. Commit.

The command's effect, its receipt and `last_device_seq` therefore commit
together (2.8).

**The actor** is `Actor { user_id: device.user_id, via: Via::App, agent:
None }`, with the normal permission checks, cycle checks and dependency
pushes.

**Version skew** is not a temporary error. An unknown `cmd`, or a `cmd_v`
outside the accepted pair, is `rejected` with the update message. A push
from a protocol outside the range is 426 before anything runs.

**Receipts are pruned by `Service::prune_receipts`, changed in S2:**

```sql
DELETE FROM op_receipt WHERE created_at < :cutoff AND client_id IS NULL;
```

Rows with a `client_id` live as long as their device. `device::revoke`
deletes them (6.10). Devices are never hard-deleted.

### 12.7 Conflict rules, as checks

`push::run_one` checks in this order. The first that fires decides.

| # | Check | Result | The panel shows |
|---|---|---|---|
| 1 | `cmd` and `cmd_v` known, `args` parse | else `rejected` | "This change was made by an older Crewline that <team> no longer accepts" |
| 2 | an open hold of this device has an item on the same entity and guarded field | `held`, joining that hold's `group_id` | "Held with your earlier change to WEB-42" |
| 3 | a target is deleted on the authority, and the command is not `restore_task` or `delete_task` | `held`, kind `deleted_target` | "WEB-42 was deleted by Asha at 10:05": "Restore and apply" or "Discard" |
| 4 | any `base` value differs from the authority's current value | `held`, kind `field`; for `move_tasks`, `shift_project` and `revert_batch`, the whole batch with one item per conflicting task | "While you were offline, Asha moved WEB-42 to 19 Jan at 10:05. You moved it to 12 Jan.": "Apply mine", "Keep theirs", "Open task"; bulk: "Apply all", "Apply the ones without conflicts", "Discard" |
| 5 | `delete_task`: an event on the task after `seen_row_seq` with `origin_device_id IS NOT` this device | `held`, kind `field` | "WEB-42 changed since you deleted it" |
| 6 | run it: permission, archived project, invalid value, disabled person, cycle | an error means `rejected`, never retried | the reason, under "Couldn't be applied" |
| 7 | `preview_hash` given and the authority's push set hashes differently | roll back to the savepoint; `held`, kind `push_changed`, with the new `preview` | "This now moves 7 tasks, not 4" |
| 8 | text fields (title, description, priority, estimate, progress, sort order) changed by someone else after `seen_row_seq` | applied (last write wins, by arrival); each overwritten person gets a notification, kind `overwritten`, linking to History | nothing to settle |

- **Labels and watchers are sets.** `labels_add` and `labels_remove` give
  `(current ∪ add) − remove`, in current order with additions appended, and
  the same for watchers. A result equal to the current value writes no
  event. Both people's additions survive.
- **Comments** append. **Creates** never conflict, apart from check 3
  (a deleted parent).
- **Why rule 5 skips my own events.** "Changed since the base" ignores this
  device's own earlier commands (`origin_device_id`). Otherwise an offline
  title edit followed by a delete would hold my own delete.
- **The reason text.** `holds::reason(c, hold)` builds it from the newest
  event on each conflicting field after `seen_row_seq`: actor name, time in
  the workspace timezone, theirs and mine.
- **Notifications** use team's `notification` table through a new contract,
  `team::notify(w, user_id, kind, task_id, event_seq)`. Kind `overwritten`
  can be switched off like the others.

### 12.8 Provisional keys

- A task made in a working copy has the device's id, and a negative
  placeholder `number`: one less than the project's lowest negative
  number, or -1 when it has none. That number fits `NOT NULL` and the unique index, and a
  rebuild that replays the outbox in order gives the same numbers. A
  working copy never calls `next_number`, so `project.next_task_number`
  stays the authority's.
- `service::query` shows a task whose `number` is below 1 with `key: null`
  and `provisional_key: "WEB-•3f2a"`. The suffix is the last 4 hex digits of the id (the random
  end of the UUIDv7). The UI shows the provisional key with the "pending"
  badge, and MCP returns `key: null` and `pending_sync: true` (11.5).
- When the authority runs `create_task`, it assigns the number. The push
  result's `keys` carries it, and the next pull brings the row. The working
  copy is rebuilt or discarded, and the task shows WEB-57 from then on. A
  key never changes after commit (D21).
- Subtasks, dependencies, comments and mentions made offline point at the
  id, so nothing is rewritten.

### 12.9 "Changes to review"

`<ChangesToReview />` is one panel, at `/review` in the copy view and in
the authority's own UI. It has two sections:

- **Needs your decision:** open holds, live from `GET /holds` (or from
  `hold_cache` offline). Each shows its item list and buttons by kind
  (6.13). A group shows as one entry.
- **Couldn't be applied:** the outbox's `failed` rows on this device:
  rejected, given up, or too old. Each has its reason, "Dismiss" and
  "Export".

- `<SyncHeader />` shows a badge with held plus failed.
- "Export" saves the whole panel as JSON (9.7's shape).
- A browser on the authority shows only "Needs your decision", because
  failed commands live on the device that made them.

### 12.10 Undo (D22)

- **Ctrl+Z** in the copy view calls `POST /api/sync/view/undo`. It undoes
  the newest batch made in this window and kept in `client::undo::Stack`
  (in memory, per view, at most 50 batches). It never undoes anyone else's
  change, nor Claude's (those are History's Revert, or Claude's
  `revert_batch`).
- **The inverse** is computed by `undo::inverse(events)` from that batch's
  events: the working copy's pending events, or the events in its push
  result.

  | Event | Inverse step |
  |---|---|
  | `updated` | `update_task` back to `old` |
  | `created` (task) | `delete_task` |
  | `deleted` | `restore_task` |
  | `restored` | `delete_task` |
  | `moved` / `left_project` | `update_task` with the old `project_id` |
  | dependency `created` / `deleted` | `remove_dependency` / `add_dependency` |

  Comments and baselines are not undone by Ctrl+Z, and the toast says so.
- **It is sent as one `undo` command** whose `base` is the values my batch
  set (each event's `new`), for every field, text included. So it is held
  if anyone changed those values since: "Can't undo: Asha changed WEB-42's
  title since". Online it applies at once. Offline it queues like any
  command, even when the batch it undoes is itself still pending.
- **History's "Revert event N"** in a copy queues `revert_event` or
  `revert_batch`. On the authority it runs `team::revert(w, …, confirm =
  false)`. Any `conflicts` make it `held` (kind `field`), where a Connected
  window would warn.

## 13. Tests

### 13.1 How they run

- **`crates/core/tests/common/sync.rs`** gives three helpers:
  - `Authority::start(dir)`: a server-kind `App` on a temp data folder,
    reached through the in-process transport (an axum `Router` and
    `tower::ServiceExt::oneshot`).
  - `Device::new(dir, &authority)`: a desktop data folder with an engine
    whose `TeamWorker::step()` runs one loop turn on demand, with no timers.
  - `Device::offline(true)`: the transport answers every call with a
    connect error.
- **One test file runs over real TLS** on 127.0.0.1 (`sync_tls.rs`):
  - a LAN-profile authority whose leaf comes from L1's `TlsManager`
  - sync's `HttpTransport` pinned with L1's `PinnedVerifier`
  - the hello, a snapshot, a pull and a poke, end to end
  - `LeafBound` refusing a second leaf
- **Kill points** follow `tests/processes.rs`. The test re-runs its own
  binary as a child with `CREWLINE_SYNC_CHILD=<name>` and
  `CREWLINE_SYNC_FAULT=<point>`. The child calls `client::fault::hit(point)`
  (or `authority::fault::hit`), which calls `std::process::abort()` in
  debug builds. The parent then reopens the files and checks them.
- **Time** is never faked. Tests age rows by rewriting timestamps in the
  test's own database (`device.last_seen_at`, `op_receipt.created_at`,
  `last_contact_at`).
- **Data folders** are always fresh temp folders. Never
  `~/.local/share/crewline` or `~/.config/Crewline`.
- **Ports:** `ui/e2e/sync.spec.ts` runs on `CREWLINE_E2E_PORT=47220`.

### 13.2 One test per "Done looks like" item

**S1 + L2**

| # | Done looks like | Test |
|---|---|---|
| 1 | A laptop offline for a day reads the team plan, searches it and sees History, marked "Offline copy as of <time>" | `sync_s1_read.rs::offline_for_a_day_reads_searches_and_history`. Snapshot, then the device goes offline and `last_contact_at` is aged 24 h. On the copy view it checks projects, `search_tasks`, task History, timeline, and `status.as_of`. Also e2e `sync.spec.ts` "offline copy shows its as-of banner" |
| 2 | Revoking it deletes the copy at the next contact | `sync_s1_revoke.rs::revoke_deletes_copy_at_next_contact`; also `connected_device_is_wiped_within_a_poke_check` and `export_is_offered_before_the_wipe` |
| 3 | Making a member a guest deletes their copy | `sync_s1_access.rs::member_made_guest_loses_copy`; also `policy_not_allowed_wipes_every_copy` and `access_change_rebuilds_without_archive` |
| 4 | Restoring the host makes every copy archive itself and rebuild, and offer "Export what the server lost" | `sync_s1_restore.rs::restore_archives_rebuilds_and_offers_lost_export`. Two devices; backup; more changes; restore (epoch up). Both get `epoch_changed`, sign in, archive and rebuild, and `export_lost` lists exactly the changes made after the backup. Also `power_cut_rollback_in_same_epoch_resets` and `lower_epoch_is_refused` |
| 5 | A guest never gets the switch | `sync_s1_access.rs::guest_never_gets_the_switch`: sign-in answers 403 `copy_not_allowed` (`guest`); `/api/sync/local/copies` greys both choices with the reason; a guest's device row (planted by the test) gets 403 on snapshot and pull. Also e2e |
| 6 | Claude reads the copy offline with an "as of" stamp, and its writes are refused | `sync_s1_bridge.rs::bridge_reads_copy_offline_with_stamp_and_refuses_writes`; also `bridge_forwards_every_call_online`, `bridge_refuses_another_persons_token` and `bridge_asks_to_rebuild_on_schema_tag_mismatch` |
| 7 | A desktop moves to a fresh server, keeps a read-only copy, and no file is carried by hand | `sync_s1_move.rs::move_and_keep_synced_copy_needs_no_file_by_hand`; also `refused_import_unlocks`, `lost_answer_stays_moving_and_asks_status`, `import_link_is_single_use_and_expires`, `google_links_disconnect_before_upload`, `moving_lock_refuses_writes_in_window_and_mcp`, `unlock_while_moving_stops_polling_and_reports_a_fork` and `link_this_computer_after_move_by_file` |
| 8 | A teammate finds the host under "Find teams on this network" without typing an address | L2's, not sync's. L1 already has the units in `tests/lan_discovery.rs` (`txt_records_round_trip_and_bad_ones_are_dropped`, `sightings_are_classified`, `only_a_verified_higher_epoch_stops_sharing`). L2 adds the end-to-end `lan_discovery.rs::teammate_finds_host_without_typing_an_address`: advertise with mdns-sd on loopback, browse, join from the sighting, with no typed address |

**S2**

| # | Done looks like | Test |
|---|---|---|
| 1 | Two teammates reschedule the same task while the laptop host sleeps. When it wakes, one change applies, and the other is held with both values shown | `sync_s2_conflicts.rs::two_reschedules_while_host_sleeps_one_applies_one_held`: the hold's `items` carry base, mine and theirs, and the reason sentence |
| 2 | A task made offline gets WEB-57 when it syncs, and the key never changes again | `sync_s2_keys.rs::offline_create_gets_its_key_once`: `WEB-•xxxx` offline, then 57; later pulls, edits and a rebuild keep 57; a subtask made offline still points at it |
| 3 | An offline drag whose pushes changed on the server asks again | `sync_s2_preview.rs::offline_drag_with_changed_pushes_asks_again`: `push_changed` with the new preview; `apply_mine` answers `needs_confirmation`; with `confirm` it applies |
| 4 | A cycle made by two offline edits lands in "Couldn't be applied" | `sync_s2_conflicts.rs::cycle_from_two_offline_edits_is_rejected` |
| 5 | A command that keeps failing stops blocking after its limit | `sync_s2_retry.rs::failing_command_stops_blocking_after_its_limit`: 20 temporary failures from the `authority_busy` fault, then abandon, then `failed`; the commands after it apply. Also `abandon_of_an_applied_command_returns_applied` |
| 6 | A create whose answer was lost, resent after 31 days offline, makes no duplicate | `sync_s2_replay.rs::lost_create_answer_resent_after_31_days_makes_no_duplicate`: the answer is dropped; `last_seen_at` is aged 31 days, so `expired`; sign-in with `device_id`; resend gives a replay. Also `…_with_its_receipt_pruned`, which deletes the receipt; the resend is answered from `activity_event`, with no mismatch and no second task |
| 7 | A copied app folder triggers client_state_mismatch, and nothing is skipped silently | `sync_s2_replay.rs::copied_app_folder_mismatches_and_skips_nothing`: two outboxes with one `client_id`; both commands end applied, under two clients |
| 8 | Killing the app between the outbox write and the working-copy write loses nothing | `sync_crash.rs::kill_between_outbox_and_working_copy_loses_nothing` |
| 9 | Online edits on a desktop set to "Read and edit" never create a working copy | `sync_s2_online.rs::online_edits_never_make_a_working_copy`: 50 edits, bulk included; no `*.working.db` ever exists |
| 10 | Your team runs a real project on 1.0 for a week | Manual: a daily checklist in `docs/S2.md` (pending drains, holds get decided, "Export pending changes" opens, no duplicate tasks) |

### 13.3 Crash safety

All in `sync_crash.rs`, each at a named kill point:

| Test | Kill point | Then |
|---|---|---|
| `kill_between_outbox_and_working_copy_loses_nothing` | `after_outbox_commit` | the command is in the outbox; start rebuilds the working copy with it; push applies it once |
| `kill_after_working_copy_commit_runs_once` | `after_working_commit` | no rebuild needed; no duplicate replay |
| `kill_mid_pull_keeps_old_copy_and_cursor` | `after_page:2` of 3 | rows and cursor as before; the next pull completes |
| `kill_mid_snapshot_leaves_no_half_copy` | `snapshot_line:500` | `.building` is gone after start; the old copy (or none) is intact |
| `kill_during_swap_leaves_a_readable_copy` | `swap_before_rename`, `swap_after_rename` | the copy opens and passes `open_read` |
| `kill_before_push_result_is_recorded_replays` | `after_push_response` | the resend is replayed; no duplicate |
| `authority_killed_inside_command_commits_nothing` | `authority_after_effect` | no effect, no receipt, `last_device_seq` unchanged; the resend applies once |
| `kill_during_renumber_keeps_one_numbering` | `renumber_mid` | all old or all new `device_seq` |
| `rebuild_after_crash_replays_in_order` | `after_outbox_commit` with 5 queued | the working copy equals confirmed plus the 5, in order |
| `outbox_runs_with_full_sync` | none | `PRAGMA synchronous` reads 2 on every outbox connection |

### 13.4 Rule tests

| File | Tests |
|---|---|
| `sync_row_seq.rs` | `row_seq_matches_log`, `stamping_row_seq_keeps_updated_at`, `backfill_matches_log_on_upgrade` (from the schema-9 fixture), `access_version_follows_role_membership_disable`, `import_desktop_restamps_rows_with_server_seqs` |
| `sync_feed.rs` | `snapshot_holds_no_credential_rows_or_events` (seeds one event of every credential and access type), `user_rows_carry_no_email`, `user_events_keep_only_public_changes`, `unlisted_table_never_leaves`, `pages_end_on_seq_boundaries_with_at_most_5000_rows`, `pull_across_concurrent_writes_ends_at_last_page_state`, `cursor_checks_give_each_reset_why` |
| `sync_protocol.rs` | `every_json_example_in_sync_md_is_valid_json` (reads this file's `json` blocks; NDJSON blocks line by line), `protocol_types_round_trip` (fixtures in `tests/fixtures/sync/`, one per body on this page), `previous_protocol_is_served`, `outside_range_is_426_and_copy_stays_readable`, `cmd_v_current_and_previous_accepted_older_rejected` |
| `sync_hello.rs` | `hello_is_lan_answer_plus_protocols` (the `instance` part verifies with `lan::identity::verify_hello`), `hello_needs_no_credential_and_passes_setup_mode`, `sealed_authority_hello_carries_a_verified_moved_to`, `moved_to_from_another_key_is_ignored`, `leaf_bound_refuses_a_second_leaf_under_the_same_ca`, `public_server_hello_binds_public_url`, `hello_epoch_follows_a_restore_without_restart` |
| `sync_device.rs` | `sign_in_with_two_factor`, `sign_in_rate_limited`, `unknown_email_and_wrong_password_answer_alike`, `re_sign_in_keeps_device_row`, `only_token_hash_is_stored`, `expired_after_30_idle_days`, `epoch_changed_after_restore`, `device_events_never_hold_the_token`, `disable_user_revokes_devices` |
| `sync_files.rs` | `backup_never_holds_replicas_outboxes_or_tokens`, `restore_and_import_refuse_replicas`, `snapshot_is_never_opened_as_sqlite`, `sync_folder_refuses_a_copy`, `files_are_0600_and_folders_0700` |
| `sync_view.rs` | `view_guard_checks_host_origin_and_secret`, `s1_every_write_route_answers_read_only_copy`, `courtesy_lock_answers_423`, `swap_never_serves_half_a_file` |
| `sync_keyring.rs` | `session_store_forgets_on_restart`, `file_store_is_0600`, `probe_failure_offers_two_choices` (mock store) |
| `sync_s2_ci_rule.rs` | `every_copy_write_ends_applied_held_or_rejected` |
| `sync_s2_setops.rs` | `labels_and_watchers_merge_as_sets`, `set_op_with_no_change_writes_no_event` |
| `sync_s2_holds.rs` | `bulk_conflict_holds_the_whole_batch`, `apply_without_conflicts_runs_the_rest`, `later_command_on_held_field_joins_the_group`, `deleted_target_restore_and_apply`, `resolve_from_a_browser_session`, `double_resolve_applies_once`, `only_the_holds_person_resolves` |
| `sync_s2_undo.rs` | `ctrl_z_sends_inverse_with_my_values_as_base`, `undo_is_held_when_changed_since`, `undo_of_pending_batch_queues_after_it`, `revert_from_copy_is_held_on_conflict` |
| `sync_s2_mcp.rs` | `include_pending_marks_pending_and_nulls_keys`, `default_reads_are_committed_only` |
| `sync_s2_policy.rs` | `narrowed_to_read_only_still_pushes_queued_and_blocks_new` |
| `sync_s2_reset.rs` | `reset_keeps_outbox_and_resubmits_under_new_client`, `stale_resubmits_are_held`, `never_follows_resend_from_across_epochs` |
| `ui/e2e/sync.spec.ts` | the settings panel with greyed choices and reasons; the offline banner; pending badges; "Changes to review" actions; Ctrl+Z |
| `desktop/test/copies.test.js` | the window swap on reachability; the partition; the secret only for the view's origin |

## 14. Build order

**S1**
1. Step 11, the `fields.rs` lines, and `sync_row_seq.rs`.
2. `authority/hello.rs` on L1's `LanState`, with `sync_hello.rs`.
3. `level`, `feed` and `device`, with sign-in, check and revoke; the
   Devices pages and the admin CLI.
4. `protocol.rs`, then snapshot, pull and poke on the authority.
5. Spikes: keyring; and, only if the integration wave wants reqwest,
   reqwest with a preconfigured rustls config (7.3).
6. `client`: transport (`HttpTransport`, `LeafBound`), settings,
   keyring, replica (build, validate, apply, swap), then the engine.
7. The copy view, `copies.js` and the Settings panel.
8. Resets, archives, "Export what the server lost" and the wipe.
9. `crewline mcp --team`, with its spike.
10. The two moves.
11. Section 13 for S1, green.

**S2**
1. Step 12, the `W` fields and `Service::sync_command`.
2. The command catalogue on the authority, then push, holds and preview.
3. The outbox.
4. The working copy, with its spike.
5. `from_rest`, the view's writes and the CI rule.
6. Provisional keys.
7. The panel.
8. Undo.
9. `include_pending`.
10. Section 13 for S2, green.
11. The 1.0 security review, which covers device sign-in, device tokens,
    the hello, snapshot, pull and push protocol, the outbox and the copy
    filter (13 of the plan).

## 15. Judgments made here, to confirm

1. The offline-copies policy covers owners and admins too, not only
   members (5.1).
2. The copy carries a person's `role` and `disabled`, but not their email
   (5.2).
3. A cursor's `event_id` can name an event the device cannot read, and so
   reveal when it happened (6.3).
4. `update_dependency` is added to the plan's command list, because D21
   guards lag (12.1).
5. Settling a hold needs a connection. Offline, the panel only shows
   holds (6.13).
6. Ctrl+Z does not undo comments or baselines (12.10).
7. After a synced move, the owner sets the email and password at the
   server's setup page in a browser, as 9.3 says; the desktop then signs in
   (10.1).
8. Online, a rejected command goes back to the form, as in a Connected
   window, not to "Couldn't be applied" (12.5).
9. `row_seq` and `access_version` are kept by SQLite triggers rather than
   in `W::event`, so every writer is covered (4.1).
10. Contracts that other slices must accept:
    - wave 2: a `LanState` per authority (or sync's own), a retired
      listener passing `POST /api/sync/v1/hello`, the instance key in
      backups, and the new `Team` fields (1.1)
    - server: the five paths in `open_route`, and `set_disabled` calling
      `revoke_for_user` (1, 6.5)
    - optional client-chosen ids on team's comment create and schedule's
      dependency and baseline creates (12.1)
    - `team::notify` (12.7)
    - `ai::mcp::CrewlineMcp::copy` (11)
    - the admin CLI's `list-devices` and `revoke-device` in server's
      `slices/server.rs` (1)
    - `import_desktop` keeping the `import_link` row (10.1): it imports
      into the server's existing file on `feat/moves` `7cb9b5a`
      (`bundle::open_server_target`)
    - moves: `LOCK_MOVING`, and `source_moved` true for `moving` as for
      `moved` (10.1)
    - `schedule::service::move_tasks(w, ids, days)`, taken out of ai's
      `move_tasks` tool so the command and the tool share it (12.1)
11. **Sync owns `POST /api/sync/v1/hello`.** L1 built its signed hello as
    `GET /api/instance?nonce=` and registered no sync route. Sync's route
    wraps `LanState::answer` unchanged and adds the unsigned
    `sync_protocols`, `app_version` and the signed `moved_to` notice (1.1).
    On a server where wave 2 keeps no `LanState`, sync makes one from
    `InstanceKey::load_or_create`. If wave 2 adds the protocol range to
    `/api/instance` instead, the device may use that, and this route stays
    as the plan names it.
12. **Step 12 clash.** `feat/oauth` already ships `0012_oauth.sql`, and
    reserves 11 for sync with a placeholder. S1 keeps step 11. S2's step
    most likely becomes 13 (section 1). Step 10 is L1's `0010_lan.sql`.
13. Provisional keys use negative placeholder numbers in the working copy
    rather than a nullable column, so the replica keeps the workspace's
    `task` table and its search triggers (7.4, 12.8).
14. **The HTTP client.** Sync uses hyper over tokio-rustls, which
    `feat/oauth` and `feat/lan-engine` already pin, rather than L1's
    GET-only `lan::client`. It adds no crate. The bridge implements rmcp's
    `StreamableHttpClient` on that stack. The plan's reqwest spike stays
    open as an alternative (7.3, 11).
15. **`LeafBound`.** On a LAN every sync connection must present the very
    leaf the last verified hello signed, not just any leaf under the pinned
    CA (7.3). A reissued leaf costs one more hello.
16. **The `moving` lock is written by sync**, in `client::moves`, with the
    same `instance` event shape as moves' `lock`, which knows only `moved`.
    Refusal clears it with moves' own `unlock` (10.1).
17. **History in a copy has no revert links**, because `revert_link` is not
    synced (5.2).
18. **A failed Google disconnect** stops "Move and keep a synced copy" until
    the person chooses "Move anyway" or "Cancel" (10.1).
