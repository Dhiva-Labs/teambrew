// Shared by the schedule slice's views: the API shapes it reads, calendar
// dates as day numbers, the working week, and the one-step undo.
import { ApiError, api, type Person, type Project, type Task } from '../../api';

export type Dep = {
  id: string;
  project_id: string;
  predecessor_id: string;
  successor_id: string;
  type: string;
  lag_days: number;
  predecessor_key: string;
  predecessor_title: string;
  successor_key: string;
  successor_title: string;
  conflict: boolean;
  earliest_start: string | null;
};

export type BaselineTask = { task_id: string; planned_start: string | null; planned_end: string | null; deadline: string | null };
export type Baseline = { id: string; project_id: string; name: string; taken_at: string; tasks: BaselineTask[] };
export type Holiday = { id: string; date: string; name: string };

export type TimelineData = {
  project: Project;
  tasks: Task[];
  dependencies: Dep[];
  baselines: Baseline[];
  holidays: Holiday[];
  working_days: string;
  people: Person[];
};

export type Move = {
  id: string;
  key?: string;
  title?: string;
  old_start: string | null;
  old_end: string | null;
  new_start: string | null;
  new_end: string | null;
  pushed: boolean;
};

/** What a drag would move if dropped now, planned by the server; nothing is written. */
export type DatesPreview = { moved: Move[]; conflicts: string[] };

/** Where a change's batch starts, for the one-step undo. */
export type BatchRef = { batch_id: string; event_id: string | null; event_seq: number | null };
export type MoveOutcome = BatchRef & { moved: Move[] };
export type ShiftOutcome = BatchRef & {
  moved: Move[];
  shifted: number;
  pushed: number;
  conflicts_after: number;
  auto_schedule: boolean;
};

// ---- Dates. A day number is days since 1970-01-01, in UTC, so no
// timezone or daylight-saving change can move a date.

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
export const MONTH_NAMES = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
export const WEEKDAYS = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];

export function dayNum(d: string): number {
  const [y, m, day] = d.slice(0, 10).split('-').map(Number);
  return Math.round(Date.UTC(y, m - 1, day) / 86_400_000);
}

export function dayStr(n: number): string {
  const d = new Date(n * 86_400_000);
  return `${d.getUTCFullYear()}-${String(d.getUTCMonth() + 1).padStart(2, '0')}-${String(d.getUTCDate()).padStart(2, '0')}`;
}

/** 1 for Monday to 7 for Sunday. */
export function isoWeekday(n: number): number {
  return ((((n + 3) % 7) + 7) % 7) + 1; // 1970-01-01 was a Thursday
}

export function mondayOf(n: number): number {
  return n - (isoWeekday(n) - 1);
}

export function todayNum(): number {
  const t = new Date();
  return Math.round(Date.UTC(t.getFullYear(), t.getMonth(), t.getDate()) / 86_400_000);
}

export function parts(n: number): { y: number; m: number; d: number } {
  const x = new Date(n * 86_400_000);
  return { y: x.getUTCFullYear(), m: x.getUTCMonth(), d: x.getUTCDate() };
}

/** "7 Dec", with the year when it is not this year. */
export function label(n: number | string | null | undefined, withYear?: boolean): string {
  if (n === null || n === undefined) return '';
  const v = typeof n === 'string' ? dayNum(n) : n;
  const p = parts(v);
  const base = `${p.d} ${MONTHS[p.m]}`;
  return withYear || p.y !== new Date().getFullYear() ? `${base} ${p.y}` : base;
}

export function monthShort(m: number): string {
  return MONTHS[m];
}

export function plural(n: number, one: string, many?: string): string {
  return `${n} ${n === 1 ? one : many ?? `${one}s`}`;
}

/** A task's span as day numbers; a missing end or start stands in for the other. */
export function span(t: { planned_start: string | null; planned_end: string | null }): [number, number] | null {
  const s = t.planned_start ? dayNum(t.planned_start) : null;
  const e = t.planned_end ? dayNum(t.planned_end) : null;
  if (s === null && e === null) return null;
  const a = s ?? (e as number);
  const b = e ?? a;
  return [a, Math.max(a, b)];
}

