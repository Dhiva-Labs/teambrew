import { useEffect, useMemo, useRef, useState } from 'react';
import { api, type Label, type Project, type Task } from '../api';
import { againstPlan, shortDate } from '../format';
import { linkProps, navigate } from '../router';
import { PendingBadge } from '../features/sync_s2';
import { useAct, useFetch, useStore } from '../store';
import { TaskFilters, matches, useTaskFilters } from '../features/team/filters';
import { usePeople } from '../features/team/people';
import { AssigneeSelect, ReassignFlag } from '../features/team/taskblocks';
import { LabelChip, SR, StatusChip } from './bits';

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
  const filters = useTaskFilters(project.id);
  const { f, filtering } = filters;
  const tasks = useMemo(() => (all ? all.filter((t) => matches(t, f, app?.me?.id)) : null), [all, f, app?.me?.id]);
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
      <TaskFilters filters={filters} project={project} people={people} labels={labels ?? []} me={app?.me?.id} />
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
                      <PendingBadge taskId={t.id} />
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
                    <span className="assignee-cell">
                      <AssigneeSelect task={t} label={`Assignee of ${t.key}`} compact people={everyone} />
                      <ReassignFlag task={t} byId={everyone.byId} />
                    </span>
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
