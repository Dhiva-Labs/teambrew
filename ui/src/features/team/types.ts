// The team slice's API shapes (crates/core/src/features/team/query.rs).
import type { LogEvent } from '../../api';

export type PersonRow = {
  id: string;
  name: string;
  colour: string;
  email: string | null;
  role: string;
  can_sign_in: boolean;
  disabled: boolean;
  deleted_at: string | null;
  /** Their own timezone; null follows the workspace's. */
  timezone: string | null;
  open_tasks: number;
  /** Job title, team or department, and who they report to. */
  job_title?: string | null;
  team?: string | null;
  manager_id?: string | null;
  /** How many people report to them. */
  reports?: number;
  /** How many projects they lead. */
  leads?: number;
  /** Their own "What they can see"; null follows the workspace default. */
  visibility?: Visibility | null;
  /** "Can see: …", written out by the server. */
  can_see?: string;
};

export type VisibilityScope = 'own' | 'led' | 'reports' | 'both' | 'all';
export type Visibility = {
  scope: VisibilityScope;
  reports: boolean;
  workload: boolean;
  audit: boolean;
  exports: boolean;
};

export type Comment = {
  id: string;
  task_id: string;
  author_id: string | null;
  author_name: string | null;
  author_colour: string | null;
  body: string;
  body_html: string;
  mentions: string[];
  created_at: string;
  updated_at: string;
};

export type Notification = {
  id: string;
  kind: string;
  task_id: string;
  task_key: string | null;
  task_title: string | null;
  project_id: string | null;
  actor_name: string | null;
  event_seq: number | null;
  due: string | null;
  created_at: string;
  read_at: string | null;
};

export type NotificationSetting = { kind: string; label: string; enabled: boolean };

export type AuditEvent = LogEvent & {
  project_key: string | null;
  reverts_event_id: string | null;
  reverts_seq: number | null;
  reverted_by_batch: string | null;
};

/** GET /api/events/batches: what else a batch holds. */
export type BatchInfo = { total: number; events: AuditEvent[] };

export type Conflict = {
  event_seq?: number;
  entity_type: string;
  entity_id?: string;
  entity_key?: string | null;
  field?: string;
  fields?: string[];
  added_since?: number;
  reason?: string;
  expected?: unknown;
  current?: unknown;
  restore_to?: unknown;
  changed_in?: number | null;
  changed_by?: string | null;
};

export type RevertOutcome = { reverted: boolean; conflicts: Conflict[]; batch_id: string | null; message: string | null };

// ---- Team roles (lead_query.rs)

export type ProjectRoleName = 'lead' | 'editor' | 'commenter' | 'viewer';

export type Member = {
  user_id: string;
  name: string;
  colour: string;
  job_title: string | null;
  role: ProjectRoleName;
  workspace_role: string;
  source: 'row' | 'named' | 'workspace';
};

export type Members = { project_id: string; lead_id: string | null; members: Member[]; can_edit: boolean };

export type PermissionRow = { key: string; label: string; who: string[]; default: string[]; you: boolean };
export type Permissions = { actions: PermissionRow[]; choices: [string, string][]; can_edit: boolean };

export type AccessRequest = {
  id: string;
  kind: 'assign' | 'move';
  status: 'open' | 'approved' | 'declined' | 'withdrawn';
  project_id: string;
  project_key: string;
  task_id: string | null;
  task_key: string | null;
  task_title: string | null;
  payload: Record<string, unknown>;
  summary: string;
  note: string | null;
  requested_by: string;
  requested_by_name: string | null;
  decided_by_name: string | null;
  created_at: string;
  decided_at: string | null;
};
export type Requests = { to_decide: AccessRequest[]; mine: AccessRequest[] };

export type TeamPerson = {
  id: string;
  name: string;
  colour: string;
  job_title: string | null;
  team: string | null;
  manager_id: string | null;
  direct: boolean;
  open: number;
  overdue: number;
  due_soon: number;
  blocked: number;
  week_hours: number;
  capacity_hours: number;
};
export type MyTeam = { people: TeamPerson[]; lead_projects: string[]; reports: number; everyone: boolean; week_start: string };

export type FollowUp = {
  task_id: string;
  key: string;
  title: string;
  project_id: string;
  project_key: string;
  assignee_id: string | null;
  assignee_name: string | null;
  due: string | null;
  days_late: number;
  blocked_reason: string | null;
  review_state: string | null;
  last_nudged_at: string | null;
  last_nudged_by: string | null;
  group: 'blocked' | 'overdue' | 'due_soon';
};

export type CalTask = {
  id: string;
  key: string;
  project_id: string;
  parent_id: string | null;
  title: string;
  status: string;
  planned_start: string | null;
  planned_end: string | null;
  deadline: string | null;
  completed_at: string | null;
  milestone: boolean;
  assignee_id: string | null;
};
export type TeamCalendarData = {
  tasks: CalTask[];
  projects: { id: string; key: string; name: string; colour: string }[];
  people: { id: string; name: string; colour: string; role: string }[];
  holidays: { id: string; date: string; name: string }[];
  working_days: string;
  team: string[];
  lead_projects: string[];
  unassigned: CalTask[];
};
