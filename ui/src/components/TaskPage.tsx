import { useEffect, useState } from 'react';
import { api, type Label, type LogEvent, type Project, type Task } from '../api';
import { PRIORITY_NAMES, againstPlan } from '../format';
import { useNames } from '../names';
import { linkProps, navigate } from '../router';
import { useAct, useFetch, useStore } from '../store';
import { TaskDependencies } from '../features/schedule';
import { TaskComments, TaskPeople } from '../features/team';
import { EventList } from './EventList';
import { Icon, LabelChip, StatusChip, Swatch, icons } from './bits';

/** A text field that saves when it loses focus or Enter is pressed. */
function TextField({ label, value, onSave, multiline, mono, type = 'text', min, max, step }: {
  label: string;
  value: string;
  onSave: (v: string) => void;
  multiline?: boolean;
  mono?: boolean;
  type?: string;
  min?: number;
  max?: number;
  step?: number;
}) {
  const [v, setV] = useState(value);
  useEffect(() => setV(value), [value]);
  const save = () => {
    if (v !== value) onSave(v);
  };
  return (
    <label className={`field${multiline ? ' wide' : ''}`}>
      <span>{label}</span>
      {multiline ? (
        <textarea value={v} rows={6} onChange={(e) => setV(e.target.value)} onBlur={save} />
      ) : (
        <input className={mono ? 'mono' : ''} type={type} value={v} min={min} max={max} step={step}
          onChange={(e) => setV(e.target.value)} onBlur={save}
          onKeyDown={(e) => e.key === 'Enter' && (e.target as HTMLInputElement).blur()} />
      )}
    </label>
  );
}

