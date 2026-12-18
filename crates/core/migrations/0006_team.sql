-- Crewline schema step 6: the team slice (docs/dev/SLICES.md). Nothing here is content: these tables are never logged or synced.

-- In-app notifications (plan, section 8). One row per person and cause;
-- `ref` is the causing event's id, or the due date for a reminder, so the
-- same cause never notifies twice.
CREATE TABLE notification (
  id          TEXT PRIMARY KEY,
  user_id     TEXT NOT NULL REFERENCES user(id),
  kind        TEXT NOT NULL,        -- assigned | mentioned | comment | dates_moved | due_tomorrow | overdue; checked in code
  event_seq   INTEGER,              -- the causing event; NULL for reminders
  task_id     TEXT NOT NULL,
  project_id  TEXT,
  actor_id    TEXT,
  ref         TEXT NOT NULL,
  created_at  TEXT NOT NULL,
  read_at     TEXT
);
CREATE UNIQUE INDEX notification_once ON notification(user_id, kind, task_id, ref);
CREATE INDEX notification_user ON notification(user_id, created_at);

-- Each person's switch per notification kind. No row means on.
CREATE TABLE notification_setting (
  user_id    TEXT NOT NULL REFERENCES user(id),
  kind       TEXT NOT NULL,
  enabled    INTEGER NOT NULL,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (user_id, kind)
);

-- How far the notifier has read the log: the seq, with the event id there,
-- so a restore that rolls seq back is noticed.
CREATE TABLE team_cursor (
  name     TEXT PRIMARY KEY,
  seq      INTEGER NOT NULL,
  event_id TEXT
);
INSERT INTO team_cursor (name, seq, event_id)
  SELECT 'notify', coalesce(max(seq), 0), (SELECT id FROM activity_event ORDER BY seq DESC LIMIT 1) FROM activity_event;

-- Which batches were reverts, and of what. The log rows themselves are
-- never edited (plan, section 5).
CREATE TABLE revert_link (
  batch_id        TEXT PRIMARY KEY,
  source_event_id TEXT NOT NULL,
  whole_batch     INTEGER NOT NULL,
  created_at      TEXT NOT NULL
);
CREATE INDEX revert_link_source ON revert_link(source_event_id);
