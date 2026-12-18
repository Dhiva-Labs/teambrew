-- Crewline schema step 11: read-only offline copies (S1; plan, sections 2.8,
-- 4, 5, 8 and D17 to D20; docs/dev/SYNC.md, section 4.1). Uses only tables
-- from steps 1 to 3 and its own. Its order matters: the updated_at triggers
-- are recreated before the backfill, or the backfill would rewrite every
-- row's updated_at.

-- 1. row_seq: the seq of the event that last changed the row (plan, section 4).
ALTER TABLE workspace  ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE user       ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE project    ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE task       ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE label      ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE membership ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE dependency ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE comment    ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE baseline   ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE holiday    ADD COLUMN row_seq INTEGER NOT NULL DEFAULT 0;

-- 2. access_version (plan, section 8): goes up on any change of role,
-- membership, guest status, sign-in or disabling. Bookkeeping, never logged.
ALTER TABLE user ADD COLUMN access_version INTEGER NOT NULL DEFAULT 1;

-- 3. The workspace policy (D20). Logged workspace fields.
ALTER TABLE workspace ADD COLUMN offline_copies TEXT NOT NULL DEFAULT 'members_choose'; -- not_allowed | read_only | members_choose; checked in code
ALTER TABLE workspace ADD COLUMN offline_max_days INTEGER;                              -- NULL: no courtesy lock

-- 4. updated_at triggers: recreated so that stamping row_seq or bumping
-- access_version never rewrites updated_at. Must come before the backfill.
-- Nor does taking a task number: project.next_task_number changes with no
-- event (task creation), so an updated_at it moved would never reach a copy.
DROP TRIGGER workspace_updated_at;
CREATE TRIGGER workspace_updated_at AFTER UPDATE ON workspace FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE workspace SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER user_updated_at;
CREATE TRIGGER user_updated_at AFTER UPDATE ON user FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq AND NEW.access_version IS OLD.access_version
  BEGIN UPDATE user SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER project_updated_at;
CREATE TRIGGER project_updated_at AFTER UPDATE ON project FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq AND NEW.next_task_number IS OLD.next_task_number
  BEGIN UPDATE project SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER task_updated_at;
CREATE TRIGGER task_updated_at AFTER UPDATE ON task FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE task SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER label_updated_at;
CREATE TRIGGER label_updated_at AFTER UPDATE ON label FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE label SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER membership_updated_at;
CREATE TRIGGER membership_updated_at AFTER UPDATE ON membership FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE membership SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER dependency_updated_at;
CREATE TRIGGER dependency_updated_at AFTER UPDATE ON dependency FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE dependency SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER comment_updated_at;
CREATE TRIGGER comment_updated_at AFTER UPDATE ON comment FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE comment SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER holiday_updated_at;
CREATE TRIGGER holiday_updated_at AFTER UPDATE ON holiday FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE holiday SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;
DROP TRIGGER baseline_updated_at;
CREATE TRIGGER baseline_updated_at AFTER UPDATE ON baseline FOR EACH ROW
  WHEN NEW.updated_at IS OLD.updated_at AND NEW.row_seq IS OLD.row_seq
  BEGIN UPDATE baseline SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = NEW.id; END;

-- 5. Backfill, once: the newest event naming each row. A row no event names
-- keeps 0 and is not touched, so its updated_at stays as it was.
UPDATE workspace  SET row_seq = (SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'workspace' AND e.entity_id = workspace.id)
  WHERE EXISTS (SELECT 1 FROM activity_event e WHERE e.entity_type = 'workspace' AND e.entity_id = workspace.id);
UPDATE user       SET row_seq = (SELECT max(e.seq) FROM activity_event e WHERE e.entity_type IN ('user', 'user_access') AND e.entity_id = user.id)
  WHERE EXISTS (SELECT 1 FROM activity_event e WHERE e.entity_type IN ('user', 'user_access') AND e.entity_id = user.id);