export function TaskPage({ taskKey }: { taskKey: string }) {
  const { projects } = useStore();
  // Fetch by key first, then by id: a move gives the task a new key.
  const [tracked, setTracked] = useState<{ key: string; id: string } | null>(null);
  const path = tracked?.key === taskKey ? `/api/tasks/${tracked.id}` : `/api/tasks/${encodeURIComponent(taskKey)}`;
  const { data: fetched, error } = useFetch<Task>(path);
  const task = fetched && (fetched.key === taskKey || fetched.id === tracked?.id) ? fetched : null;
  const project = projects.find((p) => p.id === task?.project_id) ?? null;
  const { data: all } = useFetch<Task[]>(project ? `/api/projects/${project.id}/tasks` : null);
  const { data: labels } = useFetch<Label[]>(project ? `/api/projects/${project.id}/labels` : null);
  const { data: history } = useFetch<LogEvent[]>(task ? `/api/tasks/${task.id}/history` : null);
  const names = useNames(project?.id ?? null);
  const act = useAct();
  const [sub, setSub] = useState('');
  const [moveTo, setMoveTo] = useState('');

  useEffect(() => {
    if (!task) return;
    if (task.key === taskKey) {
      if (tracked?.id !== task.id || tracked.key !== taskKey) setTracked({ key: taskKey, id: task.id });
    } else if (task.id === tracked?.id) {
      // After a move the key changes: follow the task to its new key.
      setTracked({ key: task.key, id: task.id });
      navigate(`/t/${task.key}`, true);
    }
  }, [task, taskKey, tracked]);

  useEffect(() => {
    const on = (e: KeyboardEvent) => {
      const el = e.target as HTMLElement;
      if (e.key === 'Escape' && project && !el.closest('input, textarea, select')) {
        navigate(`/p/${project.key}`);
      }
    };
    window.addEventListener('keydown', on);
    return () => window.removeEventListener('keydown', on);
  }, [project]);

  if (error) return <div className="view"><p className="error-text">{error}</p></div>;
  if (!task || !project) return <div className="view"><p className="muted">Loading…</p></div>;

  const save = (patch: Record<string, unknown>) => act(() => api.patch<Task>(`/api/tasks/${task.id}`, patch));
  const subtasks = (all ?? []).filter((t) => t.parent_id === task.id);
  const parent = (all ?? []).find((t) => t.id === task.parent_id);
  const ap = againstPlan(task);
  const live = !task.deleted_at;
  const liveLabels = (labels ?? []).filter((l) => !l.deleted_at);

  return (
    <div className="task-page">
      <div className="crumbs">
        <a {...linkProps(`/p/${project.key}`)} className="back-pill">
          <Icon d={icons.back} size={14} />
          <Swatch colour={project.colour} size={10} />
          <span>{project.name}</span>
        </a>
        {parent && (
          <>
            <span className="muted">/</span>
            <a {...linkProps(`/t/${parent.key}`)}>{parent.key} {parent.title}</a>
          </>
        )}
      </div>
      <div className="task-columns">
        <section className="task-main" aria-label="Task">
          <div className="task-title-row">
            <span className="mono muted">{task.key}</span>
            <StatusChip status={task.status} statuses={project.statuses} />
            {task.deleted_at && <span className="pill deleted-pill">Deleted</span>}
            {ap && <span className={`ap ap-${ap.tone}`}>{ap.text}</span>}
            <span className="push" />
            <button type="button" className="btn small" title="Open this task in its own window"
              onClick={() => window.open(`/t/${task.key}`, '_blank', 'width=1100,height=800')}>
              <Icon d={icons.window} size={14} /> New window
            </button>
          </div>
          {live ? (
            <TextField label="Title" value={task.title} onSave={(v) => save({ title: v })} />
          ) : (
            <h1 className="deleted-title">{task.title}</h1>
          )}
          <fieldset className="grid" disabled={!live}>
            <legend className="sr">Fields</legend>
            <label className="field">
              <span>Status</span>
              <select value={task.status} onChange={(e) => save({ status: e.target.value })}>
                {project.statuses.map((s) => <option key={s.id} value={s.id}>{s.name}</option>)}
              </select>
            </label>
            <label className="field">
              <span>Priority</span>
              <select value={task.priority} onChange={(e) => save({ priority: e.target.value })}>
                {Object.entries(PRIORITY_NAMES).map(([k, v]) => <option key={k} value={k}>{v}</option>)}
              </select>
            </label>
            <TextField label="Planned start" type="date" mono value={task.planned_start ?? ''} onSave={(v) => save({ planned_start: v || null })} />
            <TextField label="Planned end" type="date" mono value={task.planned_end ?? ''} onSave={(v) => save({ planned_end: v || null })} />
            <TextField label="Deadline" type="date" mono value={task.deadline ?? ''} onSave={(v) => save({ deadline: v || null })} />
            <TextField label="Actual start" type="date" mono value={task.actual_start ?? ''} onSave={(v) => save({ actual_start: v || null })} />
            <TextField label="Finished (the result date)" type="date" mono value={task.completed_at ?? ''} onSave={(v) => save({ completed_at: v || null })} />
            <TextField label="Estimate (hours)" type="number" min={0} step={0.5} value={task.estimate_hours?.toString() ?? ''}
              onSave={(v) => save({ estimate_hours: v === '' ? null : Number(v) })} />
            <TextField label="Progress (%)" type="number" min={0} max={100} value={String(task.progress)}
              onSave={(v) => save({ progress: Math.round(Number(v) || 0) })} />
            <label className="field check-field">
              <input type="checkbox" checked={task.milestone} onChange={(e) => save({ milestone: e.target.checked })} />
              <span>Milestone</span>
            </label>
            <label className="field">
              <span>Parent task</span>
              <select value={task.parent_id ?? ''} onChange={(e) => save({ parent_id: e.target.value || null })}>
                <option value="">None (a top-level task)</option>
                {(all ?? []).filter((t) => t.id !== task.id).map((t) => (
                  <option key={t.id} value={t.id}>{t.key} {t.title}</option>
                ))}
              </select>
            </label>
            <div className="field wide">
              <span>Labels</span>
              <div className="label-picker">
                {liveLabels.length === 0 && (
                  <span className="muted small">
                    No labels in this project yet. Add them in <a {...linkProps(`/p/${project.key}/settings`)}>project settings</a>.
                  </span>
                )}
                {liveLabels.map((l) => {
                  const on = task.labels.includes(l.id);
                  return (
                    <button key={l.id} type="button" aria-pressed={on} className={`label-toggle${on ? ' on' : ''}`}
                      onClick={() => save({ labels: on ? task.labels.filter((x) => x !== l.id) : [...task.labels, l.id] })}>
                      <LabelChip name={l.name} colour={l.colour} />
                    </button>
                  );
                })}
              </div>
            </div>
            <TextField label="Description" multiline value={task.description} onSave={(v) => save({ description: v })} />
          </fieldset>

          <TaskPeople task={task} project={project} />
          <TaskDependencies task={task} project={project} />

          <section className="subtasks" aria-labelledby="h-subtasks">
            <h2 id="h-subtasks">Subtasks</h2>
            <ul>
              {subtasks.map((s) => (
                <li key={s.id}>
                  <StatusChip status={s.status} statuses={project.statuses} />
                  <span className="mono muted">{s.key}</span>
                  <a {...linkProps(`/t/${s.key}`)}>{s.title}</a>
                </li>
              ))}
              {subtasks.length === 0 && <li className="muted small">None yet.</li>}
            </ul>
            {live && (
              <form className="add-task" onSubmit={async (e) => {
                e.preventDefault();
                if (!sub.trim()) return;
                const t = await act(() => api.post<Task>(`/api/projects/${project.id}/tasks`, { title: sub, parent_id: task.id }));
                if (t) setSub('');
              }}>
                <label className="sr" htmlFor="new-sub">New subtask title</label>
                <input id="new-sub" value={sub} onChange={(e) => setSub(e.target.value)} placeholder="Add a subtask" maxLength={500} />
                <button type="submit" className="btn">Add subtask</button>
              </form>
            )}
          </section>

          <section className="danger-zone" aria-label="Move or delete">
            {live && (
              <form className="move" onSubmit={async (e) => {
                e.preventDefault();
                if (!moveTo) return;
                await act(() => api.post<Task>(`/api/tasks/${task.id}/move`, { project_id: moveTo }));
                setMoveTo('');
              }}>
                <label className="field">
                  <span>Move to another project</span>
                  <select value={moveTo} onChange={(e) => setMoveTo(e.target.value)}>
                    <option value="">Choose a project</option>
                    {projects.filter((p: Project) => p.id !== project.id).map((p) => (
                      <option key={p.id} value={p.id}>{p.key} {p.name}</option>
                    ))}
                  </select>
                </label>
                <button type="submit" className="btn" disabled={!moveTo}>Move{subtasks.length ? ` with ${subtasks.length} subtask${subtasks.length === 1 ? '' : 's'}` : ''}</button>
              </form>
            )}
            {live ? (
              <button type="button" className="btn danger" onClick={() => act(() => api.del(`/api/tasks/${task.id}`))}>
                Delete task{subtasks.length ? ' and its subtasks' : ''}
              </button>
            ) : (
              <button type="button" className="btn primary" onClick={() => act(() => api.post(`/api/tasks/${task.id}/restore`))}>
                <Icon d={icons.undo} size={14} /> Restore task
              </button>
            )}
          </section>
        </section>

        <aside className="history" aria-labelledby="h-history">
          <TaskComments task={task} project={project} />
          <div className="history-head">
            <h2 id="h-history">History</h2>
            <span className="muted small">From the activity log, newest first</span>
          </div>
          <div className="panel">
            {history && <EventList events={history} names={names} showSubject={false} label={`History of ${task.key}`} />}
          </div>
          <p className="muted small">
            Reverting writes new events; nothing is erased. If someone changed a value since, you are asked first.
          </p>
          <a {...linkProps(`/p/${project.key}/activity`)} className="small">Project activity</a>
        </aside>
      </div>
    </div>
  );
}
