-- Crewline schema step 4: the team server (plan, sections 4, 8, 9.3, 9.6 and 10). Server slice only.
-- None of these tables is content: credentials, sessions, invites, reset
-- links and server settings never travel to offline copies or exports, and
-- each change to them is logged under its own entity type (credential,
-- session, invite, reset_link, two_factor), never as a user update.

-- The instance gains its epoch (D17), its setup progress (9.3) and how it is
-- hosted. Every column is nullable or has a constant default, so the shared
-- instance insert keeps working; a server fills them when it first opens.
ALTER TABLE instance ADD COLUMN epoch_counter INTEGER NOT NULL DEFAULT 0;
ALTER TABLE instance ADD COLUMN epoch_nonce TEXT;
ALTER TABLE instance ADD COLUMN hosted_by TEXT;            -- service | desktop_app (L1); checked in code
ALTER TABLE instance ADD COLUMN setup_step INTEGER NOT NULL DEFAULT 1;
ALTER TABLE instance ADD COLUMN setup_completed_at TEXT;

-- A person's sign-in secrets. Never in the user row, never in an event.
CREATE TABLE credential (
  user_id         TEXT PRIMARY KEY REFERENCES user(id),
  password_hash   TEXT,                  -- argon2id PHC string
  password_set_at TEXT,
  totp_secret     TEXT,                  -- encrypted with the secrets-file key
  totp_enabled_at TEXT,
  totp_pending    TEXT,                  -- encrypted; set while enrolling
  totp_last_step  INTEGER,               -- a code is accepted once
  recovery_codes  TEXT NOT NULL DEFAULT '[]',  -- JSON array of SHA-256 hashes
  created_at      TEXT NOT NULL,
  updated_at      TEXT NOT NULL
);

-- One row per signed-in device. The cookie holds a random 256-bit value;
-- only its SHA-256 is kept, so a backup holds no usable session.
CREATE TABLE session (
  id           TEXT PRIMARY KEY,         -- public id (UUIDv7), shown in lists
  token_hash   TEXT NOT NULL,
  user_id      TEXT NOT NULL REFERENCES user(id),
  stage        TEXT NOT NULL,            -- full | two_factor; checked in code
  device       TEXT NOT NULL DEFAULT '',
  ip           TEXT,
  created_at   TEXT NOT NULL,
  last_seen_at TEXT NOT NULL,
  expires_at   TEXT NOT NULL             -- absolute expiry; idle expiry is checked from last_seen_at
);
CREATE UNIQUE INDEX session_token ON session(token_hash);
CREATE INDEX session_user ON session(user_id);

-- Invite links: single-use, about 7 days, revocable. Only the hash is kept.
CREATE TABLE invite (
  id             TEXT PRIMARY KEY,
  token_hash     TEXT NOT NULL,
  role           TEXT NOT NULL,          -- admin | member | guest; checked in code
  projects       TEXT NOT NULL DEFAULT '[]',  -- JSON [{project_id, role}]
  claims_user_id TEXT REFERENCES user(id),    -- a person without sign-in
  email          TEXT,
  name           TEXT,
  created_by     TEXT,
  created_at     TEXT NOT NULL,
  expires_at     TEXT NOT NULL,
  emailed_at     TEXT,
  used_at        TEXT,
  used_by        TEXT,
  revoked_at     TEXT
);
CREATE UNIQUE INDEX invite_token ON invite(token_hash);

-- Password reset links: single-use, short-lived. Only the hash is kept.
CREATE TABLE reset_link (
  id                TEXT PRIMARY KEY,
  token_hash        TEXT NOT NULL,
  user_id           TEXT NOT NULL REFERENCES user(id),
  clears_two_factor INTEGER NOT NULL DEFAULT 0,
  created_by        TEXT,                -- a user id, or 'server-admin' from the shell
  created_at        TEXT NOT NULL,
  expires_at        TEXT NOT NULL,
  used_at           TEXT
);
CREATE UNIQUE INDEX reset_link_token ON reset_link(token_hash);
CREATE INDEX reset_link_user ON reset_link(user_id);

-- Server settings kept in the database (plan, 9.4: everything that cannot
-- lock you out): email settings without the password, the last backup run,
-- the post-restore notice, the public address last served.
CREATE TABLE server_setting (
  key        TEXT PRIMARY KEY,
  value      TEXT NOT NULL,              -- JSON
  updated_at TEXT NOT NULL
);
