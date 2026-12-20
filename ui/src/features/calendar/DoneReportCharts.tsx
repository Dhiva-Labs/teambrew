// The charts on Reports, from GET /api/calendar/report/delivered: an
// overview at the top of the page (throughput, on time against late,
// burn-up, workload ahead, slippage), filtered by period, project,
// person, team and manager. The year-end report (DoneReportDelivered) uses the same charts.
import { useState } from 'react';
import { Donut, Dumbbell, HBars, Lines, StackedBars } from '../../charts';
import { shortDate } from '../../format';
import { useFetch, useStore } from '../../store';
import { type Bucket, type Burn, type Delivered, type Group, type SlipBar, type Totals, type Workload, isoDay, qs } from './types';

export type Filters = { project: string; person: string; team: string; manager: string };

export const NO_FILTERS: Filters = { project: '', person: '', team: '', manager: '' };

/** The filters as words, for headings: ", WEB Website, Team Design". */
export function scopeText(d: Delivered) {
  return [d.project, d.person, d.team ? `Team ${d.team}` : null, d.manager].filter(Boolean).map((x) => `, ${x}`).join('');
}

/** A note when the reader sees only part of the workspace. */
export function ReachNote({ d }: { d: Delivered }) {
  if (d.everyone) return null;
  return (
    <p className="muted small" role="note">
      You see the projects you lead, the people who report to you and your own tasks. Owners and admins see everyone.
    </p>
  );
}

type PersonPick = { id: string; name: string; team?: string | null; manager_id?: string | null; deleted_at?: string | null };

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

export function ThroughputChart({ buckets, bucket, height }: { buckets: Bucket[]; bucket: 'week' | 'month'; height?: number }) {
  const total = buckets.reduce((a, b) => a + b.done, 0);
  const best = buckets.reduce<Bucket | null>((m, b) => (!m || b.done > m.done ? b : m), null);
  const tie = best ? buckets.filter((b) => b.done === best.done).length > 1 : true;
  const dated = buckets.reduce((a, b) => a + b.on_time + b.late, 0);
  const onTime = buckets.reduce((a, b) => a + b.on_time, 0);
  return (
    <StackedBars
      title={`Finished per ${bucket}`}
      tableLabel={bucket === 'week' ? 'Week of' : 'Month'}
      height={height}
      summary={total === 0 ? undefined : `${plural(total, 'task')} finished${dated ? `, ${Math.round((onTime / dated) * 100)}% of those with a date on time` : ''}.${tie ? '' : ` Busiest ${bucket}: ${best?.label} (${best?.done}).`}`}
      empty={total === 0 ? 'Nothing was finished in this period. Tasks count once they reach a done status.' : null}
      labels={buckets.map((b) => b.label)}
      series={[
        { key: 'on_time', name: 'On time', tone: 'ontime', values: buckets.map((b) => b.on_time) },
        { key: 'late', name: 'Late', tone: 'late', values: buckets.map((b) => b.late) },
        { key: 'no_date', name: 'No planned date', tone: 'nodate', values: buckets.map((b) => b.no_date) },
      ]}
    />
  );
}

export function OnTimeDonut({ totals }: { totals: Totals }) {
  const rate = totals.on_time_rate === null ? '–' : `${Math.round(totals.on_time_rate * 100)}%`;
  return (
    <Donut
      title="On time against late"
      summary={totals.done ? `Measured against each task's planned end, or its deadline when it has no planned end.` : undefined}
      centre={rate}
      centreLabel="on time"
      parts={[
        { key: 'on_time', name: 'On time', tone: 'ontime', value: totals.on_time },
        { key: 'late', name: 'Late', tone: 'late', value: totals.late },
        { key: 'no_date', name: 'No planned date', tone: 'nodate', value: totals.no_date },
      ]}
      side={
        <li className="chart-note">
          <span className="muted small">Average days late</span>{' '}
          <strong>{totals.avg_days_late === null ? 'none late' : totals.avg_days_late.toFixed(1)}</strong>
        </li>
      }
    />
  );
}

