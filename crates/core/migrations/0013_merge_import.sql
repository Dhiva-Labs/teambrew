-- Crewline schema step 13: importing projects into a workspace that already
-- has data (plan, milestone M7; sections 2.4, 5 and 10).
--
-- An import is one ordinary batch: no new instance and no new epoch (D17).
-- The bundle's events are copied into the log with new ids; each keeps its
-- original id in origin_event_id, so an import can be undone and repeated
-- without duplicating history.

-- The log only ever gains nullable columns (D15).
-- imported_at and import_batch_id belong to the moves slice (0005_moves.sql,
-- plan M5). On this branch 0005 is still empty, so they are added here with
-- the same names; once 0005 adds them, the integration wave deletes the next
-- two lines and the activity_event_import index below if 0005 has one.
ALTER TABLE activity_event ADD COLUMN imported_at TEXT;
ALTER TABLE activity_event ADD COLUMN import_batch_id TEXT;
ALTER TABLE activity_event ADD COLUMN origin_event_id TEXT;
CREATE INDEX activity_event_import ON activity_event(import_batch_id);
CREATE INDEX activity_event_origin ON activity_event(origin_event_id);

-- One row per import: where it came from, who brought it in, and whether it
-- was undone. Not content (never synced or exported): the rows it wrote and
-- their events are. id is the import command's batch_id, which is also the
-- import_batch_id of every event copied from the bundle.
CREATE TABLE import_batch (
  id                    TEXT PRIMARY KEY,
  workspace_id          TEXT NOT NULL REFERENCES workspace(id),
  source_instance_id    TEXT NOT NULL,
  source_workspace_name TEXT NOT NULL,
  source_mode           TEXT NOT NULL,     -- desktop | server, from the manifest; checked in code
  exported_at           TEXT NOT NULL,
  imported_by           TEXT,              -- user id, NULL for the system
  imported_at           TEXT NOT NULL,
  report                TEXT NOT NULL,     -- JSON: what the import did
  undone_at             TEXT,
  undone_by             TEXT,
  undo_batch_id         TEXT
);
CREATE INDEX import_batch_source ON import_batch(source_instance_id);
CREATE INDEX import_batch_undo ON import_batch(undo_batch_id);

-- A person named in an imported bundle, and who they are here. Each gets a
-- person without sign-in (the placeholder) at once. When their email matches
-- a member, the match waits as pending until that member confirms it; only
-- then are their tasks and comments moved to the member. A repeat import
-- finds the newest row for the source person again. A confirmed match is
-- never reused for new comments or history the person wrote: the bundle's
-- ids prove nothing, so that import adds a new row, with a new placeholder,
-- that waits for the member again.
CREATE TABLE import_person (
  id                    TEXT PRIMARY KEY,
  workspace_id          TEXT NOT NULL REFERENCES workspace(id),
  source_instance_id    TEXT NOT NULL,
  source_user_id        TEXT NOT NULL,
  source_name           TEXT NOT NULL,     -- as the source recorded them
  source_email          TEXT,
  given_email           TEXT,              -- typed by the importer for someone with none
  placeholder_id        TEXT REFERENCES user(id),
  match_user_id         TEXT REFERENCES user(id),
  status                TEXT NOT NULL,     -- placeholder | pending | confirmed | declined; checked in code
  first_import_batch_id TEXT NOT NULL,
  created_at            TEXT NOT NULL,
  decided_by            TEXT,
  decided_at            TEXT,
  decided_batch_id      TEXT               -- the confirm's batch: not a local edit to the rows it moved
);
CREATE INDEX import_person_source ON import_person(source_instance_id, source_user_id);
CREATE INDEX import_person_match ON import_person(match_user_id, status);
CREATE INDEX import_person_placeholder ON import_person(placeholder_id);

-- History an import brought back after an earlier import of it was undone.
-- The log never changes, so the copied events keep the undone import's
-- import_batch_id; a row here says that, within project_id, they belong to
-- the live import_batch_id now. Not content.
CREATE TABLE import_restore (
  undone_batch_id       TEXT NOT NULL,
  project_id            TEXT NOT NULL,
  import_batch_id       TEXT NOT NULL,
  PRIMARY KEY (undone_batch_id, project_id, import_batch_id)
);
