-- Crewline schema step 2: labels. Each project has its own labels; a task
-- holds the ids of its labels as a JSON array, so a label change is one
-- field change on the task and nothing is ever hard-deleted.
CREATE TABLE label (
  id           TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspace(id),
  project_id   TEXT NOT NULL REFERENCES project(id),
  name         TEXT NOT NULL,
  colour       TEXT NOT NULL,
  created_at   TEXT NOT NULL,
  updated_at   TEXT NOT NULL,
  deleted_at   TEXT
);
CREATE INDEX label_project ON label(project_id);
CREATE TRIGGER label_updated_at AFTER UPDATE ON label FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at
  BEGIN UPDATE label SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;

ALTER TABLE task ADD COLUMN labels TEXT NOT NULL DEFAULT '[]';
