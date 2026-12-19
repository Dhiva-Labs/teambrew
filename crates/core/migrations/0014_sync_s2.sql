-- Crewline schema step 14: offline edits (S2; plan, sections 2.8, 4 and 5, D21 and D22; docs/dev/SYNC.md, section 4.2). Sync slice only.
-- Uses only tables from steps 1 to 3 and its own. device_id names S1's
-- device table (step 11); it carries no REFERENCES clause because on this
-- branch step 11 is a placeholder and foreign keys are on.

-- One client lineage per copy of the app folder (plan, 2.8, Push).
-- last_device_seq is never pruned, and moves in the same transaction as
-- the command's effect and its op_receipt row.
CREATE TABLE sync_client (
  client_id       TEXT PRIMARY KEY,         -- UUIDv7, made by the device
  device_id       TEXT NOT NULL,            -- S1's device(id)
  user_id         TEXT NOT NULL REFERENCES user(id),
  last_device_seq INTEGER NOT NULL DEFAULT 0,
  created_at      TEXT NOT NULL,
  last_push_at    TEXT
);
CREATE INDEX sync_client_device ON sync_client(device_id);

-- A change held for its person (2.8, D21). Settled from any device or a browser.
CREATE TABLE sync_hold (
  id               TEXT PRIMARY KEY,        -- UUIDv7
  user_id          TEXT NOT NULL REFERENCES user(id),
  device_id        TEXT NOT NULL,           -- S1's device(id)
  client_id        TEXT NOT NULL,
  device_seq       INTEGER NOT NULL,
  client_op_id     TEXT NOT NULL,
  group_id         TEXT NOT NULL,           -- the first hold's id; later holds on the same field join it
  project_id       TEXT,                    -- for listing; NULL only for workspace-level commands
  command          TEXT NOT NULL,           -- JSON: the command as pushed (cmd, cmd_v, args, base, seen_row_seq, preview_hash, client_at)
  kind             TEXT NOT NULL,           -- field | push_changed | deleted_target; checked in code
  reason           TEXT NOT NULL,           -- the sentence the panel shows
  authority_values TEXT NOT NULL,           -- JSON: per entity and field, base / mine / theirs, and who changed it when
  preview          TEXT,                    -- JSON: the authority's push set, for push_changed and bulk holds
  preview_hash     TEXT,
  created_at       TEXT NOT NULL,
  resolved_at      TEXT,
  resolved_by      TEXT,
  resolution       TEXT,                    -- apply_mine | keep_theirs | discard | restore_and_apply | apply_all | apply_without_conflicts; checked in code
  resolution_op_id TEXT                     -- the client_op_id of the command a resolution ran
);
CREATE UNIQUE INDEX sync_hold_op ON sync_hold(client_op_id);
CREATE INDEX sync_hold_open ON sync_hold(user_id, resolved_at);
CREATE INDEX sync_hold_group ON sync_hold(group_id);

-- op_receipt gains the client lineage (plan, section 4).
ALTER TABLE op_receipt ADD COLUMN client_id TEXT;
ALTER TABLE op_receipt ADD COLUMN device_seq INTEGER;
CREATE UNIQUE INDEX op_receipt_client_seq ON op_receipt(client_id, device_seq) WHERE client_id IS NOT NULL;

-- The two nullable log columns of S2 (plan, section 5). Old events rightly have none.
ALTER TABLE activity_event ADD COLUMN origin_device_id TEXT;
ALTER TABLE activity_event ADD COLUMN client_at TEXT;