UPDATE project    SET row_seq = (SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'project' AND e.entity_id = project.id)
  WHERE EXISTS (SELECT 1 FROM activity_event e WHERE e.entity_type = 'project' AND e.entity_id = project.id);
UPDATE task       SET row_seq = (SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'task' AND e.entity_id = task.id)
  WHERE EXISTS (SELECT 1 FROM activity_event e WHERE e.entity_type = 'task' AND e.entity_id = task.id);
UPDATE label      SET row_seq = (SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'label' AND e.entity_id = label.id)
  WHERE EXISTS (SELECT 1 FROM activity_event e WHERE e.entity_type = 'label' AND e.entity_id = label.id);
UPDATE membership SET row_seq = (SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'membership' AND e.entity_id = membership.id)
  WHERE EXISTS (SELECT 1 FROM activity_event e WHERE e.entity_type = 'membership' AND e.entity_id = membership.id);
UPDATE dependency SET row_seq = (SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'dependency' AND e.entity_id = dependency.id)
  WHERE EXISTS (SELECT 1 FROM activity_event e WHERE e.entity_type = 'dependency' AND e.entity_id = dependency.id);
UPDATE comment    SET row_seq = (SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'comment' AND e.entity_id = comment.id)
  WHERE EXISTS (SELECT 1 FROM activity_event e WHERE e.entity_type = 'comment' AND e.entity_id = comment.id);
UPDATE baseline   SET row_seq = (SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'baseline' AND e.entity_id = baseline.id)
  WHERE EXISTS (SELECT 1 FROM activity_event e WHERE e.entity_type = 'baseline' AND e.entity_id = baseline.id);
UPDATE holiday    SET row_seq = (SELECT max(e.seq) FROM activity_event e WHERE e.entity_type = 'holiday' AND e.entity_id = holiday.id)
  WHERE EXISTS (SELECT 1 FROM activity_event e WHERE e.entity_type = 'holiday' AND e.entity_id = holiday.id);

CREATE INDEX workspace_row_seq  ON workspace(row_seq);
CREATE INDEX user_row_seq       ON user(row_seq);
CREATE INDEX project_row_seq    ON project(row_seq);
CREATE INDEX task_row_seq       ON task(row_seq);
CREATE INDEX label_row_seq      ON label(row_seq);
CREATE INDEX membership_row_seq ON membership(row_seq);
CREATE INDEX dependency_row_seq ON dependency(row_seq);
CREATE INDEX comment_row_seq    ON comment(row_seq);
CREATE INDEX baseline_row_seq   ON baseline(row_seq);
CREATE INDEX holiday_row_seq    ON holiday(row_seq);

-- 6. From now on every event stamps its row, in the same transaction, from
-- any writer (the service layer, imports, crewline mcp, admin commands).
-- The log itself is not changed: this trigger only reads NEW.
CREATE TRIGGER activity_event_row_seq AFTER INSERT ON activity_event FOR EACH ROW BEGIN
  UPDATE workspace  SET row_seq = NEW.seq WHERE NEW.entity_type = 'workspace'  AND id = NEW.entity_id;
  UPDATE user       SET row_seq = NEW.seq WHERE NEW.entity_type IN ('user', 'user_access') AND id = NEW.entity_id;
  UPDATE project    SET row_seq = NEW.seq WHERE NEW.entity_type = 'project'    AND id = NEW.entity_id;
  UPDATE task       SET row_seq = NEW.seq WHERE NEW.entity_type = 'task'       AND id = NEW.entity_id;
  UPDATE label      SET row_seq = NEW.seq WHERE NEW.entity_type = 'label'      AND id = NEW.entity_id;
  UPDATE membership SET row_seq = NEW.seq WHERE NEW.entity_type = 'membership' AND id = NEW.entity_id;
  UPDATE dependency SET row_seq = NEW.seq WHERE NEW.entity_type = 'dependency' AND id = NEW.entity_id;
  UPDATE comment    SET row_seq = NEW.seq WHERE NEW.entity_type = 'comment'    AND id = NEW.entity_id;
  UPDATE baseline   SET row_seq = NEW.seq WHERE NEW.entity_type = 'baseline'   AND id = NEW.entity_id;
  UPDATE holiday    SET row_seq = NEW.seq WHERE NEW.entity_type = 'holiday'    AND id = NEW.entity_id;
