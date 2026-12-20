-- Crewline schema step 18: Google Calendar date changes come back to Crewline (docs/GOOGLE.md). Nothing here is content: these columns are push and pull state, never synced or exported; turning the switch on or off is logged as a google_link event.

-- "Bring date changes back from Google": on by default, also for links made
-- before this step. sync_token: Google's token for the next incremental
-- list of the link's calendar (never a credential); NULL until the first
-- list, and again whenever the calendar changes or the switch is turned on.
ALTER TABLE google_link ADD COLUMN two_way INTEGER NOT NULL DEFAULT 1;
ALTER TABLE google_link ADD COLUMN sync_token TEXT;
ALTER TABLE google_link ADD COLUMN last_pull_at TEXT;

-- The dates Crewline last sent for each event, so that its own changes
-- coming back from Google are never taken for an edit made there. NULL for
-- events pushed before this step, until they are pushed again.
ALTER TABLE google_event ADD COLUMN pushed_start TEXT;
ALTER TABLE google_event ADD COLUMN pushed_end TEXT;

-- Every link made before this step runs a full check at its next push, which
-- keeps the dates it sends, so date changes made in Google come back from
-- then on instead of after the next daily check.
UPDATE google_link SET check_requested = 1;