/** The workspace's working week and holidays. */
export class WorkWeek {
  days: Set<number>;
  holidays: Map<number, string>;
  constructor(workingDays: string | undefined, holidays: Holiday[]) {
    this.days = new Set((workingDays ?? '1,2,3,4,5').split(',').map(Number).filter((n) => n >= 1 && n <= 7));
    if (this.days.size === 0) this.days = new Set([1, 2, 3, 4, 5]);
    this.holidays = new Map(holidays.map((h) => [dayNum(h.date), h.name]));
  }
  isWorking(n: number): boolean {
    return this.days.has(isoWeekday(n)) && !this.holidays.has(n);
  }
  /** `k` working days after `n` (before, when negative). */
  add(n: number, k: number): number {
    const step = k >= 0 ? 1 : -1;
    let left = Math.abs(k);
    let x = n;
    let guard = 0;
    while (left > 0 && guard < 40_000) {
      x += step;
      guard += 1;
      if (this.isWorking(x)) left -= 1;
    }
    return x;
  }
  /** Working days from `a` to `b`, signed: positive when `b` is later (the engine's `diff`). */
  diff(a: number, b: number): number {
    if (a === b) return 0;
    const [from, to, sign] = b > a ? [a, b, 1] : [b, a, -1];
    let n = 0;
    for (let x = from + 1; x <= to && x - from <= 40_000; x++) if (this.isWorking(x)) n += 1;
    return sign * n;
  }
}

/** "Finished N days late / early" against the planned end, in calendar days (as the List). */
export function finishNote(t: { completed_at: string | null; planned_end: string | null }): { text: string; tone: 'late' | 'early' | 'ontime' } | null {
  if (!t.completed_at || !t.planned_end) return null;
  const n = dayNum(t.completed_at) - dayNum(t.planned_end);
  if (n > 0) return { text: `Finished ${plural(n, 'day')} late`, tone: 'late' };
  if (n < 0) return { text: `Finished ${plural(-n, 'day')} early`, tone: 'early' };
  return { text: 'Finished on time', tone: 'ontime' };
}

/** Sets a task's planned dates; pushes follow on the server. */
export function setDates(taskId: string, patch: { planned_start?: string | null; planned_end?: string | null }) {
  return api.post<MoveOutcome>(`/api/schedule/tasks/${taskId}/dates`, patch);
}

/** Undoes a whole batch in one step (the team slice's revert). */
export async function undoBatch(eventId: string): Promise<void> {
  let r: { reverted: boolean; conflicts: unknown[] } | null;
  try {
    r = await api.post<{ reverted: boolean; conflicts: unknown[] }>(`/api/events/${eventId}/revert`, { batch: true, confirm: false });
  } catch (e) {
    // No revert route (a build without the team slice) answers 404 or 405, as text.
    if (e instanceof SyntaxError || (e instanceof ApiError && (e.status === 404 || e.status === 405))) {
      throw new Error('this build has no Revert yet. Change the dates back by hand; History has the old ones.');
    }
    throw e;
  }
  if (r && r.reverted === false && Array.isArray(r.conflicts) && r.conflicts.length > 0) {
    throw new Error('Someone changed these tasks since, so nothing was undone. Use History to revert them one by one.');
  }
}

/** What a move did, in a sentence. */
export function moveSentence(out: { moved: Move[] }, keyOf: (id: string) => string): string {
  const direct = out.moved.filter((m) => !m.pushed);
  const pushed = out.moved.filter((m) => m.pushed);
  const first = direct[0] ? `${direct.length === 1 ? keyOf(direct[0].id) : plural(direct.length, 'task')} moved` : 'Nothing moved';
  if (pushed.length === 0) return `${first}.`;
  return `${first}; ${plural(pushed.length, 'task')} after it pushed later: ${pushed.map((m) => keyOf(m.id)).join(', ')}.`;
}
