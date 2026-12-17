-- Crewline schema step 1: the instance, workspace, people, projects, tasks,
-- the append-only activity log and op receipts.
-- Rules (plan, sections 4 and 5): UUIDv7 ids, soft delete through deleted_at,
-- fractional sort_key strings, no CHECK on enum-like columns.

CREATE TABLE instance (
  id                 INTEGER PRIMARY KEY,
  mode               TEXT NOT NULL,      -- desktop | server | replica; checked in code, no CHECK
  instance_id        TEXT NOT NULL,      -- UUIDv7; public, guards against mix-ups
  created_at         TEXT NOT NULL,
  created_by_version TEXT NOT NULL
);

CREATE TABLE workspace (
  id           TEXT PRIMARY KEY,
  name         TEXT NOT NULL,
  timezone     TEXT NOT NULL,
  working_days TEXT NOT NULL,            -- ISO weekdays, e.g. "1,2,3,4,5"
  created_at   TEXT NOT NULL,
  updated_at   TEXT NOT NULL
);

CREATE TABLE user (
  id           TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspace(id),
  name         TEXT NOT NULL,
  colour       TEXT NOT NULL,
  timezone     TEXT,
  email        TEXT,
  role         TEXT NOT NULL,            -- access field: written only by user_access events
  can_sign_in  INTEGER NOT NULL DEFAULT 0,  -- access field
  created_at   TEXT NOT NULL,
  updated_at   TEXT NOT NULL,
  deleted_at   TEXT
);

CREATE TABLE project (
  id               TEXT PRIMARY KEY,
  workspace_id     TEXT NOT NULL REFERENCES workspace(id),
  key              TEXT NOT NULL,
  name             TEXT NOT NULL,
  colour           TEXT NOT NULL,
  icon             TEXT,
  status           TEXT NOT NULL,        -- planned | active | on_hold | done | archived
  lead_id          TEXT REFERENCES user(id),
  description      TEXT NOT NULL DEFAULT '',
  statuses         TEXT NOT NULL,        -- JSON: the task status columns of this project
  next_task_number INTEGER NOT NULL DEFAULT 1,
  sort_key         TEXT NOT NULL,
  created_at       TEXT NOT NULL,
  updated_at       TEXT NOT NULL,
  deleted_at       TEXT
);
CREATE UNIQUE INDEX project_key ON project(workspace_id, key);

CREATE TABLE task (
  id             TEXT PRIMARY KEY,
  workspace_id   TEXT NOT NULL REFERENCES workspace(id),
  project_id     TEXT NOT NULL REFERENCES project(id),
  number         INTEGER NOT NULL,       -- the 42 of WEB-42, assigned by the authority
  parent_id      TEXT REFERENCES task(id),
  title          TEXT NOT NULL,
  description    TEXT NOT NULL DEFAULT '',
  status         TEXT NOT NULL,
  priority       TEXT NOT NULL DEFAULT 'normal',
  planned_start  TEXT,                   -- YYYY-MM-DD in the workspace timezone
  planned_end    TEXT,
  deadline       TEXT,
  actual_start   TEXT,
  completed_at   TEXT,                   -- the result date; set on entering a done status, editable
  estimate_hours REAL,
  progress       INTEGER NOT NULL DEFAULT 0,
  milestone      INTEGER NOT NULL DEFAULT 0,
  sort_key       TEXT NOT NULL,
  created_at     TEXT NOT NULL,
  updated_at     TEXT NOT NULL,
  deleted_at     TEXT
);
CREATE UNIQUE INDEX task_key ON task(project_id, number);
CREATE INDEX task_project ON task(project_id, sort_key);
CREATE INDEX task_parent ON task(parent_id);

-- updated_at follows every change, even one that forgets to set it.
CREATE TRIGGER workspace_updated_at AFTER UPDATE ON workspace FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at
  BEGIN UPDATE workspace SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
CREATE TRIGGER user_updated_at AFTER UPDATE ON user FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at
  BEGIN UPDATE user SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
CREATE TRIGGER project_updated_at AFTER UPDATE ON project FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at
  BEGIN UPDATE project SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
CREATE TRIGGER task_updated_at AFTER UPDATE ON task FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at
  BEGIN UPDATE task SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;

-- The activity log, in the M0 shape (plan D15 and section 5). It is never
-- rebuilt and only ever gains nullable columns.
CREATE TABLE activity_event (
  seq          INTEGER PRIMARY KEY, -- commit order on this authority; never an implicit rowid
  id           TEXT NOT NULL,       -- UUIDv7, the public event id; never a cursor
  workspace_id TEXT NOT NULL,
  project_id   TEXT,                -- every project-scoped event; NULL only for workspace-level and security events
  at           TEXT NOT NULL,       -- UTC, milliseconds, set by the authority inside the write transaction
  actor_id     TEXT,                -- NULL for system
  via          TEXT NOT NULL,       -- web|app|api|mcp|cli|system; checked in code, no CHECK
  agent        TEXT,
  entity_type  TEXT NOT NULL,       -- checked in code, no CHECK
  entity_id    TEXT NOT NULL,
  action       TEXT NOT NULL,       -- checked in code, no CHECK
  changes      TEXT NOT NULL,       -- JSON [{field, old, new}]
  batch_id     TEXT,
  client_op_id TEXT
);
CREATE UNIQUE INDEX activity_event_id     ON activity_event(id);
CREATE INDEX        activity_event_project ON activity_event(project_id, seq);
CREATE INDEX        activity_event_entity  ON activity_event(entity_type, entity_id, seq);
CREATE INDEX        activity_event_batch   ON activity_event(batch_id);
CREATE INDEX        activity_event_op      ON activity_event(client_op_id);
CREATE TRIGGER activity_event_no_update BEFORE UPDATE ON activity_event
  BEGIN SELECT RAISE(ABORT, 'activity_event is append-only'); END;
CREATE TRIGGER activity_event_no_delete BEFORE DELETE ON activity_event
  BEGIN SELECT RAISE(ABORT, 'activity_event is append-only'); END;

-- Retried requests are answered from here, never applied twice. Mutable;
-- rows are pruned after 30 days.
CREATE TABLE op_receipt (
  client_op_id TEXT PRIMARY KEY,
  actor_id     TEXT,
  batch_id     TEXT,
  created_at   TEXT NOT NULL,
  response     TEXT NOT NULL
);
CREATE INDEX op_receipt_created ON op_receipt(created_at);
