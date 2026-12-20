-- Crewline schema step 16: Google Drive beside Google Calendar (docs/GOOGLE.md): one Google link per person, with Calendar and Drive each on or off, the Drive folders, the workspace's backups to Drive and the files Crewline saved there. Nothing here is content: these tables are never synced or exported, and every change to them is logged as a google_link, google_drive or drive_file event.

-- A person's one Google link now carries switches for what it is used for.
-- A link made before this step is a Google Calendar link. scopes: the scopes
-- Google granted, space separated (never a token).
ALTER TABLE google_link ADD COLUMN calendar_on INTEGER NOT NULL DEFAULT 1;
ALTER TABLE google_link ADD COLUMN drive_on INTEGER NOT NULL DEFAULT 0;
ALTER TABLE google_link ADD COLUMN scopes TEXT;

-- A person's Drive folders ("Crewline – <workspace>", with Backups and
-- Reports in it) and their own Drive switches. Kept by person, not by link,
-- so connecting again finds the same folders.
CREATE TABLE google_drive (
  user_id           TEXT PRIMARY KEY REFERENCES user(id),
  folder_id         TEXT,
  backups_folder_id TEXT,
  reports_folder_id TEXT,
  weekly_report     INTEGER NOT NULL DEFAULT 0,
  last_weekly       TEXT,              -- the Monday of the last week saved by the weekly report
  last_error        TEXT,
  created_at        TEXT NOT NULL,
  updated_at        TEXT NOT NULL
);

-- The workspace's backups to Google Drive: one row ('workspace'). user_id is
-- the person whose Drive keeps them (an owner or admin chose their own);
-- NULL means off. keep: how many backups stay in Drive.
CREATE TABLE drive_backup (
  id               TEXT PRIMARY KEY,
  user_id          TEXT REFERENCES user(id),
  keep             INTEGER NOT NULL DEFAULT 14,
  last_uploaded    TEXT,               -- the local archive's name last uploaded
  last_success_at  TEXT,
  last_error       TEXT,
  last_error_at    TEXT,
  key_exported_at  TEXT,
  created_at       TEXT NOT NULL,
  updated_at       TEXT NOT NULL
);

-- A file Crewline saved in someone's Google Drive. kind: backup | report |
-- export, checked in code. deleted: the file was deleted or trashed in Drive,
-- or removed by the backups' retention; the row stays as history.
CREATE TABLE drive_file (
  id            TEXT PRIMARY KEY,
  workspace_id  TEXT NOT NULL REFERENCES workspace(id),
  kind          TEXT NOT NULL,
  name          TEXT NOT NULL,
  drive_file_id TEXT NOT NULL,
  web_view_link TEXT,
  size          INTEGER,
  google_email  TEXT NOT NULL,
  created_by    TEXT REFERENCES user(id),
  deleted       INTEGER NOT NULL DEFAULT 0,
  checked_at    TEXT,
  created_at    TEXT NOT NULL,
  updated_at    TEXT NOT NULL
);
CREATE UNIQUE INDEX drive_file_drive_id ON drive_file(drive_file_id);
CREATE INDEX drive_file_by ON drive_file(created_by, kind, deleted);
