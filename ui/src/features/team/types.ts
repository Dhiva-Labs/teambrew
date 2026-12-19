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
