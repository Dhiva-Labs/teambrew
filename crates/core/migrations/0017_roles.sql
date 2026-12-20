-- Crewline schema step 17: team roles and the lead's follow-ups (docs/dev/PLAN-reports-roles.md, parts A and C). Every new column is nullable, and NULL means the default, so rows made before this step need no rewrite.

-- A person's job title, team or department, and who they report to. Public
-- fields, written through `user` events.
ALTER TABLE user ADD COLUMN job_title TEXT;
ALTER TABLE user ADD COLUMN team TEXT;
ALTER TABLE user ADD COLUMN manager_id TEXT REFERENCES user(id);
CREATE INDEX user_manager ON user(manager_id);

-- Who reviews a task, and where its review is: NULL (none asked), ready,
-- approved or changes; checked in code. blocked_reason: NULL when the task
-- is not blocked, else why it is.
ALTER TABLE task ADD COLUMN reviewer_id TEXT REFERENCES user(id);
ALTER TABLE task ADD COLUMN review_state TEXT;
ALTER TABLE task ADD COLUMN blocked_reason TEXT;
CREATE INDEX task_reviewer ON task(reviewer_id);

-- When 1, a task enters a done status only after its reviewer approves it.
-- NULL or 0: off.
ALTER TABLE project ADD COLUMN require_review INTEGER;

-- Who may do the sensitive actions, as JSON {action: [who, ...]}; NULL, or
-- an action left out, keeps the default (features/server/roles.rs).
ALTER TABLE workspace ADD COLUMN permissions TEXT;

-- "Ask the lead": a change someone may not make, proposed to the people who
-- may. Not content: never synced or exported. Every change to a request is
-- logged as an access_request event, and the approved change itself is the
-- approver's command, in the same batch. kind: assign | move | ...; checked
-- in code. status: open | approved | declined | withdrawn.
CREATE TABLE access_request (
  id           TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspace(id),
  project_id   TEXT NOT NULL REFERENCES project(id),
  task_id      TEXT REFERENCES task(id),
  kind         TEXT NOT NULL,
  payload      TEXT NOT NULL DEFAULT '{}',
  note         TEXT,
  requested_by TEXT NOT NULL REFERENCES user(id),
  status       TEXT NOT NULL DEFAULT 'open',
  decided_by   TEXT REFERENCES user(id),
  decided_at   TEXT,
  created_at   TEXT NOT NULL,
  updated_at   TEXT NOT NULL
);
CREATE INDEX access_request_project ON access_request(project_id, status);
CREATE INDEX access_request_by ON access_request(requested_by, status);

-- A lead's nudge on a task: one row per nudge, logged as a follow_up event,
-- which notifies the person nudged. Not content.
CREATE TABLE follow_up (
  id           TEXT PRIMARY KEY,
  workspace_id TEXT NOT NULL REFERENCES workspace(id),
  project_id   TEXT NOT NULL REFERENCES project(id),
  task_id      TEXT NOT NULL REFERENCES task(id),
  to_user      TEXT NOT NULL REFERENCES user(id),
  by_user      TEXT REFERENCES user(id),
  note         TEXT,
  created_at   TEXT NOT NULL
);
CREATE INDEX follow_up_task ON follow_up(task_id, created_at);
