-- Crewline schema step 3: the content schema the team, schedule, calendar,
-- server, moves and AI slices share (plan, section 4). Same rules as step 1:
-- UUIDv7 ids, workspace_id on every row, an updated_at trigger, soft delete
-- through deleted_at, no CHECK on enum-like columns. Every column here is a
-- logged column (service/fields.rs) or bookkeeping.

-- Who does a task, and who follows it (JSON array of user ids).
ALTER TABLE task ADD COLUMN assignee_id TEXT REFERENCES user(id);
ALTER TABLE task ADD COLUMN watchers TEXT NOT NULL DEFAULT '[]';
CREATE INDEX task_assignee ON task(assignee_id);

-- Moving timelines (plan, section 7): pushes follow dependencies when on.
ALTER TABLE project ADD COLUMN auto_schedule INTEGER NOT NULL DEFAULT 0;

-- An access field: written only by user_access events (plan, section 5).
ALTER TABLE user ADD COLUMN disabled INTEGER NOT NULL DEFAULT 0;

-- A person's role in one project. One row per project and person; removing
-- someone sets deleted_at, adding them back clears it.
CREATE TABLE membership (
  id           TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspace(id),
  project_id   TEXT NOT NULL REFERENCES project(id),
  user_id      TEXT NOT NULL REFERENCES user(id),
  role         TEXT NOT NULL,            -- lead | editor | commenter | viewer; checked in code
  created_at   TEXT NOT NULL,
  updated_at   TEXT NOT NULL,
  deleted_at   TEXT
);
CREATE UNIQUE INDEX membership_project_user ON membership(project_id, user_id);
CREATE INDEX membership_user ON membership(user_id);

-- predecessor -> successor. project_id is the successor's project, so the
-- event lands in that project's feed.
CREATE TABLE dependency (
  id             TEXT PRIMARY KEY,
  workspace_id   TEXT NOT NULL REFERENCES workspace(id),
  project_id     TEXT NOT NULL REFERENCES project(id),
  predecessor_id TEXT NOT NULL REFERENCES task(id),
  successor_id   TEXT NOT NULL REFERENCES task(id),
  type           TEXT NOT NULL DEFAULT 'fs',   -- finish-to-start in v1; checked in code
  lag_days       INTEGER NOT NULL DEFAULT 0,
  created_at     TEXT NOT NULL,
  updated_at     TEXT NOT NULL,
  deleted_at     TEXT
);
CREATE UNIQUE INDEX dependency_pair ON dependency(predecessor_id, successor_id);
CREATE INDEX dependency_successor ON dependency(successor_id);
CREATE INDEX dependency_project ON dependency(project_id);

-- A comment on a task: markdown, with @mentions as a JSON array of user ids.
CREATE TABLE comment (
  id           TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspace(id),
  project_id   TEXT NOT NULL REFERENCES project(id),
  task_id      TEXT NOT NULL REFERENCES task(id),
  author_id    TEXT REFERENCES user(id),
  body         TEXT NOT NULL,
  mentions     TEXT NOT NULL DEFAULT '[]',
  created_at   TEXT NOT NULL,
  updated_at   TEXT NOT NULL,
  deleted_at   TEXT
);
CREATE INDEX comment_task ON comment(task_id, created_at);
CREATE INDEX comment_project ON comment(project_id);

-- A workspace day off, YYYY-MM-DD.
CREATE TABLE holiday (
  id           TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspace(id),
  date         TEXT NOT NULL,
  name         TEXT NOT NULL,
  created_at   TEXT NOT NULL,
  updated_at   TEXT NOT NULL,
  deleted_at   TEXT
);
CREATE INDEX holiday_date ON holiday(workspace_id, date);

-- A saved copy of a project's planned dates: tasks is a JSON array of
-- {task_id, planned_start, planned_end, deadline}.
CREATE TABLE baseline (
  id           TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspace(id),
  project_id   TEXT NOT NULL REFERENCES project(id),
  name         TEXT NOT NULL,
  taken_at     TEXT NOT NULL,
  tasks        TEXT NOT NULL DEFAULT '[]',
  created_at   TEXT NOT NULL,
  updated_at   TEXT NOT NULL,
  deleted_at   TEXT
);
CREATE INDEX baseline_project ON baseline(project_id, taken_at);

CREATE TRIGGER membership_updated_at AFTER UPDATE ON membership FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at
  BEGIN UPDATE membership SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
CREATE TRIGGER dependency_updated_at AFTER UPDATE ON dependency FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at
  BEGIN UPDATE dependency SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
CREATE TRIGGER comment_updated_at AFTER UPDATE ON comment FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at
  BEGIN UPDATE comment SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
CREATE TRIGGER holiday_updated_at AFTER UPDATE ON holiday FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at
  BEGIN UPDATE holiday SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
CREATE TRIGGER baseline_updated_at AFTER UPDATE ON baseline FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at
  BEGIN UPDATE baseline SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
