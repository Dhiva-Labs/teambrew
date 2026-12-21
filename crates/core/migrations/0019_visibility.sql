-- Teambrew schema step 19: what a lead or manager can see (docs/dev/PLAN-reports-roles.md, part A.5). Every new column is nullable, and NULL means the default, so rows made before this step need no rewrite.

-- A person's own "What they can see", as JSON {scope, reports, workload,
-- audit, exports}: scope is own | led | reports | both | all, and each
-- switch is true or false. NULL follows the workspace's "See Workload and
-- Reports for everyone" (features/server/roles.rs). A public field, written
-- through `user` events; only owners and admins set it.
ALTER TABLE user ADD COLUMN visibility TEXT;

-- A project's named lead (project.lead_id) is kept to the lead its Members
-- show. Projects whose lead_id had drifted from their lead rows are put
-- right by a logged system command when the workspace's own program opens
-- it (features/server/service.rs, `fix_project_leads`), never here: a raw
-- UPDATE would be a content change the log does not hold.
