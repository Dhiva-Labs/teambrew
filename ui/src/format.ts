import type { Change, Label, Project, Status, Task } from './api';

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** 2026-12-07 -> "7 Dec" (with the year when it is not this year). */
export function shortDate(d: string | null | undefined): string {
  if (!d) return '';
  const [y, m, day] = d.slice(0, 10).split('-').map(Number);
  const base = `${day} ${MONTHS[m - 1]}`;
  return y === new Date().getFullYear() ? base : `${base} ${y}`;
}

function dayNumber(d: string): number {
  const [y, m, day] = d.slice(0, 10).split('-').map(Number);
  return Date.UTC(y, m - 1, day) / 86_400_000;
}

/** "Against plan": the finish (result date) against the planned end. */
export function againstPlan(t: Task): { text: string; tone: 'late' | 'early' | 'ontime' } | null {
  if (!t.completed_at || !t.planned_end) return null;
  const n = dayNumber(t.completed_at) - dayNumber(t.planned_end);
  if (n > 0) return { text: `${n} day${n === 1 ? '' : 's'} late`, tone: 'late' };
  if (n < 0) return { text: `${-n} day${n === -1 ? '' : 's'} early`, tone: 'early' };
  return { text: 'On time', tone: 'ontime' };
}

/** 2026-12-17T14:30:05.123Z -> "14:30" in local time. */
export function clock(at: string): string {
  const d = new Date(at);
  return d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false });
}

