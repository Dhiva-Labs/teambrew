-- Crewline schema step 5: the moves slice (docs/dev/SLICES.md): where the workspace lives, the lock after a move, and imported events.

-- The lock (plan, section 4, Instance): NULL while this file is the
-- authority; 'moved' once "Move to a server" wrote the workspace file
-- (later reasons: moving, made_local, relocated, superseded; checked in
-- code, no CHECK). moved_to is the server's address, when one was given.
-- Every write is refused while lock is set, except the lock's own events.
ALTER TABLE instance ADD COLUMN lock TEXT;
ALTER TABLE instance ADD COLUMN moved_to TEXT;
ALTER TABLE instance ADD COLUMN locked_at TEXT;

-- Set on every event an import brought in (plan, section 5): when it was
-- imported here, and the import's own batch. Old and native events have
-- neither. Nullable ADD COLUMNs only: the log is never rebuilt.
ALTER TABLE activity_event ADD COLUMN imported_at TEXT;
ALTER TABLE activity_event ADD COLUMN import_batch_id TEXT;
CREATE INDEX activity_event_import ON activity_event(import_batch_id);
