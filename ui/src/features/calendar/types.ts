// The calendar slice's API shapes (crates/core/src/features/calendar).

export type FeedLink = {
  id: string;
  project_id: string | null;
  project_key: string | null;
  project_name: string | null;
  created_at: string;
  last_used_at: string | null;
};

export type Feeds = { server: boolean; feeds: FeedLink[] };

export type GoogleLink = {
  id: string;
  google_email: string;
  calendar_id: string | null;
  selection: 'mine' | 'projects';
  projects: string[];
  // disconnecting: Disconnect couldn't reach Google; the link has stopped,
  // and Teambrew finishes it once Google answers.
  status: 'active' | 'reconnect' | 'paused' | 'disconnecting';
  // Paused: 'calendar_deleted' or 'other_copy'. Disconnecting: why it was
  // disconnected ('disconnected', 'policy', 'person_disabled' and so on).
  paused_reason: string | null;
  last_push_at: string | null;
  last_full_check_at: string | null;
  last_error: string | null;
  // Google Calendar and Google Drive share the link; each is on or off.
  calendar_on: boolean;
  drive_on: boolean;
  // "Bring date changes back from Google": moving an event there changes
  // the task's dates here. On by default.
  two_way: boolean;
  last_pull_at: string | null;
};

export type GoogleStatus = {
  mode: 'desktop' | 'server';
  client: {
    client_id: string;
    kind: 'desktop' | 'web';
    public_url: string | null;
    redirect_uri: string | null;
    has_secret: boolean;
    // Came with Teambrew: a bundled Desktop app client, or Dhiva Labs' relay.
    bundled: boolean;
    // On a team server: the relay's address, when it connects through it.
    relay: string | null;
  } | null;
  policy: { google_calendar: 'off' | 'my_tasks' | 'members_choose'; google_domain: string | null };
  calendar_name: string;
  link: GoogleLink | null;
  // Owners and admins may use their own Google client (Advanced).
  can_admin: boolean;
};

export type SavedFile = {
  id: string;
  kind: 'backup' | 'report' | 'export';
  name: string;
  drive_file_id: string;
  web_view_link: string | null;
  size: number | null;
  google_email: string;
  created_by: string | null;
  // Deleted or trashed in Drive, or removed by the backups' retention.
  deleted: boolean;
  created_at: string;
};

export type DriveStatus = {
  mode: 'desktop' | 'server';
  client: boolean;
  connected: boolean;
  link: { google_email: string; status: GoogleLink['status']; calendar_on: boolean; drive_on: boolean } | null;
  folder_url: string | null;
  weekly_report: boolean;
  last_weekly: string | null;
  last_error: string | null;
  can_back_up: boolean;
  // Why Drive saves nothing here (an offline copy, a moved or read-only workspace).
  writable: string | null;
  backup: {
    on: boolean;
    mine: boolean;
    by: string | null;
    google_email: string | null;
    keep: number;
    last_uploaded: string | null;
    last_success_at: string | null;
    last_error: string | null;
    last_error_at: string | null;
    key_exported_at: string | null;
  } | null;
  files: SavedFile[];
};

export type DriveBackup = { id: string; name: string; size: number | null; created_time: string | null; web_view_link: string | null };

export type Disconnected = {
  events_removed: number;
  revoked: boolean;
  /** Google couldn't be reached: the link stopped, and Teambrew finishes later. */
  pending: boolean;
  message: string;
};

export type FlowStatus =
  | { state: 'waiting' }
  | { state: 'confirm'; email: string }
  | { state: 'failed'; message: string };

export type DoneRow = {
  task_id: string;
  key: string;
  title: string;
  project_id: string;
  project_key: string;
  project_name: string;
  project_colour: string;
  assignee_id: string | null;
  assignee_name: string | null;
  planned_end: string | null;
  deadline: string | null;
  completed_at: string;
  against: 'planned_end' | 'deadline' | null;
  days_late: number | null;
  milestone: boolean;
};

export type Totals = {
  done: number;
  on_time: number;
  late: number;
  no_date: number;
  on_time_rate: number | null;
  late_days: number;
  avg_days_late: number | null;
};

export type Group = { id: string | null; name: string; colour: string | null; totals: Totals; tasks: DoneRow[] };

export type OpenRow = {
  task_id: string;
  key: string;
  title: string;
  project_key: string;
  project_name: string;
  assignee_name: string | null;
  status_name: string;
  planned_end: string | null;
  deadline: string | null;
  due: string;
  days_over: number;
};

