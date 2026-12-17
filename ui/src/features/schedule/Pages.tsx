// Portfolio and Workload: workspace-wide pages.
import { useMemo, useState } from 'react';
import { Avatar, Swatch } from '../../components/bits';
import { PROJECT_STATUS_NAMES } from '../../format';
import { linkProps } from '../../router';
import { useFetch } from '../../store';
import { dayNum, dayStr, label, mondayOf, plural, todayNum } from './lib';

type Dated = { key: string; title: string; date: string };

type PortfolioRow = {
  id: string;
  key: string;
  name: string;
  colour: string;
  status: string;
  lead_id: string | null;
  lead_name: string | null;
  tasks: number;
  done: number;
  progress: number;
  start: string | null;
  end: string | null;
  late: number;
  overdue: number;
  next_milestone: Dated | null;
  next_deadline: Dated | null;
  baseline_name: string | null;
  drift_days: number | null;
  health: 'on_track' | 'at_risk' | 'late' | 'done';
  health_reason: string;
};

const HEALTH: Record<PortfolioRow['health'], string> = { on_track: 'On track', at_risk: 'At risk', late: 'Late', done: 'Done' };

export function Portfolio() {
  const { data, error } = useFetch<PortfolioRow[]>(`/api/schedule/portfolio?today=${dayStr(todayNum())}`);
  const today = todayNum();
  const [lo, hi] = useMemo(() => {
    const ns = [today];
    for (const r of data ?? []) {
      if (r.start) ns.push(dayNum(r.start));
      if (r.end) ns.push(dayNum(r.end));
    }
    return [mondayOf(Math.min(...ns)), Math.max(...ns) + 7];
  }, [data, today]);
  const pct = (n: number) => `${((n - lo) / Math.max(hi - lo, 1)) * 100}%`;
  return (
    <div className="view sched-portfolio">
      <header className="page-header"><h1>Portfolio</h1></header>
      <p className="muted small">Every project with its health, lead, progress and planned window. Health comes from overdue tasks and from drift against each project's newest baseline, counted in working days.</p>
      {error && <p className="error-text">{error}</p>}
      {data && data.length === 0 && (
        <div className="panel sched-empty"><h2>No projects yet</h2><p className="muted">Make a project with New project in the sidebar; it shows here with its health and dates.</p></div>
      )}
      {data && data.length > 0 && (
        <div className="table-wrap">
          <table className="sched-table portfolio">
            <thead>
              <tr>
                <th scope="col">Project</th>
                <th scope="col">Health</th>
                <th scope="col">Lead</th>
                <th scope="col">Progress</th>
                <th scope="col">Planned window <span className="muted small">({label(lo)} to {label(hi)})</span></th>
                <th scope="col">Late</th>
                <th scope="col">Next milestone</th>
              </tr>
            </thead>
            <tbody>
              {data.map((r) => (
                <tr key={r.id} data-project={r.key}>
                  <th scope="row">
                    <a className="sched-proj" {...linkProps(`/p/${r.key}/timeline`)}>
                      <Swatch colour={r.colour} />
                      <span className="mono muted small">{r.key}</span>
                      <span>{r.name}</span>
                    </a>
                    <div className="muted small">{PROJECT_STATUS_NAMES[r.status] ?? r.status} · {plural(r.tasks, 'task')}</div>
                  </th>
                  <td>
                    <span className={`pill health-${r.health}`}>{HEALTH[r.health]}</span>
                    <div className="muted small">{r.health_reason}</div>
                  </td>
                  <td>{r.lead_name ?? <span className="muted">No lead</span>}</td>
                  <td>
                    <span className="progress"><span className="bar" style={{ width: 60 }}><span style={{ width: `${r.progress}%` }} /></span>{r.progress}%</span>
                    <div className="muted small">{r.done} of {r.tasks} done</div>
                  </td>
                  <td className="sched-window">
                    {r.start && r.end ? (
                      <>
                        <div className="sched-track" aria-hidden="true">
                          <span className="sched-track-bar" style={{ left: pct(dayNum(r.start)), width: `calc(${pct(dayNum(r.end) + 1)} - ${pct(dayNum(r.start))})`, background: r.colour }} />
                          <span className="sched-track-today" style={{ left: pct(today) }} />
                        </div>
                        <div className="small">{label(r.start)} to {label(r.end)}
                          {r.drift_days ? <span className={r.drift_days > 0 ? 'ap ap-late' : 'ap ap-early'}> · {plural(Math.abs(r.drift_days), 'working day')} {r.drift_days > 0 ? 'behind' : 'ahead of'} {r.baseline_name}</span> : null}
                        </div>
                      </>
                    ) : <span className="muted small">No planned dates yet</span>}
                  </td>
                  <td>{r.late > 0 ? <span className="ap ap-late">{r.late}</span> : <span className="muted">0</span>}{r.overdue > 0 && <div className="small sched-bad-text">{r.overdue} past deadline</div>}</td>
                  <td>
                    {r.next_milestone ? (
                      <><span className="milestone"><span className="diamond" />{r.next_milestone.title}</span><div className="muted small">{label(r.next_milestone.date)}</div></>
                    ) : r.next_deadline ? (
                      <span className="muted small">No milestone; next deadline {label(r.next_deadline.date)} ({r.next_deadline.key})</span>
                    ) : <span className="muted small">No milestone set</span>}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

type CellTask = { id: string; key: string; title: string; project_id: string; hours: number };
type Cell = { hours: number; tasks: CellTask[]; over: boolean };
type PersonLoad = { id: string | null; inactive: boolean; name: string; colour: string; weeks: Cell[]; total_hours: number; over_weeks: number };
type WorkloadData = {
  weeks: { start: string; end: string; working_days: number; capacity_hours: number }[];
  people: PersonLoad[];
  unassigned: PersonLoad;
  undated: number;
  hours_per_day: number;
};

export function Workload() {
  const [from, setFrom] = useState(mondayOf(todayNum()));
  const [count, setCount] = useState(6);
  const { data, error } = useFetch<WorkloadData>(`/api/schedule/workload?from=${dayStr(from)}&weeks=${count}`);
  const rows = data ? [...data.people, ...(data.unassigned.total_hours > 0 || data.unassigned.weeks.some((w) => w.tasks.length) ? [data.unassigned] : [])] : [];
  const over = data ? data.people.filter((p) => p.over_weeks > 0) : [];
  return (
    <div className="view sched-workload">
      <header className="page-header"><h1>Workload</h1></header>
      <p className="muted small">
        Each person by week: their open tasks and estimated hours against what the week holds (working days × {data?.hours_per_day ?? 8} h).
        Hours are task estimates, spread over each task's working days. Over-allocated weeks are marked.
      </p>
      <div className="toolbar">
        <button type="button" className="btn" onClick={() => setFrom(from - 7)} aria-label="Earlier weeks">‹</button>
        <button type="button" className="btn" onClick={() => setFrom(mondayOf(todayNum()))}>This week</button>
        <button type="button" className="btn" onClick={() => setFrom(from + 7)} aria-label="Later weeks">›</button>
        <span className="toolbar-title">Weeks of {label(from)} to {label(from + (count - 1) * 7)}</span>
        <label className="select push"><span className="sr">Weeks shown</span>
          <select aria-label="Weeks shown" value={count} onChange={(e) => setCount(Number(e.target.value))}>
            {[4, 6, 8, 12].map((n) => <option key={n} value={n}>{n} weeks</option>)}
          </select>
        </label>
      </div>
      {error && <p className="error-text">{error}</p>}
      {data && over.length > 0 && (
        <p className="sched-flagline" role="status"><span className="sched-flag" aria-hidden="true">!</span>
          Over-allocated: {over.map((p) => `${p.name} (${plural(p.over_weeks, 'week')})`).join(', ')}.
        </p>
      )}
      {data && (
        <div className="table-wrap">
          <table className="sched-table workload">
            <thead>
              <tr>
                <th scope="col">Person</th>
                {data.weeks.map((w) => (
                  <th key={w.start} scope="col" className={dayNum(w.start) === mondayOf(todayNum()) ? 'this-week' : ''}>
                    <div className="th2">{dayNum(w.start) === mondayOf(todayNum()) ? 'This week' : `Week of ${label(w.start)}`}<span>{w.capacity_hours} h · {plural(w.working_days, 'working day')}</span></div>
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rows.map((p) => (
                <tr key={p.id ?? 'none'} data-person={p.name}>
                  <th scope="row"><span className="sched-person">{p.id ? <Avatar name={p.name} colour={p.colour} size={24} /> : null}{p.name}</span>
                    <div className="muted small">{p.total_hours} h in these weeks</div>
                    {p.inactive && <div className="small sched-bad-text">No longer active: give these tasks to someone else.</div>}
                  </th>
                  {p.weeks.map((c, i) => {
                    const cap = data.weeks[i].capacity_hours;
                    const share = cap > 0 ? Math.min(c.hours / cap, 1.5) : 0;
                    return (
                      <td key={i} className={`wl-cell${c.over ? ' over' : ''}`} data-week={data.weeks[i].start}>
                        {c.tasks.length === 0 ? <span className="muted small">Free</span> : (
                          <details>
                            <summary>
                              <span className="wl-hours">{c.hours} h</span>
                              {p.id && <span className="muted small"> of {cap}</span>}
                              {c.over && <span className="wl-over"> · over by {Math.round((c.hours - cap) * 10) / 10} h</span>}
                              <span className="wl-bar" aria-hidden="true"><span style={{ width: `${(share / 1.5) * 100}%` }} /></span>
                              <span className="muted small">{plural(c.tasks.length, 'task')}</span>
                            </summary>
                            <ul className="wl-tasks">
                              {c.tasks.map((t) => (
                                <li key={t.id}><a className="mono" {...linkProps(`/t/${t.key}`)}>{t.key}</a> {t.title} <span className="muted small">{t.hours} h</span></li>
                              ))}
                            </ul>
                          </details>
                        )}
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {data && data.undated > 0 && <p className="muted small">{plural(data.undated, 'assigned open task')} {data.undated === 1 ? 'has' : 'have'} no planned dates and {data.undated === 1 ? 'is' : 'are'} not counted.</p>}
      {data && rows.every((p) => p.total_hours === 0 && p.weeks.every((w) => w.tasks.length === 0)) && (
        <p className="muted">Nothing is planned in these weeks. Give tasks an assignee, planned dates and an estimate, and they show here.</p>
      )}
    </div>
  );
}
