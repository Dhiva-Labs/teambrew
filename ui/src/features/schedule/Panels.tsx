// The schedule slice's blocks inside other pages: a task's dependencies,
// the slippage report (Reports) and holidays with the working week (Settings).
import { useEffect, useRef, useState } from 'react';
import { api, type Task } from '../../api';
import { linkProps } from '../../router';
import { useAct, useFetch, useStore } from '../../store';
import type { TaskSlotProps } from '../slots';
import { type Dep, type Holiday, type MoveOutcome, WEEKDAYS, label, moveSentence, plural } from './lib';
import { type ToastMsg, UndoToast } from './Toast';

type Links = { predecessors: Dep[]; successors: Dep[] };

export function Dependencies({ task, project }: TaskSlotProps) {
  const act = useAct();
  const { projects } = useStore();
  const { data } = useFetch<Links>(`/api/schedule/tasks/${task.id}/dependencies`);
  const { data: all } = useFetch<Task[]>(`/api/projects/${project.id}/tasks`);
  // The task to link may be in another project: pick that project first.
  const [pid, setPid] = useState(project.id);
  const { data: elsewhere } = useFetch<Task[]>(pid === project.id ? null : `/api/projects/${pid}/tasks`);
  const [other, setOther] = useState('');
  const [rel, setRel] = useState<'waits' | 'blocks'>('waits');
  const [lag, setLag] = useState('0');
  const [toast, setToast] = useState<ToastMsg | null>(null);
  const preds = data?.predecessors ?? [];
  const succs = data?.successors ?? [];
  const linked = new Set([...preds.map((d) => d.predecessor_id), ...succs.map((d) => d.successor_id)]);
  const options = ((pid === project.id ? all : elsewhere) ?? []).filter((t) => t.id !== task.id && !linked.has(t.id));
  const keyOf = (id: string) => [...(all ?? []), ...(elsewhere ?? [])].find((t) => t.id === id)?.key ?? 'a task';
  const row = (d: Dep, side: 'pred' | 'succ') => {
    const k = side === 'pred' ? d.predecessor_key : d.successor_key;
    const title = side === 'pred' ? d.predecessor_title : d.successor_title;
    return (
      <li key={d.id}>
        <a className="mono" {...linkProps(`/t/${k}`)}>{k}</a>
        <span className="grow">{title}{d.lag_days !== 0 && <span className="muted small"> · lag {plural(d.lag_days, 'working day')}</span>}</span>
        {d.conflict && <span className="sched-bad-text small"><span className="sched-flag" aria-hidden="true">!</span> {side === 'pred' ? `starts before ${k} can finish` : `${k} starts too early`}</span>}
        <button type="button" className="btn small" aria-label={`Remove the link between ${d.predecessor_key} and ${d.successor_key}`}
          onClick={() => act(() => api.del(`/api/schedule/dependencies/${d.id}`))}>Remove</button>
      </li>
    );
  };
  if (task.deleted_at) return null;
  return (
    <section className="sched-taskdeps" aria-labelledby="h-deps">
      <h2 id="h-deps">Dependencies</h2>
      <UndoToast msg={toast} onDone={() => setToast(null)} />
      <div className="sched-depcols">
        <div>
          <h3 className="sched-h3">Waits for</h3>
          {preds.length ? <ul className="sched-deps">{preds.map((d) => row(d, 'pred'))}</ul> : <p className="muted small">Nothing: it can start any time.</p>}
        </div>
        <div>
          <h3 className="sched-h3">Blocks</h3>
          {succs.length ? <ul className="sched-deps">{succs.map((d) => row(d, 'succ'))}</ul> : <p className="muted small">No task waits for it.</p>}
        </div>
      </div>
      {preds.some((d) => d.conflict) && (
        <div className="sched-conflict">
          {preds.filter((d) => d.conflict).map((d) => (
            <p key={d.id} className="small">It starts {label(task.planned_start ?? task.planned_end)}, before {d.predecessor_key} lets it: the earliest is {label(d.earliest_start)}.{' '}
              <button type="button" className="btn small" onClick={async () => {
                const out = await act(() => api.post<MoveOutcome>(`/api/schedule/tasks/${d.predecessor_id}/push`));
                if (out) setToast({ text: moveSentence(out, keyOf), eventId: out.event_id, id: Date.now() });
              }}>Push the tasks after {d.predecessor_key}</button>
            </p>
          ))}
        </div>
      )}
      <form className="sched-addlink" onSubmit={async (e) => {
        e.preventDefault();
        if (!other) return;
        const body = rel === 'waits'
          ? { predecessor_id: other, successor_id: task.id, lag_days: Number(lag) || 0 }
          : { predecessor_id: task.id, successor_id: other, lag_days: Number(lag) || 0 };
        const out = await act(() => api.post<MoveOutcome>('/api/schedule/dependencies', body));
        if (out) {
          setOther('');
          setLag('0');
          if (out.moved.length) setToast({ text: moveSentence(out, keyOf), eventId: out.event_id, id: Date.now() });
        }
      }}>
        <label className="field"><span>Link</span>
          <select value={rel} onChange={(e) => setRel(e.target.value as 'waits' | 'blocks')}>
            <option value="waits">This task waits for</option>
            <option value="blocks">This task blocks</option>
          </select>
        </label>
        <label className="field"><span>Project</span>
          <select value={pid} onChange={(e) => { setPid(e.target.value); setOther(''); }}>
            {!projects.some((p) => p.id === project.id) && <option value={project.id}>{project.key} {project.name}</option>}
            {projects.filter((p) => !p.deleted_at).map((p) => <option key={p.id} value={p.id}>{p.key} {p.name}</option>)}
          </select>
        </label>
        <label className="field"><span>Task</span>
          <select value={other} onChange={(e) => setOther(e.target.value)}>
            <option value="">Choose a task</option>
            {options.map((t) => <option key={t.id} value={t.id}>{t.key} {t.title}</option>)}
          </select>
        </label>
        <label className="field sched-lag"><span>Lag (working days)</span><input type="number" min={-60} max={365} value={lag} onChange={(e) => setLag(e.target.value)} /></label>
        <button type="submit" className="btn small" disabled={!other}>Add link</button>
      </form>
      <p className="muted small">Finish to start: a task can start the working day after the one it waits for ends, plus the lag. Links that would make a loop are refused.</p>
    </section>
  );
}

