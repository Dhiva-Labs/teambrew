-- Crewline schema step 8: reserved for the calendar slice (docs/dev/SLICES.md); only that slice edits this file.
-- iCal feed links, Google Calendar (plan, section 8 and D23), and the
-- workspace's Google Calendar policy. Only the policy columns are content;
-- every table here is a credential or push-state table, listed in the
-- calendar slice's NOT_CONTENT, never synced and never exported.

-- The admin policy (D23): off | my_tasks | members_choose, checked in code.
-- NULL means the default, my_tasks. An optional Google Workspace domain.
ALTER TABLE workspace ADD COLUMN google_calendar TEXT;
ALTER TABLE workspace ADD COLUMN google_domain TEXT;

-- A private subscribe link (section 8): one person's tasks, or one
-- project's tasks. Only a SHA-256 hash of the secret is kept.
CREATE TABLE feed_token (
  id           TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspace(id),
  user_id      TEXT NOT NULL REFERENCES user(id),
  project_id   TEXT REFERENCES project(id),
  token_hash   TEXT NOT NULL,
  created_at   TEXT NOT NULL,
  last_used_at TEXT,
  revoked_at   TEXT
);
CREATE UNIQUE INDEX feed_token_hash ON feed_token(token_hash);
CREATE INDEX feed_token_user ON feed_token(user_id, revoked_at);

-- This install's Google client (D23). The client secret lives in the
-- secrets file, never here. kind: desktop | web, checked in code.
CREATE TABLE google_client (
  id           TEXT PRIMARY KEY,
  client_id    TEXT NOT NULL,
  kind         TEXT NOT NULL,
  public_url   TEXT,
  created_at   TEXT NOT NULL,
  updated_at   TEXT NOT NULL
);

-- One Google link per person. The refresh token is encrypted with the key
-- in the secrets file. status: active | reconnect | paused, checked in code.
CREATE TABLE google_link (
  id                 TEXT PRIMARY KEY,
  workspace_id       TEXT NOT NULL REFERENCES workspace(id),
  user_id            TEXT NOT NULL REFERENCES user(id),
  google_email       TEXT NOT NULL,
  google_hd          TEXT,              -- the ID token's hd claim, for the domain check
  calendar_id        TEXT,
  selection          TEXT NOT NULL,
  projects           TEXT NOT NULL DEFAULT '[]',
  refresh_token      TEXT,
  status             TEXT NOT NULL,
  paused_reason      TEXT,
  last_seq           INTEGER,
  last_event_id      TEXT,
  last_full_check_at TEXT,
  last_push_at       TEXT,
  last_error         TEXT,
  check_requested    INTEGER NOT NULL DEFAULT 0,
  created_at         TEXT NOT NULL,
  updated_at         TEXT NOT NULL
);
CREATE UNIQUE INDEX google_link_user ON google_link(user_id);

-- What Crewline last pushed for each task of a link. Rebuilt by a full check.
CREATE TABLE google_event (
  link_id      TEXT NOT NULL REFERENCES google_link(id),
  task_id      TEXT NOT NULL,
  event_id     TEXT NOT NULL,
  content_hash TEXT NOT NULL,
  etag         TEXT,
  pushed_at    TEXT NOT NULL,
  PRIMARY KEY (link_id, task_id)
);

-- The calendar a person's link used, kept after Disconnect so that
-- connecting the same Google account again adopts it instead of making a
-- second "Crewline: <workspace>" calendar (section 8). Not a credential.
CREATE TABLE google_calendar_kept (
  user_id      TEXT PRIMARY KEY REFERENCES user(id),
  google_email TEXT NOT NULL,
  calendar_id  TEXT NOT NULL,
  kept_at      TEXT NOT NULL
);