export function PeopleChart({ groups, big }: { groups: Group[]; big?: boolean }) {
  const rows = groups.slice(0, 12);
  return (
    <HBars
      rowHeight={big ? 44 : 26}
      title="Finished per person"
      rowLabel="Person"
      summary={groups.length > 12 ? `The 12 people who finished the most, of ${groups.length}.` : undefined}
      empty={rows.length === 0 ? 'Nobody finished anything in this period.' : null}
      series={[
        { key: 'on_time', name: 'On time', tone: 'ontime' },
        { key: 'late', name: 'Late', tone: 'late' },
        { key: 'no_date', name: 'No planned date', tone: 'nodate' },
      ]}
      rows={rows.map((g) => ({ label: g.name, values: [g.totals.on_time, g.totals.late, g.totals.no_date] }))}
    />
  );
}

/** Burn-up for one project at a time, by tasks or by estimate hours. */
export function BurnChart({ burn, height }: { burn: Burn[]; height?: number }) {
  const [pick, setPick] = useState<string>('');
  const [hours, setHours] = useState(false);
  const b = burn.find((x) => x.project_id === pick) ?? burn[0];
  if (!b) {
    return <Lines title="Burn-up" labels={[]} series={[]} empty="No project had work finished in this period." />;
  }
  const lastPoint = [...b.points].reverse().find((p) => p.done !== null);
  const last = lastPoint && { ...lastPoint, label: lastPoint.date === isoDay(new Date()) ? 'today' : lastPoint.label };
  const v = (n: number | null) => n;
  const series = hours
    ? [
        { key: 'scope', name: 'Scope', tone: 'scope' as const, values: b.points.map((p) => v(p.scope_hours)) },
        { key: 'done', name: 'Done', tone: 'done' as const, values: b.points.map((p) => v(p.done_hours)) },
        ...(b.baseline_name ? [{ key: 'baseline', name: `Baseline (${b.baseline_name})`, tone: 'baseline' as const, dashed: true, values: b.points.map((p) => v(p.baseline_hours)) }] : []),
      ]
    : [
        { key: 'scope', name: 'Scope', tone: 'scope' as const, values: b.points.map((p) => p.scope) },
        { key: 'done', name: 'Done', tone: 'done' as const, values: b.points.map((p) => p.done) },
        ...(b.baseline_name ? [{ key: 'baseline', name: `Baseline (${b.baseline_name})`, tone: 'baseline' as const, dashed: true, values: b.points.map((p) => p.baseline) }] : []),
      ];
  return (
    <Lines
      title={`Burn-up: ${b.key} ${b.name}`}
      height={height}
      unit={hours ? ' h' : ''}
      summary={
        last
          ? hours
            ? `${(last.done_hours ?? 0).toFixed(1)} of ${(last.scope_hours ?? 0).toFixed(1)} estimated hours done by ${last.label}.`
            : `${last.done} of ${last.scope} tasks done by ${last.label}.${b.baseline_name ? '' : ' Take a baseline on the Timeline to compare with the plan.'}`
          : 'This period has not started yet.'
      }
      labels={b.points.map((p) => p.label)}
      series={series}
      actions={
        <span className="inline small no-print chart-actions">
          {burn.length > 1 && (
            <select aria-label="Burn-up project" value={b.project_id} onChange={(e) => setPick(e.target.value)}>
              {burn.map((x) => <option key={x.project_id} value={x.project_id}>{x.key} {x.name}</option>)}
            </select>
          )}
          <span role="radiogroup" aria-label="Burn-up measure" className="seg">
            <button type="button" role="radio" aria-checked={!hours} className={!hours ? 'on' : ''} onClick={() => setHours(false)}>Tasks</button>
            <button type="button" role="radio" aria-checked={hours} className={hours ? 'on' : ''} onClick={() => setHours(true)}>Estimate hours</button>
          </span>
        </span>
      }
    />
  );
}

export function SlippageChart({ rows }: { rows: SlipBar[] }) {
  const moved = rows.filter((r) => (r.drift_days ?? 0) > 0).length;
  return (
    <Dumbbell
      title="Slippage by project"
      summary={rows.length ? `${plural(moved, 'project')} now planned to end later than ${moved === 1 ? 'its' : 'their'} baseline.` : undefined}
      rows={rows.map((r) => ({
        label: `${r.key} ${r.name}`,
        baseline: r.baseline_end,
        planned: r.planned_end,
        actual: r.actual_end,
        note: r.drift_days === null ? (r.baseline_end ? undefined : 'no baseline') : r.drift_days === 0 ? 'on its baseline' : `${Math.abs(r.drift_days)} days ${r.drift_days > 0 ? 'later' : 'earlier'} than the baseline`,
      }))}
    />
  );
}

