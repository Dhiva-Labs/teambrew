// The audit page's activity timeline: events per day (by people and by
// AI) for the last 90 days, or the chosen dates, with the log's other
// filters. A bar is a button: it filters the log to that day, and choosing
// it again clears the day.
import { StackedBars } from '../../charts';
import { useFetch } from '../../store';

type DayCount = { day: string; events: number; ai: number; undone: number };

function iso(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

function parse(d: string): Date {
  const [y, m, day] = d.split('-').map(Number);
  return new Date(y, m - 1, day);
}

/** The days the timeline covers: the last 90, stretched to take in the
 *  From and To filters. At most a year and a bit. */
export function timelineDays(from: string, to: string, now = new Date()): string[] {
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  let start = new Date(today);
  start.setDate(today.getDate() - 89);
  let end = today;
  if (/^\d{4}-\d{2}-\d{2}$/.test(from) && parse(from) < start) start = parse(from);
  if (/^\d{4}-\d{2}-\d{2}$/.test(to) && parse(to) > end) end = parse(to);
  const out: string[] = [];
  for (let d = new Date(start); d <= end && out.length < 400; d.setDate(d.getDate() + 1)) out.push(iso(d));
  return out;
}

const SHORT = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' });

export function AuditTimeline({ base, from, to, onDay }: {
  /** The log's filters as an API query, without From and To. */
  base: string;
  from: string;
  to: string;
  onDay: (day: string | null) => void;
}) {
  const days = timelineDays(from, to);
  const start = parse(days[0]);
  const after = parse(days[days.length - 1]);
  after.setDate(after.getDate() + 1);
  const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
  const q = new URLSearchParams(base);
  q.set('from', start.toISOString());
  q.set('to', after.toISOString());
  if (tz) q.set('tz', tz);
  const { data, error } = useFetch<DayCount[]>(`/api/events/days?${q.toString()}`);
  const by = new Map((data ?? []).map((d) => [d.day, d]));
  const people = days.map((d) => (by.get(d)?.events ?? 0) - (by.get(d)?.ai ?? 0));
  const ai = days.map((d) => by.get(d)?.ai ?? 0);
  const total = people.reduce((a, b) => a + b, 0) + ai.reduce((a, b) => a + b, 0);
  const single = from && from === to ? days.indexOf(from) : -1;
  const busiest = days.reduce((m, _d, i) => (people[i] + ai[i] > people[m] + ai[m] ? i : m), 0);
  return (
    <div className="panel audit-timeline">
      {error && <p className="error-text">{error}</p>}
      <StackedBars
        title="Activity per day"
        tableLabel="Day"
        height={140}
        summary={
          data
            ? total === 0
              ? 'No events in these days.'
              : `${total} event${total === 1 ? '' : 's'} from ${SHORT.format(start)} to ${SHORT.format(parse(days[days.length - 1]))}; busiest ${SHORT.format(parse(days[busiest]))}. Choose a day to see only its events.`
            : 'Loading…'
        }
        labels={days.map((d) => SHORT.format(parse(d)))}
        series={[
          { key: 'people', name: 'By people', tone: 'planned', values: people },
          { key: 'ai', name: 'By AI', tone: 'actual', values: ai },
        ]}
        picked={single >= 0 ? single : null}
        pickHint="Enter shows only this day's events"
        onPick={(i) => onDay(i === single ? null : days[i])}
        actions={single >= 0 ? <button type="button" className="link-btn small" onClick={() => onDay(null)}>Show every day</button> : undefined}
      />
    </div>
  );
}
