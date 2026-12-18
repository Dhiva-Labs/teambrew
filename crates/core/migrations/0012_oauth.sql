-- Crewline schema step 12: OAuth 2.1 for /mcp on servers on public HTTPS (plan, 11.4, M6; docs/OAUTH.md).
-- None of these are content tables (features::oauth::NOT_CONTENT): they hold
-- credentials and short-lived sign-in state, so they are never synced or
-- exported. Every secret here is kept only as its SHA-256 (hex); the secret
-- itself is shown once, to the client. Grants and revocations are logged as
-- api_token events by features/oauth/service.rs; requests, codes and token
-- rotation are churn and are not logged (plan, section 5). Enum-like columns
-- are checked in code, with no CHECK. Foreign keys name only step-1 tables.

-- A consent page that was shown: made once the person is signed in and the
-- client's metadata document checked out. The id travels in the consent
-- form; only its hash is kept. Single use, about 10 minutes.
CREATE TABLE oauth_request (
  id             TEXT PRIMARY KEY,
  id_hash        TEXT NOT NULL,
  user_id        TEXT NOT NULL REFERENCES user(id),
  client_id      TEXT NOT NULL,          -- the client's metadata document URL (CIMD)
  client_name    TEXT NOT NULL,
  redirect_uri   TEXT NOT NULL,
  code_challenge TEXT NOT NULL,          -- PKCE S256
  scope          TEXT NOT NULL,          -- what was asked for: "read" or "read write"
  resource       TEXT NOT NULL,          -- this server's /mcp URL
  state          TEXT,
  created_at     TEXT NOT NULL,
  expires_at     TEXT NOT NULL,
  used_at        TEXT
);
CREATE UNIQUE INDEX oauth_request_hash ON oauth_request(id_hash);
CREATE INDEX oauth_request_expires ON oauth_request(expires_at);

-- A grant: one member's consent for one client, the credential the access
-- and refresh tokens belong to. Revoking it cuts off only this member's
-- connection. api_token_id is the ApiToken row the integration maps it to
-- (source oauth, channel http), when there is one.
CREATE TABLE oauth_grant (
  id             TEXT PRIMARY KEY,
  workspace_id   TEXT NOT NULL REFERENCES workspace(id),
  user_id        TEXT NOT NULL REFERENCES user(id),
  name           TEXT NOT NULL,          -- "Claude (claude.ai)": the agent name in the log
  client_id      TEXT NOT NULL,
  client_host    TEXT NOT NULL,
  redirect_uri   TEXT NOT NULL,
  scope          TEXT NOT NULL,          -- what was granted: "read" or "read write"
  access         TEXT NOT NULL,          -- read_only | read_write
  resource       TEXT NOT NULL,          -- the audience: this server's /mcp URL
  channel        TEXT NOT NULL DEFAULT 'http',
  source         TEXT NOT NULL DEFAULT 'oauth',
  api_token_id   TEXT,
  created_at     TEXT NOT NULL,
  updated_at     TEXT NOT NULL,
  last_used_at   TEXT,                   -- not logged (plan, section 5)
  revoked_at     TEXT,
  revoked_reason TEXT
);
CREATE INDEX oauth_grant_user ON oauth_grant(user_id);
CREATE INDEX oauth_grant_api_token ON oauth_grant(api_token_id);

-- An authorization code: single use, short-lived, bound to the client, the
-- redirect URI, the PKCE challenge and the resource. grant_id is set when
-- it is redeemed, so a second use can revoke what the first one made.
CREATE TABLE oauth_code (
  id             TEXT PRIMARY KEY,
  code_hash      TEXT NOT NULL,
  user_id        TEXT NOT NULL REFERENCES user(id),
  client_id      TEXT NOT NULL,
  client_name    TEXT NOT NULL,
  redirect_uri   TEXT NOT NULL,
  code_challenge TEXT NOT NULL,
  scope          TEXT NOT NULL,
  resource       TEXT NOT NULL,
  created_at     TEXT NOT NULL,
  expires_at     TEXT NOT NULL,
  used_at        TEXT,
  grant_id       TEXT REFERENCES oauth_grant(id)
);
CREATE UNIQUE INDEX oauth_code_hash ON oauth_code(code_hash);
CREATE INDEX oauth_code_expires ON oauth_code(expires_at);

-- Access and refresh tokens of a grant. kind: access | refresh. A refresh
-- token is used once: rotated_at is set when it is exchanged, and the row
-- stays, so presenting it again is caught as reuse and revokes the grant.
CREATE TABLE oauth_token (
  id           TEXT PRIMARY KEY,
  grant_id     TEXT NOT NULL REFERENCES oauth_grant(id),
  kind         TEXT NOT NULL,
  token_hash   TEXT NOT NULL,
  scope        TEXT NOT NULL,
  created_at   TEXT NOT NULL,
  expires_at   TEXT NOT NULL,
  rotated_at   TEXT
);
CREATE UNIQUE INDEX oauth_token_hash ON oauth_token(token_hash);
CREATE INDEX oauth_token_grant ON oauth_token(grant_id, kind);
CREATE INDEX oauth_token_expires ON oauth_token(expires_at);