/** Planned hours per week against capacity, one small chart per person. */
export function WorkloadCharts({ load }: { load: Workload }) {
  const people = [...load.people.filter((p) => !p.inactive && p.total_hours > 0), ...(load.unassigned.total_hours > 0 ? [load.unassigned] : [])];
  const labels = load.weeks.map((w) => shortDate(w.start));
  const over = people.filter((p) => p.over_weeks > 0).length;
  return (
    <section className="chart-load" aria-labelledby="h-load">
      <div className="chart-head">
        <h3 id="h-load">Workload, next {load.weeks.length} weeks</h3>
        <span className="muted small">
          Planned hours from each task's dates and estimate, against {load.hours_per_day} hours a working day.
          {over > 0 ? ` ${plural(over, 'person is', 'people are')} over capacity in some week.` : ''}
        </span>
      </div>
      {people.length === 0 ? (
        <p className="chart-empty muted">Nobody has planned hours in the next weeks. Give tasks dates and an estimate to see the load.</p>
      ) : (
        <div className="chart-multiples">
          {people.slice(0, 8).map((p) => (
            <StackedBars
              key={p.id ?? 'none'}
              className="chart-small"
              title={p.name}
              tableLabel="Week of"
              height={150}
              unit=" h"
              summary={`${p.total_hours.toFixed(1)} h planned${p.over_weeks ? `, over in ${plural(p.over_weeks, 'week')}` : ''}`}
              labels={labels}
              capacity={p.id ? load.weeks.map((w) => w.capacity_hours) : undefined}
              series={[{ key: 'h', name: 'Planned hours', tone: 'planned', values: p.weeks.map((c) => c.hours) }]}
            />
          ))}
        </div>
      )}
      {people.length > 8 && <p className="muted small">The 8 people with the most planned hours are shown; see Workload for everyone.</p>}
    </section>
  );
}

