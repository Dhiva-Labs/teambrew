import type { Change, LogEvent } from '../api';
import { AiBadge } from '../features/ai';
import { DATE_FIELDS, clock, dayHeading, fieldName, localDay, numberAsKey, showValue, visibleChanges, type Names } from '../format';
import { linkProps } from '../router';

const VIA: Record<string, string> = { app: 'app', web: 'web', api: 'API', mcp: 'MCP', cli: 'command line', system: 'system' };

function Value({ v, mono, strong }: { v: string | null; mono: boolean; strong: boolean }) {
  if (v === null) return <span className="val none">none</span>;
  return <span className={`val${mono ? ' mono' : ''}${strong ? ' new' : ''}`}>{v}</span>;
}

function ChangeRow({ c, e, names }: { c: Change; e: LogEvent; names: Names }) {
  const field = e.entity_type === 'project' && c.field === 'status' ? 'status_project' : c.field;
  let old = showValue(field, c.old, names, e.project_id);
  let neu = showValue(field, c.new, names, e.project_id);
  if (c.field === 'number') {
    const moved = e.changes.find((x) => x.field === 'project_id');
    old = numberAsKey(c.old, moved ? moved.old : e.project_id, names);
    neu = numberAsKey(c.new, moved ? moved.new : e.project_id, names);
  }
  const mono = DATE_FIELDS.has(c.field);
  if (e.action === 'created') {
    return (
      <div className="change">
        <dt>{fieldName(c.field)}</dt>
        <dd>
          <Value v={neu} mono={mono} strong />
        </dd>
      </div>
    );
  }
  if (c.field === 'deleted_at') return null;
  return (
    <div className="change">
      <dt>{fieldName(c.field)}</dt>
      <dd>
        <Value v={old} mono={mono} strong={false} />
        <span aria-hidden="true" className="arrow">→</span>
        <span className="sr">to</span>
        <Value v={neu} mono={mono} strong />
      </dd>
    </div>
  );
}

function verb(e: LogEvent, names: Names): string {
  const what = e.entity_type === 'user_access' ? 'access' : e.entity_type;
  switch (e.action) {
    case 'created':
      return `created this ${what}`;
    case 'updated':
      return `changed this ${what}`;
    case 'deleted':
      return `deleted this ${what}`;
    case 'restored':
      return `restored this ${what}`;
    case 'moved': {
      const from = e.changes.find((c) => c.field === 'project_id')?.old;
      const p = from ? names.projects.get(String(from)) : undefined;
      return `moved this task in${p ? ` from ${p.key} ${p.name}` : ''}`;
    }
    case 'left_project': {
      const to = e.changes.find((c) => c.field === 'project_id')?.new;
      const p = to ? names.projects.get(String(to)) : undefined;
      return `moved this task out${p ? ` to ${p.key} ${p.name}` : ''}`;
    }
    default:
      return e.action;
  }
}

function Subject({ e }: { e: LogEvent }) {
  if (e.entity_type === 'task' && e.entity_key)
    return (
      <a className="subject" {...linkProps(`/t/${e.entity_key}`)}>
        <span className="mono muted">{e.entity_key}</span> <span className="u">{e.entity_title}</span>
      </a>
    );
  if (e.entity_title) return <span className="subject">{e.entity_title}</span>;
  return null;
}

function EventItem({ e, names, showSubject }: { e: LogEvent; names: Names; showSubject: boolean }) {
  const changes = visibleChanges(e.action, e.changes);
  return (
    <li className="event" data-seq={e.seq} data-action={e.action}>
      <span className="mono muted time" title={new Date(e.at).toString()}>
        {clock(e.at)}
      </span>
      <div className="who">
        <span className="name">{e.actor_name ?? 'System'}</span>
        {e.agent && <AiBadge agent={e.agent} />}
        <span className="via">via {VIA[e.via] ?? e.via}</span>
      </div>
      <div className="what">
        <div className="headline">
          {showSubject && <Subject e={e} />}
          <span className="muted">{showSubject ? `· ${e.entity_type} ${e.action.replace('_', ' ')}` : verb(e, names)}</span>
          <span className="mono muted seq">#{e.seq}</span>
        </div>
        {e.action === 'deleted' || e.action === 'restored' ? null : (
          <dl className="changes">
            {changes.map((c) => (
              <ChangeRow key={c.field} c={c} e={e} names={names} />
            ))}
          </dl>
        )}
      </div>
    </li>
  );
}

/** Events newest first, grouped by day; one batch's events stay together. */
export function EventList({ events, names, showSubject, label }: {
  events: LogEvent[];
  names: Names;
  showSubject: boolean;
  label: string;
}) {
  const days: { day: string; items: LogEvent[][] }[] = [];
  for (const e of events) {
    const day = localDay(e.at);
    let d = days[days.length - 1];
    if (!d || d.day !== day) {
      d = { day, items: [] };
      days.push(d);
    }
    const last = d.items[d.items.length - 1];
    if (last && e.batch_id && last[0].batch_id === e.batch_id) last.push(e);
    else d.items.push([e]);
  }
  if (events.length === 0) return <p className="muted pad">Nothing yet.</p>;
  return (
    <div className="event-days" aria-label={label}>
      {days.map((d) => {
        const h = dayHeading(d.day);
        return (
          <section key={d.day} className="day">
            <h3>
              {h.rel && <span>{h.rel}</span>} <span className="muted">{h.date}</span>
            </h3>
            <ol className="events">
              {d.items.map((group) =>
                group.length === 1 ? (
                  <EventItem key={group[0].seq} e={group[0]} names={names} showSubject={showSubject} />
                ) : (
                  <li key={group[0].seq} className="batch">
                    <div className="batch-head">
                      One change, {group.length} events in one batch
                      {group.some((g) => g.action === 'moved' || g.action === 'left_project') ? ' (a move between projects)' : ''}
                    </div>
                    <ol className="events">
                      {group.map((e) => (
                        <EventItem key={e.seq} e={e} names={names} showSubject={showSubject} />
                      ))}
                    </ol>
                  </li>
                ),
              )}
            </ol>
          </section>
        );
      })}
    </div>
  );
}
