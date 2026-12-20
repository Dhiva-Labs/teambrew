// "What we delivered": the year-end (or any period) report on Reports.
// Totals, throughput per month, on time against late, who finished what,
// burn-up and slippage per project, milestones and the biggest slips; then
// the tables by project or person. Present shows one chart per slide, full
// screen, for a meeting. Exports: print or save as PDF, CSV, and the page
// (with its charts) or the CSV saved to Google Drive, where it joins the
// saved files list.
import { useEffect, useState } from 'react';
import { shortDate } from '../../format';
import { linkProps } from '../../router';
import { useFetch } from '../../store';
import { BurnChart, type Filters, NO_FILTERS, OnTimeDonut, PeopleChart, ReachNote, ReportFilterBar, SlippageChart, ThroughputChart, reportPath, scopeText } from './DoneReportCharts';
import { Present, type Slide } from './DoneReportPresent';
import { DownloadButton } from './DownloadButton';
import { SaveToDrive } from './Drive';
import { type Delivered, type DoneRow, type Group, isoDay, resultText } from './types';

type Kind = 'this_year' | 'last_year' | 'quarter' | 'custom';

const KINDS: [Kind, string][] = [
  ['this_year', 'This year'],
  ['last_year', 'Last year'],
  ['quarter', 'A quarter'],
  ['custom', 'Custom range'],
];

function yearRange(y: number) {
  return { from: `${y}-01-01`, to: `${y}-12-31` };
}

function quarterRange(y: number, q: number) {
  return { from: isoDay(new Date(y, (q - 1) * 3, 1)), to: isoDay(new Date(y, q * 3, 0)) };
}

const pct = (r: number | null) => (r === null ? '–' : `${Math.round(r * 100)}%`);

function Tiles({ d }: { d: Delivered }) {
  const t = d.totals;
  return (
    <dl className="report-tiles" aria-label="Delivered totals">
      <div><dt>Finished</dt><dd>{t.done}</dd></div>
      <div><dt>On-time rate</dt><dd>{pct(t.on_time_rate)}</dd></div>
      <div><dt>Average days late</dt><dd>{t.avg_days_late === null ? '0' : t.avg_days_late.toFixed(1)}</dd></div>
      <div><dt>Milestones hit</dt><dd>{d.milestones.hit} <span className="muted">of {d.milestones.planned}</span></dd></div>
      <div><dt>Projects</dt><dd>{d.by_project.length}</dd></div>
      <div><dt>People</dt><dd>{d.by_person.filter((g) => g.id).length}</dd></div>
    </dl>
  );
}