/** Project, person, team and manager pickers, shared by the overview and the year-end report. */
export function ReportFilterBar({ value, onChange, label }: { value: Filters; onChange: (f: Filters) => void; label: string }) {
  const { projects } = useStore();
  const { data: people } = useFetch<PersonPick[]>('/api/people');
  const live = (people ?? []).filter((p) => !p.deleted_at);
  const teams = [...new Set(live.map((p) => p.team?.trim()).filter((t): t is string => Boolean(t)))].sort((a, b) => a.localeCompare(b));
  const managerIds = new Set(live.map((p) => p.manager_id).filter(Boolean));
  const managers = live.filter((p) => managerIds.has(p.id));
  return (
    <>
      <label className="select">
        <span>Project</span>
        <select aria-label={`${label}: project`} value={value.project} onChange={(e) => onChange({ ...value, project: e.target.value })}>
          <option value="">Every project</option>
          {projects.filter((p) => !p.deleted_at).map((p) => <option key={p.id} value={p.id}>{p.key} {p.name}</option>)}
        </select>
      </label>
      <label className="select">
        <span>Person</span>
        <select aria-label={`${label}: person`} value={value.person} onChange={(e) => onChange({ ...value, person: e.target.value })}>
          <option value="">Everyone</option>
          {live.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
          <option value="none">Nobody assigned</option>
        </select>
      </label>
      {(teams.length > 0 || value.team) && (
        <label className="select">
          <span>Team</span>
          <select aria-label={`${label}: team`} value={value.team} onChange={(e) => onChange({ ...value, team: e.target.value })}>
            <option value="">Every team</option>
            {teams.map((t) => <option key={t} value={t}>{t}</option>)}
          </select>
        </label>
      )}
      {(managers.length > 0 || value.manager) && (
        <label className="select">
          <span>Reports to</span>
          <select aria-label={`${label}: manager`} value={value.manager} onChange={(e) => onChange({ ...value, manager: e.target.value })}>
            <option value="">Anyone</option>
            {managers.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
          </select>
        </label>
      )}
    </>
  );
}

type OverviewPeriod = 'last_4w' | 'last_12w' | 'this_quarter' | 'this_year' | 'custom';

const OVERVIEW: [OverviewPeriod, string][] = [
  ['last_4w', 'Last 4 weeks'],
  ['last_12w', 'Last 12 weeks'],
  ['this_quarter', 'This quarter'],
  ['this_year', 'This year'],
  ['custom', 'Custom range'],
];

function overviewRange(kind: OverviewPeriod, now = new Date()): { from: string; to: string } {
  const day = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const monday = new Date(day);
  monday.setDate(day.getDate() - ((day.getDay() + 6) % 7));
  const sunday = new Date(monday);
  sunday.setDate(monday.getDate() + 6);
  if (kind === 'last_4w' || kind === 'last_12w') {
    const from = new Date(monday);
    from.setDate(monday.getDate() - 7 * (kind === 'last_4w' ? 3 : 11));
    return { from: isoDay(from), to: isoDay(sunday) };
  }
  if (kind === 'this_quarter') {
    const q = Math.floor(day.getMonth() / 3) * 3;
    return { from: isoDay(new Date(day.getFullYear(), q, 1)), to: isoDay(new Date(day.getFullYear(), q + 3, 0)) };
  }
  return { from: isoDay(new Date(day.getFullYear(), 0, 1)), to: isoDay(new Date(day.getFullYear(), 11, 31)) };
}

export function reportPath(base: string, p: { from: string; to: string }, f: Filters, bucket?: string) {
  return `${base}${qs({ from: p.from, to: p.to, today: isoDay(new Date()), project: f.project, person: f.person, team: f.team, manager: f.manager, bucket })}`;
}

/** The charts at the top of Reports. */
export function ReportsOverview() {
  const [kind, setKind] = useState<OverviewPeriod>('last_12w');
  const [custom, setCustom] = useState(() => overviewRange('this_quarter'));
  const [f, setF] = useState<Filters>(NO_FILTERS);
  const period = kind === 'custom' ? custom : overviewRange(kind);
  const valid = Boolean(period.from && period.to && period.from <= period.to);
  const { data, error } = useFetch<Delivered>(valid ? reportPath('/api/calendar/report/delivered', period, f, kind === 'this_year' ? 'month' : undefined) : null);
  return (
    <section className="panel form report-overview no-print" aria-labelledby="h-overview">
      <div className="cal-head">
        <h2 id="h-overview">Overview</h2>
        {data && <span className="muted small">{shortDate(data.from)} to {shortDate(data.to)}{scopeText(data)}</span>}
      </div>
      <div className="toolbar" role="group" aria-label="Filter the charts">
        <div role="radiogroup" aria-label="Chart period" className="seg">
          {OVERVIEW.map(([k, label]) => (
            <button key={k} type="button" role="radio" aria-checked={kind === k} className={kind === k ? 'on' : ''} onClick={() => setKind(k)}>{label}</button>
          ))}
        </div>
        {kind === 'custom' && (
          <>
            <label className="inline small">From <input type="date" aria-label="Charts from" value={custom.from} onChange={(e) => setCustom({ ...custom, from: e.target.value })} /></label>
            <label className="inline small">To <input type="date" aria-label="Charts to" value={custom.to} onChange={(e) => setCustom({ ...custom, to: e.target.value })} /></label>
          </>
        )}
        <ReportFilterBar value={f} onChange={setF} label="Charts" />
      </div>
      {!valid && <p className="error-text">The period ends before it starts.</p>}
      {error && <p className="error-text">{error}</p>}
      {data && <ReachNote d={data} />}
      {data && (
        <div className="report-grid">
          <div className="report-wide"><ThroughputChart buckets={data.throughput} bucket={data.bucket} /></div>
          <OnTimeDonut totals={data.totals} />
          <BurnChart key={`${f.project}-${f.person}-${f.team}-${f.manager}`} burn={data.burn} />
          <div className="report-wide"><WorkloadCharts load={data.workload} /></div>
          <div className="report-wide"><SlippageChart rows={data.slippage} /></div>
        </div>
      )}
    </section>
  );
}
