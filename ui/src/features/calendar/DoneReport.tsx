// The Done report on Reports: what finished in a period, by project or by
// person, against plan; then Open work. Printable (Save as PDF from the
// print dialog) and downloadable as CSV.
import { useEffect, useState } from 'react';
import { shortDate } from '../../format';
import { linkProps } from '../../router';
import { useFetch } from '../../store';
import { DownloadButton } from './DownloadButton';
import { SaveToDrive } from './Drive';
import { type DoneReportData, type DoneRow, type Group, type OpenRow, isoDay, qs, resultText } from './types';

type PeriodKind = 'this_week' | 'last_week' | 'this_month' | 'custom';

const PERIODS: [PeriodKind, string][] = [
  ['this_week', 'This week'],
  ['last_week', 'Last week'],
  ['this_month', 'This month'],
  ['custom', 'Custom range'],
];

/** Weeks start on Monday. */
function range(kind: PeriodKind, now = new Date()): { from: string; to: string } {
  const day = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const monday = new Date(day);
  monday.setDate(day.getDate() - ((day.getDay() + 6) % 7));
  if (kind === 'last_week') {
    const from = new Date(monday);
    from.setDate(monday.getDate() - 7);
    const to = new Date(monday);
    to.setDate(monday.getDate() - 1);
    return { from: isoDay(from), to: isoDay(to) };
  }
  if (kind === 'this_month') {
    return {
      from: isoDay(new Date(day.getFullYear(), day.getMonth(), 1)),
      to: isoDay(new Date(day.getFullYear(), day.getMonth() + 1, 0)),
    };
  }
  const sunday = new Date(monday);
  sunday.setDate(monday.getDate() + 6);
  return { from: isoDay(monday), to: isoDay(sunday) };
}

function rate(r: number | null): string {
  return r === null ? 'no dated tasks' : `${Math.round(r * 100)}% on time`;
}

function Result({ row }: { row: DoneRow }) {
  const tone = row.days_late === null ? '' : row.days_late > 0 ? 'ap-late' : 'ap-ontime';
  const against = row.against === 'deadline' ? ' (deadline)' : '';
  return <span className={`ap ${tone}`}>{resultText(row.days_late)}{row.days_late !== null ? against : ''}</span>;
}

