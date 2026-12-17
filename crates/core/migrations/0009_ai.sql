-- Crewline schema step 9: reserved for the ai slice (docs/dev/SLICES.md); only that slice edits this file.
-- API tokens, confirm ids for big AI changes, and full-text search over tasks
-- (plan, sections 4, 10 and 11). None of these are content tables: token and
-- confirmation rows are credentials and short-lived state, and the search
-- index is rebuilt from task rows by the triggers below.

-- A personal API token. Only the SHA-256 of the token is kept; the token
-- itself is shown once. channel: stdio (only through `crewline mcp` on this
-- computer) or http (only over HTTP: the REST API and /mcp). access:
-- read_only or read_write. projects: a JSON array of project ids, or NULL
-- for every project. Checked in code, no CHECK on enum-like columns.
CREATE TABLE api_token (
  id             TEXT PRIMARY KEY,
  workspace_id   TEXT NOT NULL REFERENCES workspace(id),
  user_id        TEXT NOT NULL REFERENCES user(id),
  name           TEXT NOT NULL,
  access         TEXT NOT NULL,
  channel        TEXT NOT NULL,
  projects       TEXT,
  token_hash     TEXT NOT NULL,
  source         TEXT NOT NULL DEFAULT 'manual',  -- manual | oauth (M6)
  created_at     TEXT NOT NULL,
  updated_at     TEXT NOT NULL,
  last_used_at   TEXT,                            -- not logged (plan, section 5)
  expires_at     TEXT,                            -- none by default
  revoked_at     TEXT,
  revoked_reason TEXT
);
CREATE UNIQUE INDEX api_token_hash ON api_token(token_hash);
CREATE INDEX api_token_user ON api_token(user_id);

-- A change an AI must confirm before it is applied: more than 5 tasks moved
-- (counting dependency pushes) or anything deleted. The id is the confirm id;
-- it is bound to one token, used once, and expires after 10 minutes.
CREATE TABLE pending_confirmation (
  id          TEXT PRIMARY KEY,
  token_id    TEXT NOT NULL REFERENCES api_token(id),
  tool        TEXT NOT NULL,
  arguments   TEXT NOT NULL,   -- JSON, the tool arguments without confirm_id
  preview     TEXT NOT NULL,   -- JSON, what the change would do
  created_at  TEXT NOT NULL,
  expires_at  TEXT NOT NULL,
  used_at     TEXT
);
CREATE INDEX pending_confirmation_expires ON pending_confirmation(expires_at);

-- Full-text search over task titles and descriptions. The index keeps its
-- own copy of the text, keyed by task id (an implicit rowid would not
-- survive VACUUM). Triggers keep it in step with every write to task, from
-- any slice and any process.
CREATE VIRTUAL TABLE task_fts USING fts5(
  task_id UNINDEXED,
  title,
  description,
  tokenize = 'unicode61 remove_diacritics 2'
);
INSERT INTO task_fts (task_id, title, description) SELECT id, title, description FROM task;

CREATE TRIGGER task_fts_insert AFTER INSERT ON task FOR EACH ROW
  BEGIN INSERT INTO task_fts (task_id, title, description) VALUES (NEW.id, NEW.title, NEW.description); END;
CREATE TRIGGER task_fts_update AFTER UPDATE OF title, description ON task FOR EACH ROW
  WHEN NEW.title IS NOT OLD.title OR NEW.description IS NOT OLD.description
  BEGIN
    DELETE FROM task_fts WHERE task_id = OLD.id;
    INSERT INTO task_fts (task_id, title, description) VALUES (NEW.id, NEW.title, NEW.description);
  END;
-- Tasks are deleted softly, so this only matters for a row removed outright
-- (an import or a repair): the index never keeps text for a task that is gone.
CREATE TRIGGER task_fts_delete AFTER DELETE ON task FOR EACH ROW
  BEGIN DELETE FROM task_fts WHERE task_id = OLD.id; END;
