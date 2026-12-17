import { useEffect, useMemo, useRef, useState } from 'react';
import { api, type Label, type Project, type Task } from '../api';
import { PRIORITY_NAMES, againstPlan, shortDate } from '../format';
import { linkProps, navigate } from '../router';
import { useAct, useFetch, useStore } from '../store';
import { usePeople } from '../features/team/people';
import { AssigneeSelect } from '../features/team/taskblocks';
import { LabelChip, SR, StatusChip } from './bits';

/** The List's filters, kept in the URL so a filtered list can be shared
 * and survives a reload: ?q=&status=&assignee=&label=&priority=&from=&to= */
const FILTER_KEYS = ['q', 'status', 'assignee', 'label', 'priority', 'from', 'to'] as const;
type Filters = Record<(typeof FILTER_KEYS)[number], string>;

function readFilters(): Filters {
  const q = new URLSearchParams(location.search);
  return Object.fromEntries(FILTER_KEYS.map((k) => [k, q.get(k) ?? ''])) as Filters;
}

const EMPTY: Filters = { q: '', status: '', assignee: '', label: '', priority: '', from: '', to: '' };

function matches(t: Task, f: Filters, me: string | undefined): boolean {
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

/** Parents first, each followed by its subtasks (depth-first, list order). */
function ordered(tasks: Task[]): { t: Task; depth: number }[] {
  const byParent = new Map<string | null, Task[]>();
  const ids = new Set(tasks.map((t) => t.id));
  for (const t of tasks) {
    const p = t.parent_id && ids.has(t.parent_id) ? t.parent_id : null;
    byParent.set(p, [...(byParent.get(p) ?? []), t]);
  }
  const out: { t: Task; depth: number }[] = [];
  const walk = (p: string | null, depth: number) => {
    for (const t of (byParent.get(p) ?? []).sort((a, b) => (a.sort_key < b.sort_key ? -1 : 1))) {
      out.push({ t, depth });
      walk(t.id, depth + 1);
    }
  };
  walk(null, 0);
  return out;
}

export function ListView({ project, newTaskSignal }: { project: Project; newTaskSignal: number }) {
  const [showDeleted, setShowDeleted] = useState(false);
  const { data: all } = useFetch<Task[]>(`/api/projects/${project.id}/tasks${showDeleted ? '?deleted=1' : ''}`);
  const { app } = useStore();
  const everyone = usePeople();
  const people = everyone.live;
  const [f, setF] = useState<Filters>(readFilters);
  useEffect(() => setF(readFilters()), [project.id]);
  // A link to this list (the tab, the sidebar) drops the query: follow it.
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
  const tasks = useMemo(() => (all ? all.filter((t) => matches(t, f, app?.me?.id)) : null), [all, f, app?.me?.id]);
  const setFilter = (k: keyof Filters, v: string) => setF((x) => ({ ...x, [k]: v }));
  const { data: labels } = useFetch<Label[]>(`/api/projects/${project.id}/labels`);
  const [title, setTitle] = useState('');
  const [selected, setSelected] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const act = useAct();

  useEffect(() => {
    if (newTaskSignal > 0) input.current?.focus();
  }, [newTaskSignal]);

  const labelMap = useMemo(() => new Map((labels ?? []).map((l) => [l.id, l])), [labels]);
  const rows = useMemo(() => ordered(tasks ?? []), [tasks]);

  // j / k / Enter move through the list.
  useEffect(() => {
    const on = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey) return;
      const el = e.target as HTMLElement;
      if (el.closest('input, textarea, select, [contenteditable]')) return;
      if (e.key === 'j') setSelected((s) => Math.min(s + 1, rows.length - 1));
      else if (e.key === 'k') setSelected((s) => Math.max(s - 1, 0));
      else if ((e.key === 'Enter' || e.key === 'o') && rows[selected]) navigate(`/t/${rows[selected].t.key}`);
      else return;
      e.preventDefault();
    };
    window.addEventListener('keydown', on);
    return () => window.removeEventListener('keydown', on);
  }, [rows, selected]);

  const add = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!title.trim()) return;
    const t = await act(() => api.post<Task>(`/api/projects/${project.id}/tasks`, { title }));
    if (t) setTitle('');
  };

  const done = (all ?? []).filter((t) => !t.deleted_at && project.statuses.find((s) => s.id === t.status)?.category === 'done').length;
  const live = (all ?? []).filter((t) => !t.deleted_at).length;

  return (
    <div className="view">
      <form className="add-task" onSubmit={add}>
        <label className="sr" htmlFor="new-task">New task title</label>
        <input id="new-task" ref={input} value={title} onChange={(e) => setTitle(e.target.value)}
          placeholder={`Add a task to ${project.key}, then press Enter  (shortcut: n)`} maxLength={500} />
        <button type="submit" className="btn primary">Add task</button>
      </form>
      <div role="group" aria-label="Filter tasks" className="filters">
        <label className="select">
          <span>Search</span>
          <input type="search" aria-label="Search tasks" value={f.q} onChange={(e) => setFilter('q', e.target.value)} placeholder="Title or key" />
        </label>
        <label className="select">
          <span>Status</span>
          <select aria-label="Filter by status" value={f.status} onChange={(e) => setFilter('status', e.target.value)}>
            <option value="">Any status</option>
            {project.statuses.map((s) => <option key={s.id} value={s.id}>{s.name}</option>)}
          </select>
        </label>
        <label className="select">
          <span>Assignee</span>
          <select aria-label="Filter by assignee" value={f.assignee} onChange={(e) => setFilter('assignee', e.target.value)}>
            <option value="">Anyone</option>
            <option value="me">Assigned to me</option>
            <option value="none">Unassigned</option>
            {people.filter((p) => p.id !== app?.me?.id).map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
          </select>
        </label>
        <label className="select">
          <span>Label</span>
          <select aria-label="Filter by label" value={f.label} onChange={(e) => setFilter('label', e.target.value)}>
            <option value="">Any label</option>
            {(labels ?? []).filter((l) => !l.deleted_at).map((l) => <option key={l.id} value={l.id}>{l.name}</option>)}
          </select>
        </label>
        <label className="select">
          <span>Priority</span>
          <select aria-label="Filter by priority" value={f.priority} onChange={(e) => setFilter('priority', e.target.value)}>
            <option value="">Any priority</option>
            {Object.entries(PRIORITY_NAMES).map(([k, v]) => <option key={k} value={k}>{v}</option>)}
          </select>
        </label>
        <label className="select">
          <span>Due from</span>
          <input type="date" aria-label="Due from" value={f.from} onChange={(e) => setFilter('from', e.target.value)} />
        </label>
        <label className="select">
          <span>Due to</span>
          <input type="date" aria-label="Due to" value={f.to} onChange={(e) => setFilter('to', e.target.value)} />
        </label>
        {filtering && <button type="button" className="btn small" onClick={() => setF(EMPTY)}>Clear filters</button>}
      </div>
      <div className="toolbar">
        <label className="check">
          <input type="checkbox" checked={showDeleted} onChange={(e) => setShowDeleted(e.target.checked)} />
          Show deleted
        </label>
        <span className="push muted small">
          {filtering && all ? `Showing ${(tasks ?? []).filter((t) => !t.deleted_at).length} of ${all.filter((t) => !t.deleted_at).length} · ` : ''}
          {live} task{live === 1 ? '' : 's'} · {done} done
        </span>
      </div>
      <div className="table-wrap">
        <table className="tasks" aria-label={`${project.name} tasks, with planned dates, deadline, finish date and how each finish compares with its planned end`}>
          <thead>
            <tr>
              <th scope="col" style={{ width: '7%' }}>Key</th>
              <th scope="col" style={{ width: '26%' }}>Task</th>
              <th scope="col" style={{ width: '14%' }}>Status</th>
              <th scope="col" style={{ width: '11%' }}>Assignee</th>
              <th scope="col" style={{ width: '8%' }}>Planned start</th>
              <th scope="col" style={{ width: '8%' }}>Planned end</th>
              <th scope="col" style={{ width: '8%' }}>Deadline</th>
              <th scope="col" style={{ width: '8%' }}>
                <span className="th2">Finished<span>the result date</span></span>
              </th>
              <th scope="col" style={{ width: '10%' }}>
                <span className="th2">Against plan<span>vs planned end</span></span>
              </th>
            </tr>
          </thead>
          <tbody>
            {rows.map(({ t, depth }, i) => {
              const ap = againstPlan(t);
              const cat = project.statuses.find((s) => s.id === t.status)?.category;
              return (
                <tr key={t.id} className={`${i === selected ? 'selected' : ''}${t.deleted_at ? ' deleted' : ''}`} onMouseDown={() => setSelected(i)}>
                  <td className="mono muted">{t.key}</td>
                  <th scope="row">
                    <span className="task-cell" style={{ paddingLeft: depth * 20 }}>
                      {depth > 0 && <span aria-hidden="true" className="sub-mark">↳</span>}
                      <a {...linkProps(`/t/${t.key}`)} className="task-link">{t.title}</a>
                      {t.milestone && (
                        <span className="milestone"><span aria-hidden="true" className="diamond" />Milestone</span>
                      )}
                      {t.labels.map((id) => {
                        const l = labelMap.get(id);
                        return l ? <LabelChip key={id} name={l.name} colour={l.colour} /> : null;
                      })}
                      {t.deleted_at && <span className="pill deleted-pill">Deleted</span>}
                    </span>
                  </th>
                  <td>
                    <span className="status-cell">
                      <StatusChip status={t.status} statuses={project.statuses} />
                      {cat === 'active' && (
                        <span className="progress">
                          <span className="bar" aria-hidden="true"><span style={{ width: `${t.progress}%` }} /></span>
                          {t.progress}%
                        </span>
                      )}
                    </span>
                  </td>
                  <td>
                    <AssigneeSelect task={t} label={`Assignee of ${t.key}`} compact people={everyone} />
                  </td>
                  <td className="mono date">{shortDate(t.planned_start) || <SR>None</SR>}</td>
                  <td className="mono date">{shortDate(t.planned_end) || <SR>None</SR>}</td>
                  <td className="mono date">
                    {t.deadline ? (
                      <span className="deadline"><span aria-hidden="true" className="deadline-mark" />{shortDate(t.deadline)}</span>
                    ) : (
                      <SR>No deadline</SR>
                    )}
                  </td>
                  <td className="mono date">{shortDate(t.completed_at) || <SR>Not finished yet</SR>}</td>
                  <td>
                    {ap ? (
                      <span className={`ap ap-${ap.tone}`}>
                        {ap.tone === 'ontime' && <span aria-hidden="true" className="good-dot" />}
                        {ap.text}
                      </span>
                    ) : (
                      <SR>Not finished yet</SR>
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
        {tasks && rows.length === 0 && (
          <p className="muted pad">
            {filtering ? 'No tasks match these filters.' : 'No tasks yet. Add the first one above.'}
          </p>
        )}
      </div>
      <p className="note">
        <strong>Actual against plan.</strong> Finished is the result date, set when a task moves to a done status; you
        can edit it. Against plan compares it with the planned end: N days late, early, or on time.
      </p>
    </div>
  );
}