function GroupTable({ group, by }: { group: Group; by: 'project' | 'person' }) {
  const t = group.totals;
  return (
    <section className="cal-group" aria-label={group.name}>
      <h3 className="cal-group-head">
        {group.colour && <span className="swatch" style={{ background: group.colour }} aria-hidden="true" />}
        <span>{group.name}</span>
        <span className="muted small cal-group-sum">
          {t.done} finished, {t.on_time} on time, {t.late} late{t.no_date ? `, ${t.no_date} with no date` : ''} ({rate(t.on_time_rate)})
        </span>
      </h3>
      <div className="table-wrap">
        <table className="tasks cal-table">
          <thead>
            <tr>
              <th scope="col">Task</th>
              <th scope="col">{by === 'project' ? 'Assignee' : 'Project'}</th>
              <th scope="col">Planned end</th>
              <th scope="col">Deadline</th>
              <th scope="col">Finished</th>
              <th scope="col">Result</th>
            </tr>
          </thead>
          <tbody>
            {group.tasks.map((r) => (
              <tr key={r.task_id}>
                <th scope="row">
                  <a className="task-link" {...linkProps(`/t/${r.key}`)}>
                    <span className="mono key">{r.key}</span> {r.title}
                  </a>
                </th>
                <td>{by === 'project' ? (r.assignee_name ?? <span className="muted">Nobody</span>) : `${r.project_key} ${r.project_name}`}</td>
                <td className="date">{shortDate(r.planned_end)}</td>
                <td className="date">{shortDate(r.deadline)}</td>
                <td className="date">{shortDate(r.completed_at)}</td>
                <td><Result row={r} /></td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

function OpenList({ rows, label, empty, over }: { rows: OpenRow[]; label: string; empty: string; over: boolean }) {
  return (
    <section className="cal-open" aria-label={label}>
      <h3 className="cal-group-head">{label} <span className="muted small">({rows.length})</span></h3>
      {rows.length === 0 ? (
        <p className="muted small cal-empty">{empty}</p>
      ) : (
        <ul className="plain-list panel cal-open-list">
          {rows.map((r) => (
            <li key={r.task_id}>
              <a className="task-link grow" {...linkProps(`/t/${r.key}`)}>
                <span className="mono key">{r.key}</span> {r.title}
              </a>
              <span className="small muted">{r.assignee_name ?? 'Nobody'}</span>
              <span className="small muted">{r.status_name}</span>
              <span className={`small ${over ? 'ap-late' : ''}`}>
                {over ? `${r.days_over} day${r.days_over === 1 ? '' : 's'} overdue` : r.days_over === 0 ? 'Due today' : `Due ${shortDate(r.due)}`}
              </span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

export function DoneReportBody() {
  const [kind, setKind] = useState<PeriodKind>('this_week');
  const [custom, setCustom] = useState(() => range('this_month'));
  const [by, setBy] = useState<'project' | 'person'>('project');
  // "Today" is the viewer's day, so Overdue and Due soon match their calendar.
  const period = { ...(kind === 'custom' ? custom : range(kind)), today: isoDay(new Date()) };
  const valid = Boolean(period.from && period.to && period.from <= period.to);
  const { data, error } = useFetch<DoneReportData>(valid ? `/api/calendar/report${qs(period)}` : null);
  useEffect(() => {
    const after = () => document.body.classList.remove('print-done');
    window.addEventListener('afterprint', after);
    return () => window.removeEventListener('afterprint', after);
  }, []);
  const print = () => {
    document.body.classList.add('print-done');
    window.print();
  };
  const groups = data ? (by === 'project' ? data.by_project : data.by_person) : [];
  const t = data?.totals;
  return (
    <section className="panel form done-report" aria-labelledby="h-done">
      <div className="cal-head">
        <h2 id="h-done">Done</h2>
        <span className="muted small cal-print-only">
          {data && `${data.workspace}, finished ${shortDate(data.from)} to ${shortDate(data.to)}. Printed ${shortDate(data.today)}.`}
        </span>
        <div className="push row cal-wrap no-print">
          <DownloadButton className="btn small" path={`/api/calendar/report.csv${qs(period)}`} disabled={!valid}>Download CSV</DownloadButton>
          <button type="button" className="btn small" onClick={print} disabled={!data}>Print or save as PDF</button>
          <SaveToDrive label="Save CSV to Google Drive" disabled={!valid} body={{ what: 'done_csv', ...period }} />
          <SaveToDrive label="Save page to Google Drive" disabled={!valid} body={{ what: 'done_html', ...period }} />
        </div>
      </div>
      <div className="toolbar no-print">
        <div role="radiogroup" aria-label="Period" className="seg">
          {PERIODS.map(([k, label]) => (
            <button key={k} type="button" role="radio" aria-checked={kind === k} className={kind === k ? 'on' : ''} onClick={() => setKind(k)}>
              {label}
            </button>
          ))}
        </div>
        {kind === 'custom' && (
          <>
            <label className="inline small">
              From <input type="date" value={custom.from} onChange={(e) => setCustom({ ...custom, from: e.target.value })} />
            </label>
            <label className="inline small">
              To <input type="date" value={custom.to} onChange={(e) => setCustom({ ...custom, to: e.target.value })} />
            </label>
          </>
        )}
        <div role="radiogroup" aria-label="Group by" className="seg push">
          {(['project', 'person'] as const).map((g) => (
            <button key={g} type="button" role="radio" aria-checked={by === g} className={by === g ? 'on' : ''} onClick={() => setBy(g)}>
              By {g}
            </button>
          ))}
        </div>
      </div>
      {!valid && <p className="error-text">The period ends before it starts.</p>}
      {error && <p className="error-text">{error}</p>}
      {data && t && (
        <>
          <p className="cal-totals" aria-label="Totals">
            <span><strong>{t.done}</strong> finished</span>
            <span><strong>{t.on_time}</strong> on time</span>
            <span><strong>{t.late}</strong> late</span>
            {t.no_date > 0 && <span><strong>{t.no_date}</strong> with no planned date</span>}
            <span className="cal-rate"><strong>{t.on_time_rate === null ? '–' : `${Math.round(t.on_time_rate * 100)}%`}</strong> on-time rate</span>
          </p>
          {groups.length === 0 ? (
            <p className="muted cal-empty">
              Nothing was finished in this period. Tasks count here once they reach a done status; their finish date
              is set then, and you can change it on the task.
            </p>
          ) : (
            groups.map((g) => <GroupTable key={`${by}-${g.id ?? 'none'}`} group={g} by={by} />)
          )}
          <h2 className="cal-sub">Open work</h2>
          <OpenList rows={data.overdue} label="Overdue" empty="Nothing is overdue." over />
          <OpenList rows={data.due_soon} label={`Due in the next ${data.soon_days} days`} empty="Nothing is due in the next week." over={false} />
        </>
      )}
    </section>
  );
}