export type DoneReportData = {
  from: string;
  to: string;
  today: string;
  totals: Totals;
  by_project: Group[];
  by_person: Group[];
  tasks: DoneRow[];
  overdue: OpenRow[];
  due_soon: OpenRow[];
  soon_days: number;
  workspace: string;
};

/** GET /api/calendar/report/delivered (calendar/delivered.rs). */
export type Bucket = { start: string; end: string; label: string; done: number; on_time: number; late: number; no_date: number };

export type BurnPoint = {
  date: string;
  label: string;
  scope: number | null;
  done: number | null;
  baseline: number | null;
  scope_hours: number | null;
  done_hours: number | null;
  baseline_hours: number | null;
};

export type Burn = { project_id: string; key: string; name: string; colour: string; baseline_name: string | null; points: BurnPoint[] };

export type SlipBar = {
  project_id: string;
  key: string;
  name: string;
  colour: string;
  baseline_name: string | null;
  baseline_end: string | null;
  planned_end: string | null;
  actual_end: string | null;
  open: number;
  drift_days: number | null;
};

export type Slip = DoneRow & { note: string | null };

export type LoadWeek = { start: string; end: string; working_days: number; capacity_hours: number };
export type LoadCell = { hours: number; over: boolean };
export type PersonLoad = { id: string | null; name: string; colour: string; inactive: boolean; weeks: LoadCell[]; total_hours: number; over_weeks: number };
export type Workload = { weeks: LoadWeek[]; people: PersonLoad[]; unassigned: PersonLoad; undated: number; hours_per_day: number };

export type Delivered = {
  from: string;
  to: string;
  today: string;
  bucket: 'week' | 'month';
  workspace: string;
  project: string | null;
  person: string | null;
  team: string | null;
  /** "Reports to Asha Rao". */
  manager: string | null;
  /** False when the reader sees only the projects they lead, their people and their own tasks. */
  everyone: boolean;
  totals: Totals;
  throughput: Bucket[];
  by_project: Group[];
  by_person: Group[];
  milestones: { planned: number; hit: number; finished: DoneRow[] };
  slips: Slip[];
  burn: Burn[];
  slippage: SlipBar[];
  workload: Workload;
  tasks: DoneRow[];
};

export type ImportPreview = {
  headers: string[];
  sample: string[][];
  rows: number;
  mapping: (string | null)[];
  fields: string[];
  has_title: boolean;
  ready: number;
  problems: { row: number; message: string }[];
  problem_count: number;
  too_many: boolean;
  max_rows: number;
};

export type ImportResult = {
  created: number;
  skipped: { row: number; message: string }[];
  task_ids: string[];
  batch_id: string;
  event_id: string | null;
};

/** Plain names for the task fields a CSV column can fill. */
export const IMPORT_FIELD_NAMES: Record<string, string> = {
  title: 'Title',
  description: 'Description',
  status: 'Status',
  priority: 'Priority',
  planned_start: 'Planned start',
  planned_end: 'Planned end',
  deadline: 'Deadline',
  actual_start: 'Actual start',
  completed_at: 'Finished',
  estimate_hours: 'Estimate (hours)',
  progress: 'Progress (%)',
  milestone: 'Milestone',
  labels: 'Labels',
  assignee: 'Assignee',
};

/** A date as YYYY-MM-DD in this computer's time. */
export function isoDay(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

/** "3 days late", "On time", "2 days early", "No planned date". */
export function resultText(days: number | null): string {
  if (days === null) return 'No planned date';
  if (days === 0) return 'On time';
  const n = Math.abs(days);
  return `${n} day${n === 1 ? '' : 's'} ${days > 0 ? 'late' : 'early'}`;
}

/** 2026-12-17T14:30:05Z -> "17 Dec, 14:30". */
export function when(at: string | null): string {
  if (!at) return 'never';
  const d = new Date(at);
  return d.toLocaleString('en-GB', { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit', hour12: false });
}

/** Builds a query string, leaving out empty values. */
export function qs(params: Record<string, string | null | undefined>): string {
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v) p.set(k, v);
  const s = p.toString();
  return s ? `?${s}` : '';
}

/** Downloads a file from the app's own address. A fetch, so the request
 * carries what the window adds to it; then a save through a blob link. */
export async function downloadFile(path: string): Promise<void> {
  const res = await fetch(path, { headers: { Accept: '*/*' } });
  if (!res.ok) {
    let msg = `Download failed (${res.status})`;
    try {
      msg = (await res.json()).error ?? msg;
    } catch {
      // not JSON
    }
    throw new Error(msg);
  }
  const blob = await res.blob();
  const cd = res.headers.get('content-disposition') ?? '';
  const name = /filename="([^"]+)"/.exec(cd)?.[1] ?? 'teambrew-download';
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}