function Summary({ groups, by }: { groups: Group[]; by: 'project' | 'person' }) {
  return (
    <div className="table-wrap">
      <table className="tasks report-table">
        <caption className="sr">Delivered by {by}</caption>
        <thead>
          <tr>
            <th scope="col">{by === 'project' ? 'Project' : 'Person'}</th>
            <th scope="col" className="num">Finished</th>
            <th scope="col" className="num">On time</th>
            <th scope="col" className="num">Late</th>
            <th scope="col" className="num">No date</th>
            <th scope="col" className="num">On-time rate</th>
            <th scope="col" className="num">Average days late</th>
          </tr>
        </thead>
        <tbody>
          {groups.map((g) => (
            <tr key={g.id ?? 'none'}>
              <th scope="row">
                {g.colour && <span className="swatch" style={{ background: g.colour }} aria-hidden="true" />} {g.name}
              </th>
              <td className="num">{g.totals.done}</td>
              <td className="num">{g.totals.on_time}</td>
              <td className="num">{g.totals.late}</td>
              <td className="num">{g.totals.no_date}</td>
              <td className="num">{pct(g.totals.on_time_rate)}</td>
              <td className="num">{g.totals.avg_days_late === null ? '–' : g.totals.avg_days_late.toFixed(1)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function TaskCell({ r }: { r: DoneRow }) {
  return (
    <a className="task-link" {...linkProps(`/t/${r.key}`)}>
      <span className="mono key">{r.key}</span> {r.title}
    </a>
  );
}

function Milestones({ d }: { d: Delivered }) {
  const m = d.milestones;
  return (
    <section aria-labelledby="h-dl-ms" className="report-block">
      <h3 id="h-dl-ms" className="cal-group-head">Milestones <span className="muted small cal-group-sum">{m.hit} of {m.planned} planned in this period were hit</span></h3>
      {m.finished.length === 0 ? (
        <p className="muted small cal-empty">No milestones were finished in this period.</p>
      ) : (
        <ul className="plain-list panel cal-open-list">
          {m.finished.map((r) => (
            <li key={r.task_id}>
              <span className="grow"><TaskCell r={r} /></span>
              <span className="small muted">Finished {shortDate(r.completed_at)}</span>
              <span className={`small ap ${r.days_late !== null && r.days_late > 0 ? 'ap-late' : 'ap-ontime'}`}>{resultText(r.days_late)}</span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function Slips({ d }: { d: Delivered }) {
  return (
    <section aria-labelledby="h-dl-slips" className="report-block">
      <h3 id="h-dl-slips" className="cal-group-head">Biggest slips</h3>
      {d.slips.length === 0 ? (
        <p className="muted small cal-empty">Nothing finished late in this period.</p>
      ) : (
        <div className="table-wrap">
          <table className="tasks report-table">
            <thead>
              <tr>
                <th scope="col">Task</th>
                <th scope="col">Assignee</th>
                <th scope="col">Planned end</th>
                <th scope="col">Finished</th>
                <th scope="col">Late by</th>
                <th scope="col">Latest comment</th>
              </tr>
            </thead>
            <tbody>
              {d.slips.map((s) => (
                <tr key={s.task_id}>
                  <th scope="row"><TaskCell r={s} /></th>
                  <td>{s.assignee_name ?? <span className="muted">Nobody</span>}</td>
                  <td className="date">{shortDate(s.planned_end ?? s.deadline)}</td>
                  <td className="date">{shortDate(s.completed_at)}</td>
                  <td><span className="ap ap-late">{resultText(s.days_late)}</span></td>
                  <td className="report-note">{s.note ?? <span className="muted">None</span>}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}

/** The slides for Present: a title slide, then one chart per slide. */
function slides(d: Delivered): Slide[] {
  const title = `What we delivered${[d.project, d.person, d.team ? `Team ${d.team}` : null, d.manager].filter(Boolean).map((x) => `: ${x}`).join('')}`;
  return [
    { title, body: <div className="present-cover"><p className="muted">{d.workspace}, {shortDate(d.from)} to {shortDate(d.to)}</p><Tiles d={d} /></div> },
    { title: `Finished per ${d.bucket}`, body: <ThroughputChart buckets={d.throughput} bucket={d.bucket} height={380} /> },
    { title: 'On time against late', body: <OnTimeDonut totals={d.totals} /> },
    { title: 'Who finished what', body: <PeopleChart groups={d.by_person} big /> },
    ...(d.burn.length ? [{ title: 'Burn-up', body: <BurnChart burn={d.burn} height={380} /> }] : []),
    ...(d.slippage.length ? [{ title: 'Slippage', body: <SlippageChart rows={d.slippage} /> }] : []),
    { title: 'Milestones and slips', body: <div className="present-two"><Milestones d={d} /><Slips d={d} /></div> },
  ];
}

export function DeliveredReport() {
  const year = new Date().getFullYear();
  const [kind, setKind] = useState<Kind>('this_year');
  const [qYear, setQYear] = useState(year);
  const [q, setQ] = useState(Math.floor(new Date().getMonth() / 3) + 1);
  const [custom, setCustom] = useState(() => yearRange(year));
  const [f, setF] = useState<Filters>(NO_FILTERS);
  const [by, setBy] = useState<'project' | 'person'>('project');
  const [presenting, setPresenting] = useState(false);
  const period =
    kind === 'this_year' ? yearRange(year) : kind === 'last_year' ? yearRange(year - 1) : kind === 'quarter' ? quarterRange(qYear, q) : custom;
  const valid = Boolean(period.from && period.to && period.from <= period.to);
  const { data, error } = useFetch<Delivered>(valid ? reportPath('/api/calendar/report/delivered', period, f) : null);
  useEffect(() => {
    const after = () => document.body.classList.remove('print-delivered');
    window.addEventListener('afterprint', after);
    return () => window.removeEventListener('afterprint', after);
  }, []);
  const print = () => {
    document.body.classList.add('print-delivered');
    window.print();
  };
  const save = { ...period, today: isoDay(new Date()), project: f.project || undefined, person: f.person || undefined, team: f.team || undefined, manager: f.manager || undefined };
  return (
    <section className="panel form delivered-report" aria-labelledby="h-delivered">
      <div className="cal-head">
        <h2 id="h-delivered">What we delivered</h2>
        <span className="muted small">A report for a year-end or quarterly meeting: everything finished in the period.</span>
        <div className="push row cal-wrap no-print">
          <button type="button" className="btn small primary" onClick={() => setPresenting(true)} disabled={!data}>Present</button>
          <button type="button" className="btn small" onClick={print} disabled={!data}>Print or save as PDF</button>
          <DownloadButton className="btn small" path={reportPath('/api/calendar/report/delivered.csv', period, f)} disabled={!valid}>Download CSV</DownloadButton>
          <DownloadButton className="btn small" path={reportPath('/api/calendar/report/delivered.html', period, f)} disabled={!valid}>Download page</DownloadButton>
          <SaveToDrive label="Save report to Google Drive" disabled={!valid} body={{ what: 'delivered_html', ...save }} />
          <SaveToDrive label="Save report CSV to Google Drive" disabled={!valid} body={{ what: 'delivered_csv', ...save }} />
        </div>
      </div>
      {data && (
        <p className="cal-print-only delivered-print-head">
          {data.workspace}: finished {shortDate(data.from)} to {shortDate(data.to)}{scopeText(data)}. Printed {shortDate(data.today)}.
        </p>
      )}
      <div className="toolbar no-print" role="group" aria-label="Choose the report">
        <div role="radiogroup" aria-label="Report period" className="seg">
          {KINDS.map(([k, label]) => (
            <button key={k} type="button" role="radio" aria-checked={kind === k} className={kind === k ? 'on' : ''} onClick={() => setKind(k)}>{label}</button>
          ))}
        </div>
        {kind === 'quarter' && (
          <>
            <label className="select">
              <span>Quarter</span>
              <select aria-label="Quarter" value={q} onChange={(e) => setQ(Number(e.target.value))}>
                {[1, 2, 3, 4].map((n) => <option key={n} value={n}>Q{n}</option>)}
              </select>
            </label>
            <label className="select">
              <span>Year</span>
              <select aria-label="Quarter year" value={qYear} onChange={(e) => setQYear(Number(e.target.value))}>
                {[0, 1, 2, 3, 4].map((n) => <option key={n} value={year - n}>{year - n}</option>)}
              </select>
            </label>
          </>
        )}
        {kind === 'custom' && (
          <>
            <label className="inline small">From <input type="date" aria-label="Report from" value={custom.from} onChange={(e) => setCustom({ ...custom, from: e.target.value })} /></label>
            <label className="inline small">To <input type="date" aria-label="Report to" value={custom.to} onChange={(e) => setCustom({ ...custom, to: e.target.value })} /></label>
          </>
        )}
        <ReportFilterBar value={f} onChange={setF} label="Report" />
      </div>
      {!valid && <p className="error-text">The period ends before it starts.</p>}
      {error && <p className="error-text">{error}</p>}
      {data && <ReachNote d={data} />}
      {data && (
        <>
          <Tiles d={data} />
          <div className="report-grid">
            <div className="report-wide"><ThroughputChart buckets={data.throughput} bucket={data.bucket} /></div>
            <OnTimeDonut totals={data.totals} />
            <PeopleChart groups={data.by_person} />
            {data.burn.length > 0 && <div className="report-wide"><BurnChart key={`${f.project}-${f.person}-${f.team}-${f.manager}`} burn={data.burn} /></div>}
            {data.slippage.length > 0 && <div className="report-wide"><SlippageChart rows={data.slippage} /></div>}
          </div>
          <div className="cal-head">
            <h3 className="cal-sub">Delivered by {by}</h3>
            <div role="radiogroup" aria-label="Delivered by" className="seg push no-print">
              {(['project', 'person'] as const).map((g) => (
                <button key={g} type="button" role="radio" aria-checked={by === g} className={by === g ? 'on' : ''} onClick={() => setBy(g)}>By {g}</button>
              ))}
            </div>
          </div>
          {data.totals.done === 0 ? (
            <p className="muted cal-empty">Nothing was finished in this period.</p>
          ) : (
            <Summary groups={by === 'project' ? data.by_project : data.by_person} by={by} />
          )}
          <Milestones d={data} />
          <Slips d={data} />
          {presenting && <Present slides={slides(data)} onClose={() => setPresenting(false)} />}
        </>
      )}
    </section>
  );
}
