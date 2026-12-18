// The task filters the List and the Board share: text, status, assignee,
// label, priority and a due range. They live in the URL
// (?q=&status=&assignee=&label=&priority=&from=&to=), so a filtered view can
// be shared and survives a reload.
import { useEffect, useMemo, useState } from 'react';
import type { Label, Project, Task } from '../../api';
import { PRIORITY_NAMES } from '../../format';
import type { PersonRow } from './types';

export const FILTER_KEYS = ['q', 'status', 'assignee', 'label', 'priority', 'from', 'to'] as const;
export type Filters = Record<(typeof FILTER_KEYS)[number], string>;

const EMPTY: Filters = { q: '', status: '', assignee: '', label: '', priority: '', from: '', to: '' };

function readFilters(): Filters {
  const q = new URLSearchParams(location.search);
  return Object.fromEntries(FILTER_KEYS.map((k) => [k, q.get(k) ?? ''])) as Filters;
}

/** True when `t` passes every filter that is set. A due range keeps tasks
 * whose deadline, or else planned end, falls in it. */
export function matches(t: Task, f: Filters, me: string | undefined): boolean {
  if (f.q) {
    const q = f.q.toLowerCase();
    if (!t.title.toLowerCase().includes(q) && !t.key.toLowerCase().includes(q)) return false;
  }
  if (f.status && t.status !== f.status) return false;
  if (f.assignee) {
    const want = f.assignee === 'me' ? me : f.assignee === 'none' ? null : f.assignee;
    if ((t.assignee_id ?? null) !== (want ?? null)) return false;
  }
  if (f.label && !t.labels.includes(f.label)) return false;
  if (f.priority && t.priority !== f.priority) return false;
  if (f.from || f.to) {
    const due = t.deadline ?? t.planned_end;
    if (!due) return false;
    if (f.from && due < f.from) return false;
    if (f.to && due > f.to) return false;
  }
  return true;
}

/** The filters, read from the URL and written back to it. `scope` is what
 * they belong to (the project): a new one reads the URL again. */
export function useTaskFilters(scope: string) {
  const [f, setF] = useState<Filters>(readFilters);
  useEffect(() => setF(readFilters()), [scope]);
  // A link to this view (a tab, the sidebar) drops the query: follow it.
  useEffect(() => {
    const on = () => setF(readFilters());
    window.addEventListener('popstate', on);
    return () => window.removeEventListener('popstate', on);
  }, []);
  useEffect(() => {
    const q = new URLSearchParams();
    for (const k of FILTER_KEYS) if (f[k]) q.set(k, f[k]);
    const qs = q.toString();
    const url = `${location.pathname}${qs ? `?${qs}` : ''}`;
    if (url !== `${location.pathname}${location.search}`) history.replaceState(null, '', url);
  }, [f]);
  const filtering = FILTER_KEYS.some((k) => f[k]);
  return useMemo(
    () => ({
      f,
      filtering,
      set: (k: keyof Filters, v: string) => setF((x) => ({ ...x, [k]: v })),
      clear: () => setF(EMPTY),
    }),
    [f, filtering],
  );
}

export function TaskFilters({ filters, project, people, labels, me, showStatus = true }: {
  filters: ReturnType<typeof useTaskFilters>;
  project: Project;
  people: PersonRow[];
  labels: Label[];
  me: string | undefined;
  /** The Board's columns are the statuses, so it leaves this one out. */
  showStatus?: boolean;
}) {
  const { f, set, clear, filtering } = filters;
  return (
    <div role="group" aria-label="Filter tasks" className="filters">
      <label className="select">
        <span>Search</span>
        <input type="search" aria-label="Search tasks" value={f.q} onChange={(e) => set('q', e.target.value)} placeholder="Title or key" />
      </label>
      {showStatus && (
        <label className="select">
          <span>Status</span>
          <select aria-label="Filter by status" value={f.status} onChange={(e) => set('status', e.target.value)}>
            <option value="">Any status</option>
            {project.statuses.map((s) => <option key={s.id} value={s.id}>{s.name}</option>)}
          </select>
        </label>
      )}
      <label className="select">
        <span>Assignee</span>
        <select aria-label="Filter by assignee" value={f.assignee} onChange={(e) => set('assignee', e.target.value)}>
          <option value="">Anyone</option>
          <option value="me">Assigned to me</option>
          <option value="none">Unassigned</option>
          {people.filter((p) => p.id !== me).map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
        </select>
      </label>
      <label className="select">
        <span>Label</span>
        <select aria-label="Filter by label" value={f.label} onChange={(e) => set('label', e.target.value)}>
          <option value="">Any label</option>
          {labels.filter((l) => !l.deleted_at).map((l) => <option key={l.id} value={l.id}>{l.name}</option>)}
        </select>
      </label>
      <label className="select">
        <span>Priority</span>
        <select aria-label="Filter by priority" value={f.priority} onChange={(e) => set('priority', e.target.value)}>
          <option value="">Any priority</option>
          {Object.entries(PRIORITY_NAMES).map(([k, v]) => <option key={k} value={k}>{v}</option>)}
        </select>
      </label>
      <label className="select">
        <span>Due from</span>
        <input type="date" aria-label="Due from" value={f.from} onChange={(e) => set('from', e.target.value)} />
      </label>
      <label className="select">
        <span>Due to</span>
        <input type="date" aria-label="Due to" value={f.to} onChange={(e) => set('to', e.target.value)} />
      </label>
      {filtering && <button type="button" className="btn small" onClick={clear}>Clear filters</button>}
    </div>
  );
}