END;

-- 7. access_version follows every access change, from any writer.
CREATE TRIGGER user_access_version AFTER UPDATE OF role, can_sign_in, disabled ON user FOR EACH ROW
  WHEN NEW.role IS NOT OLD.role OR NEW.can_sign_in IS NOT OLD.can_sign_in OR NEW.disabled IS NOT OLD.disabled
  BEGIN UPDATE user SET access_version = access_version + 1 WHERE id = NEW.id; END;
CREATE TRIGGER membership_access_version_insert AFTER INSERT ON membership FOR EACH ROW
  BEGIN UPDATE user SET access_version = access_version + 1 WHERE id = NEW.user_id; END;
CREATE TRIGGER membership_access_version_update AFTER UPDATE OF role, deleted_at, user_id ON membership FOR EACH ROW
  WHEN NEW.role IS NOT OLD.role OR NEW.deleted_at IS NOT OLD.deleted_at OR NEW.user_id IS NOT OLD.user_id
  BEGIN
    UPDATE user SET access_version = access_version + 1 WHERE id = NEW.user_id;
    UPDATE user SET access_version = access_version + 1 WHERE id = OLD.user_id AND OLD.user_id IS NOT NEW.user_id;
  END;

-- 8. Devices: one row per computer that keeps an offline copy (plan,
-- section 8). Not content: never logged as content, synced or exported.
CREATE TABLE device (
  id             TEXT PRIMARY KEY,          -- UUIDv7
  user_id        TEXT NOT NULL REFERENCES user(id),
  name           TEXT NOT NULL,             -- "Ravi's ThinkPad", from the sign-in form
  token_hash     TEXT NOT NULL,             -- SHA-256 hex of the device token
  epoch_counter  INTEGER NOT NULL,          -- the epoch the token is bound to (D17, D19)
  epoch_nonce    TEXT NOT NULL,
  app_version    TEXT NOT NULL,
  sync_protocol  INTEGER NOT NULL,
  offline_level  TEXT NOT NULL,             -- read_only | read_edit: what the person chose; checked in code
  created_at     TEXT NOT NULL,
  signed_in_at   TEXT NOT NULL,             -- the last device sign-in (a re-sign-in keeps the row)
  last_seen_at   TEXT NOT NULL,             -- 30 days after this, the token is expired
  last_seen_ip   TEXT,
  revoked_at     TEXT,
  revoked_by     TEXT,                      -- a user id, 'server-admin' or 'system'
  revoked_reason TEXT                       -- revoked | disabled | made_guest | policy | signed_out
);
CREATE UNIQUE INDEX device_token ON device(token_hash);
CREATE INDEX device_user ON device(user_id, revoked_at);

-- 9. The one-time import link for "Move and keep a synced copy" (2.4, 9.3
-- Step 1): single-use for the upload, 10 minutes; status for 7 days.
CREATE TABLE import_link (
  id                TEXT PRIMARY KEY,       -- UUIDv7
  token_hash        TEXT NOT NULL,          -- SHA-256 hex; the token is only ever after '#'
  created_at        TEXT NOT NULL,
  upload_expires_at TEXT NOT NULL,          -- created_at + 10 minutes
  used_at           TEXT,                   -- the upload started
  status_expires_at TEXT,                   -- used_at + 7 days
  state             TEXT NOT NULL,          -- waiting | uploading | importing | imported | refused; checked in code
  reason            TEXT,                   -- why it was refused, in words
  owner_ready_at    TEXT                    -- the owner set an email and password
);
CREATE UNIQUE INDEX import_link_token ON import_link(token_hash);