type SlipRow = {
  id: string;
  key: string;
  title: string;
  milestone: boolean;
  in_baseline: boolean;
  baseline_start: string | null;
  baseline_end: string | null;
  planned_start: string | null;
  planned_end: string | null;
  completed_at: string | null;
  drift_days: number | null;
  finish_days: number | null;
};
type Slippage = {
  project_id: string;
  baselines: { id: string; name: string; taken_at: string }[];
  baseline: { id: string; name: string; taken_at: string } | null;
  rows: SlipRow[];
  summary: { tasks: number; behind: number; ahead: number; finished_late: number; finished_early: number; finished_on_time: number };
};

export function Slippage() {
  const { projects } = useStore();
  const [pid, setPid] = useState('');
  const [bid, setBid] = useState('');
  const project = projects.find((p) => p.id === pid) ?? projects[0] ?? null;
  useEffect(() => setBid(''), [project?.id]);
  const { data, error } = useFetch<Slippage>(project ? `/api/schedule/projects/${project.id}/slippage${bid ? `?baseline=${bid}` : ''}` : null);
  return (
    <section className="panel form sched-slippage" aria-labelledby="h-slip">
      <h2 id="h-slip">Slippage</h2>
      <p className="muted small">Each task's planned end against a baseline (drift, in working days) and its finish against the planned end (in days, as the List shows it).</p>
      {!project ? <p className="muted">No projects yet.</p> : (
        <>
          <div className="toolbar">
            <label className="select"><span className="sr">Project</span>
              <select aria-label="Slippage project" value={project.id} onChange={(e) => setPid(e.target.value)}>
                {projects.map((p) => <option key={p.id} value={p.id}>{p.key} {p.name}</option>)}
              </select>
            </label>
            {data && data.baselines.length > 0 && (
              <label className="select"><span className="sr">Baseline</span>
                <select aria-label="Slippage baseline" value={data.baseline?.id ?? ''} onChange={(e) => setBid(e.target.value)}>
                  {data.baselines.map((b) => <option key={b.id} value={b.id}>{b.name} ({label(b.taken_at.slice(0, 10))})</option>)}
                </select>
              </label>
            )}
          </div>
          {error && <p className="error-text">{error}</p>}
          {data && !data.baseline && (
            <p className="muted small">No baseline yet for {project.key}. Take one on its <a {...linkProps(`/p/${project.key}/timeline`)}>Timeline</a> to count drift; finishes against plan show below.</p>
          )}
          {data && data.rows.length === 0 && <p className="muted">{project.key} has no tasks yet.</p>}
          {data && data.rows.length > 0 && (
            <>
              <p className="small" data-testid="slip-summary">
                {data.baseline && <>{plural(data.summary.behind, 'task')} behind the baseline, {data.summary.ahead} ahead. </>}
                Finished: {data.summary.finished_late} late, {data.summary.finished_early} early, {data.summary.finished_on_time} on time.
              </p>
              <div className="table-wrap">
                <table className="sched-table">
                  <thead>
                    <tr>
                      <th scope="col">Task</th>
                      {data.baseline && <th scope="col">Baseline end</th>}
                      <th scope="col">Planned end</th>
                      {data.baseline && <th scope="col">Drift</th>}
                      <th scope="col">Finished</th>
                      <th scope="col">Against plan</th>
                    </tr>
                  </thead>
                  <tbody>
                    {data.rows.map((r) => (
                      <tr key={r.id} data-task={r.key}>
                        <th scope="row"><a className="mono" {...linkProps(`/t/${r.key}`)}>{r.key}</a> {r.title}</th>
                        {data.baseline && <td className="date">{r.in_baseline ? label(r.baseline_end) || 'No dates' : <span className="muted small">Added since</span>}</td>}
                        <td className="date">{label(r.planned_end ?? r.planned_start) || <span className="muted">None</span>}</td>
                        {data.baseline && (
                          <td>{r.drift_days === null ? <span className="muted">–</span> : r.drift_days === 0 ? 'On baseline'
                            : <span className={r.drift_days > 0 ? 'ap ap-late' : 'ap ap-early'}>{plural(Math.abs(r.drift_days), 'day')} {r.drift_days > 0 ? 'late' : 'early'}</span>}</td>
                        )}
                        <td className="date">{r.completed_at ? label(r.completed_at) : <span className="muted">Not yet</span>}</td>
                        <td>{r.finish_days === null ? <span className="muted">–</span> : r.finish_days === 0 ? <span className="ap ap-ontime">On time</span>
                          : <span className={r.finish_days > 0 ? 'ap ap-late' : 'ap ap-early'}>Finished {plural(Math.abs(r.finish_days), 'day')} {r.finish_days > 0 ? 'late' : 'early'}</span>}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </>
          )}
        </>
      )}
    </section>
  );
}

type WorkWeekData = { holidays: Holiday[]; working_days: string };

export function Holidays() {
  const act = useAct();
  const { data, error } = useFetch<WorkWeekData>('/api/schedule/work-week');
  const [days, setDays] = useState<Set<number>>(new Set());
  const [date, setDate] = useState('');
  const [name, setName] = useState('');
  // The boxes follow the saved week unless they hold an unsaved change:
  // the live stream refetches whenever anything changes, and that answer
  // must not undo a box someone just ticked.
  const synced = useRef<string | null>(null);
  useEffect(() => {
    if (!data) return;
    const fresh = data.working_days;
    setDays((cur) => {
      const edited = synced.current !== null && [...cur].sort().join(',') !== synced.current;
      synced.current = fresh;
      return edited ? cur : new Set(fresh.split(',').map(Number));
    });
  }, [data]);
  const saved = data ? data.working_days : '';
  const current = [...days].sort().join(',');
  const today = new Date().toISOString().slice(0, 10);
  const all = [...(data?.holidays ?? [])].sort((x, y) => x.date.localeCompare(y.date));
  const upcoming = all.filter((h) => h.date >= today);
  const past = all.filter((h) => h.date < today);
  return (
    <div className="sched-holidays">
      {error && <p className="error-text">{error}</p>}
      <form className="panel form" aria-labelledby="h-working-days" onSubmit={async (e) => {
        e.preventDefault();
        await act(() => api.post('/api/schedule/working-days', { days: [...days] }));
      }}>
        <div className="section-head">
          <h2 id="h-working-days">Working days</h2>
          <p className="muted small">The days of the week the team works.</p>
        </div>
        <fieldset className="field">
          <legend className="sr">Working days</legend>
          <div className="sched-weekdays day-toggles">
            {WEEKDAYS.map((d, i) => (
              <label key={d} className="day-toggle" title={d}>
                <input type="checkbox" checked={days.has(i + 1)} onChange={(e) => {
                  const next = new Set(days);
                  if (e.target.checked) next.add(i + 1);
                  else next.delete(i + 1);
                  setDays(next);
                }} />
                <span aria-hidden="true">{d.slice(0, 3)}</span>
                <span className="sr">{d}</span>
              </label>
            ))}
          </div>
        </fieldset>
        <div className="row">
          <button type="submit" className="btn small primary" disabled={!data || current === saved || days.size === 0}>Save working days</button>
          {days.size === 0 && <span className="small sched-bad-text">Choose at least one day.</span>}
          {data && current !== saved && days.size > 0 && <span className="small muted">Unsaved change</span>}
        </div>
      </form>
      <div className="panel form" aria-labelledby="h-holiday-list" role="group">
        <div className="section-head row">
          <div className="grow">
            <h2 id="h-holiday-list">Holidays</h2>
            <p className="muted small">{upcoming.length ? `${upcoming.length} coming up${upcoming[0] ? `, next: ${upcoming[0].name} on ${label(upcoming[0].date, true)}` : ''}.` : 'None coming up.'}</p>
          </div>
        </div>
        <form className="sched-addholiday" onSubmit={async (e) => {
          e.preventDefault();
          const h = await act(() => api.post('/api/schedule/holidays', { date, name }));
          if (h) {
            setDate('');
            setName('');
          }
        }}>
          <label className="sr" htmlFor="holiday-date">Holiday date</label>
          <input id="holiday-date" type="date" required value={date} onChange={(e) => setDate(e.target.value)} />
          <label className="sr" htmlFor="holiday-name">Holiday name</label>
          <input id="holiday-name" required maxLength={80} value={name} onChange={(e) => setName(e.target.value)} placeholder="Holiday name, e.g. Christmas Day" />
          <button type="submit" className="btn">Add holiday</button>
        </form>
        <ul className="plain-list sched-holiday-list" aria-label="Holidays">
          {upcoming.map((h) => <HolidayRow key={h.id} h={h} today={today} />)}
          {past.length > 0 && <li className="sched-holiday-sep" aria-hidden="true">Past</li>}
          {past.map((h) => <HolidayRow key={h.id} h={h} today={today} />)}
          {data && data.holidays.length === 0 && <li className="muted small sched-holiday-empty">No holidays yet. Add the days your team is off, and the schedule skips them.</li>}
        </ul>
      </div>
    </div>
  );
}

function untilText(date: string, today: string) {
  const d = Math.round((Date.parse(date) - Date.parse(today)) / 86_400_000);
  if (d === 0) return 'Today';
  if (d === 1) return 'Tomorrow';
  if (d > 0) return d < 60 ? `In ${d} days` : `In ${Math.round(d / 30)} months`;
  return 'Past';
}

/** One holiday: its date and name, edited in place, or removed. */
function HolidayRow({ h, today }: { h: Holiday; today: string }) {
  const act = useAct();
  const [editing, setEditing] = useState(false);
  const [date, setDate] = useState(h.date);
  const [name, setName] = useState(h.name);
  if (!editing) {
    return (
      <li className={h.date < today ? 'past' : undefined}>
        <span className="hol-date">
          <span className="hol-day">{new Date(`${h.date}T12:00:00`).toLocaleDateString(undefined, { weekday: 'short' })}</span>
          <span className="mono date">{label(h.date, true)}</span>
        </span>
        <span className="grow hol-name">{h.name}</span>
        <span className="hol-until small muted">{untilText(h.date, today)}</span>
        <button type="button" className="btn small" aria-label={`Edit ${h.name}`}
          onClick={() => { setDate(h.date); setName(h.name); setEditing(true); }}>Edit</button>
        <button type="button" className="btn small" aria-label={`Remove ${h.name}`} onClick={() => act(() => api.del(`/api/schedule/holidays/${h.id}`))}>Remove</button>
      </li>
    );
  }
  return (
    <li>
      <form className="sched-holiday-edit" onSubmit={async (e) => {
        e.preventDefault();
        const patch: { date?: string; name?: string } = {};
        if (date !== h.date) patch.date = date;
        if (name.trim() !== h.name) patch.name = name.trim();
        if (!patch.date && !patch.name) {
          setEditing(false);
          return;
        }
        if (await act(() => api.patch(`/api/schedule/holidays/${h.id}`, patch))) setEditing(false);
      }}>
        <input type="date" required aria-label={`New date for ${h.name}`} value={date} onChange={(e) => setDate(e.target.value)} style={{ flex: '0 0 170px' }} />
        <input required maxLength={80} aria-label={`New name for ${h.name}`} value={name} onChange={(e) => setName(e.target.value)} className="grow" />
        <button type="submit" className="btn small" aria-label={`Save ${h.name}`}>Save</button>
        <button type="button" className="btn small" onClick={() => setEditing(false)}>Cancel</button>
      </form>
    </li>
  );
}