export function localDay(at: string): string {
  const d = new Date(at);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

export function dayHeading(day: string): { rel: string; date: string } {
  const today = localDay(new Date().toISOString());
  const y = new Date();
  y.setDate(y.getDate() - 1);
  const yesterday = localDay(y.toISOString());
  const [yy, mm, dd] = day.split('-').map(Number);
  const date = new Date(yy, mm - 1, dd).toLocaleDateString('en-GB', { weekday: 'long', day: 'numeric', month: 'short' });
  return { rel: day === today ? 'Today' : day === yesterday ? 'Yesterday' : '', date };
}

export const PRIORITY_NAMES: Record<string, string> = { low: 'Low', normal: 'Normal', high: 'High', urgent: 'Urgent' };
export const PROJECT_STATUS_NAMES: Record<string, string> = {
  planned: 'Planned',
  active: 'Active',
  on_hold: 'On hold',
  done: 'Done',
  archived: 'Archived',
};

const FIELD_NAMES: Record<string, string> = {
  title: 'Title',
  description: 'Description',
  status: 'Status',
  priority: 'Priority',
  planned_start: 'Planned start',
  planned_end: 'Planned end',
  deadline: 'Deadline',
  actual_start: 'Actual start',
  completed_at: 'Finished',
  estimate_hours: 'Estimate',
  progress: 'Progress',
  milestone: 'Milestone',
  parent_id: 'Parent task',
  labels: 'Labels',
  project_id: 'Project',
  number: 'Key',
  sort_key: 'Position',
  deleted_at: 'Deleted',
  key: 'Key',
  name: 'Name',
  colour: 'Colour',
  icon: 'Icon',
  lead_id: 'Lead',
  statuses: 'Status columns',
  timezone: 'Timezone',
  working_days: 'Working days',
  email: 'Email',
  role: 'Role',
  can_sign_in: 'Can sign in',
  reviewer_id: 'Reviewer',
  review_state: 'Review',
  blocked_reason: 'Blocked',
  job_title: 'Job title',
  team: 'Team',
  manager_id: 'Reports to',
  require_review: 'Require review',
  permissions: 'Permissions',
  visibility: 'What they can see',
};

export const DATE_FIELDS = new Set(['planned_start', 'planned_end', 'deadline', 'actual_start', 'completed_at']);

export function fieldName(f: string): string {
  return FIELD_NAMES[f] ?? f;
}

/** What the UI knows to name ids in events. */
export type Names = {
  projects: Map<string, Project>;
  labels: Map<string, Label>;
  tasks: Map<string, Task>;
  people: Map<string, string>;
  statuses: (projectId: string | null) => Status[];
};

/** A change value, readable. Null means "none". */
export function showValue(field: string, v: unknown, names: Names, projectId: string | null): string | null {
  if (v === null || v === undefined || v === '') return null;
  if (DATE_FIELDS.has(field) && typeof v === 'string') return shortDate(v);
  switch (field) {
    case 'status': {
      const s = names.statuses(projectId).find((x) => x.id === v);
      return s ? s.name : String(v);
    }
    case 'priority':
      return PRIORITY_NAMES[String(v)] ?? String(v);
    case 'progress':
      return `${v}%`;
    case 'estimate_hours':
      return `${v} h`;
    case 'milestone':
    case 'can_sign_in':
      return v ? 'Yes' : 'No';
    case 'labels':
      if (!Array.isArray(v)) return String(v);
      if (v.length === 0) return null;
      return v.map((id) => names.labels.get(String(id))?.name ?? 'a removed label').join(', ');
    case 'project_id': {
      const p = names.projects.get(String(v));
      return p ? `${p.key} ${p.name}` : 'another project';
    }
    case 'parent_id': {
      const t = names.tasks.get(String(v));
      return t ? `${t.key} ${t.title}` : 'another task';
    }
    case 'lead_id':
    case 'reviewer_id':
    case 'manager_id':
      return names.people.get(String(v)) ?? 'someone';
    case 'review_state':
      return ({ ready: 'Ready for review', approved: 'Approved', changes: 'Changes asked for' } as Record<string, string>)[String(v)] ?? String(v);
    case 'require_review':
      return v ? 'On' : 'Off';
    case 'visibility': {
      const o = v as Record<string, unknown>;
      const scope = ({ own: 'Their own work only', led: 'Projects they lead', reports: 'People who report to them', both: 'Projects they lead and people who report to them', all: 'Whole workspace' } as Record<string, string>)[String(o.scope)] ?? String(o.scope);
      const on = ([['reports', 'Reports & charts'], ['workload', 'Workload'], ['audit', 'Audit log'], ['exports', 'Exports']] as const)
        .filter(([k]) => o[k]).map(([, n]) => n);
      return `${scope} · ${on.length ? on.join(', ') : 'nothing beyond their own work'}`;
    }
    case 'deleted_at':
      return 'Deleted';
    case 'status_project':
      return PROJECT_STATUS_NAMES[String(v)] ?? String(v);
    case 'statuses':
      return Array.isArray(v) ? v.map((s: { name?: string }) => s.name).join(', ') : String(v);
    default:
      if (typeof v === 'string') return v.length > 140 ? `${v.slice(0, 140)}…` : v;
      return JSON.stringify(v);
  }
}

const EMPTY_ON_CREATE = (c: Change) =>
  c.new === '' ||
  c.new === null ||
  c.new === false ||
  (c.field === 'progress' && c.new === 0) ||
  (Array.isArray(c.new) && c.new.length === 0);

/** Changes worth showing. The log keeps every field; a created event shows
 * only the fields that say something (the key and project are in its
 * headline), and positions are not shown on creates and moves. */
export function visibleChanges(action: string, changes: Change[]): Change[] {
  return changes.filter((c) => {
    if (c.field === 'sort_key' && (action === 'created' || action === 'moved' || action === 'left_project')) return false;
    if (action === 'created' && (c.field === 'project_id' || c.field === 'number' || EMPTY_ON_CREATE(c))) return false;
    return true;
  });
}

/** A task number as its key, using the project it had on that side of the change. */
export function numberAsKey(n: unknown, projectId: unknown, names: Names): string | null {
  if (n === null || n === undefined) return null;
  const p = typeof projectId === 'string' ? names.projects.get(projectId) : undefined;
  return p ? `${p.key}-${n}` : String(n);
}

/** Every IANA timezone this browser knows, UTC first, plus `keep` (the
 * saved value) if the browser doesn't list it. */
export function timeZones(keep?: string | null): string[] {
  const s = (Intl as unknown as { supportedValuesOf?: (k: string) => string[] }).supportedValuesOf;
  const list = (s ? s('timeZone') : []).filter((z) => z !== 'UTC');
  const out = ['UTC', ...list];
  if (keep && !out.includes(keep)) out.push(keep);
  return out;
}
