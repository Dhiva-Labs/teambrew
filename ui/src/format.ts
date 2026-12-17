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
      return names.people.get(String(v)) ?? 'someone';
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

/** Changes worth showing: hide the position on a create, and bookkeeping. */
export function visibleChanges(action: string, changes: Change[]): Change[] {
  return changes.filter((c) => !(c.field === 'sort_key' && (action === 'created' || action === 'moved' || action === 'left_project')));
}
