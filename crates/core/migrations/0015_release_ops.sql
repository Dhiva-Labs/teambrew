-- Crewline schema step 15: release and operations (plan, sections 8, 9.5 and 9.6): reminders, the daily digest and the update check. Nothing here is content: these tables are never logged, synced or exported.

-- One row per reminder or digest that was claimed for sending, so a send
-- happens at most once, across restarts and across processes. A row is
-- claimed (status 'sending') inside a write transaction before anything is
-- sent. In-app reminders become 'sent' in that same transaction; an email
-- becomes 'sent' or 'failed' after the mail server answers. A row left at
-- 'sending' by a crash is never sent again: one lost email, never two.
CREATE TABLE reminder_sent (
  user_id    TEXT NOT NULL REFERENCES user(id),
  kind       TEXT NOT NULL,             -- due_tomorrow | overdue | digest; checked in code
  ref        TEXT NOT NULL,             -- "<task id>@<due date>" for a reminder, the local date for a digest
  channel    TEXT NOT NULL,             -- app | email; checked in code
  status     TEXT NOT NULL,             -- sending | sent | failed | empty; checked in code
  attempts   INTEGER NOT NULL DEFAULT 1,
  claimed_at TEXT NOT NULL,
  sent_at    TEXT,
  error      TEXT,
  PRIMARY KEY (user_id, kind, ref, channel)
);
CREATE INDEX reminder_sent_claimed ON reminder_sent(claimed_at);

-- Each person's switch for each reminder kind and for the email digest.
-- No row means on (plan, section 8: each type can be turned on or off).
CREATE TABLE reminder_pref (
  user_id    TEXT NOT NULL REFERENCES user(id),
  kind       TEXT NOT NULL,             -- due_tomorrow | overdue | digest; checked in code
  enabled    INTEGER NOT NULL,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (user_id, kind)
);

-- Install-wide operations state: the update check's switch and its last
-- answer, and each scheduler job's last run. Values are JSON.
CREATE TABLE ops_setting (
  key        TEXT PRIMARY KEY,
  value      TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
