import { useMemo } from 'react';
import type { Change, LogEvent } from '../api';
import { DATE_FIELDS, clock, dayHeading, fieldName, localDay, numberAsKey, showValue, visibleChanges, type Names } from '../format';
import { linkProps } from '../router';
import { usePeople } from '../features/team/people';
import { RevertControl } from '../features/team/revert';
import type { PersonRow } from '../features/team/types';

const VIA: Record<string, string> = { app: 'app', web: 'web', api: 'API', mcp: 'MCP', cli: 'command line', system: 'system' };

/** Logged, but never undoable (plan, section 5). */
const NOT_UNDOABLE = new Set(['user_access', 'credential', 'session', 'api_token', 'invite', 'reset_link', 'feed_token', 'device', 'two_factor', 'google_link']);

const TEAM_FIELDS: Record<string, string> = {
  assignee_id: 'Assignee',
  watchers: 'Watchers',
  body: 'Comment',
  mentions: 'Mentions',
  author_id: 'Author',
};

/** Fields a comment's events carry that its headline already says. */
const COMMENT_HIDDEN = new Set(['project_id', 'task_id', 'author_id']);

function Value({ v, mono, strong }: { v: string | null; mono: boolean; strong: boolean }) {
  if (v === null) return <span className="val none">none</span>;
  return <span className={`val${mono ? ' mono' : ''}${strong ? ' new' : ''}`}>{v}</span>;
}

function personList(v: unknown, people: Map<string, PersonRow>): string | null {
  if (!Array.isArray(v) || v.length === 0) return null;
  return v.map((id) => people.get(String(id))?.name ?? 'someone').join(', ');
}

function show(field: string, v: unknown, names: Names, people: Map<string, PersonRow>, projectId: string | null): string | null {
  switch (field) {
    case 'assignee_id':
    case 'author_id':
      return v ? people.get(String(v))?.name ?? 'someone' : null;
    case 'watchers':
    case 'mentions':
      return personList(v, people);
    case 'body':
      return typeof v === 'string' ? (v.length > 140 ? `${v.slice(0, 140)}…` : v).replace(/<@([A-Za-z0-9-]+)>/g, (_, id: string) => `@${people.get(id)?.name ?? 'someone'}`) : null;
    default:
      return showValue(field, v, names, projectId);
  }
}

function ChangeRow({ c, e, names, people }: { c: Change; e: LogEvent; names: Names; people: Map<string, PersonRow> }) {
  const field = e.entity_type === 'project' && c.field === 'status' ? 'status_project' : c.field;
  let old = show(field, c.old, names, people, e.project_id);
  let neu = show(field, c.new, names, people, e.project_id);
  if (c.field === 'number') {
    const moved = e.changes.find((x) => x.field === 'project_id');
    old = numberAsKey(c.old, moved ? moved.old : e.project_id, names);
    neu = numberAsKey(c.new, moved ? moved.new : e.project_id, names);
  }
  const mono = DATE_FIELDS.has(c.field);
  const label = TEAM_FIELDS[c.field] ?? fieldName(c.field);
  if (e.action === 'created' || e.action === 'commented' || e.action === 'imported') {
    return (
      <div className="change">
        <dt>{label}</dt>
        <dd>
          <Value v={neu} mono={mono} strong />
        </dd>
      </div>
    );
  }
  if (c.field === 'deleted_at') return null;
  return (
    <div className="change">
      <dt>{label}</dt>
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
    case 'reverted':
      return `reverted a change to this ${what}`;
    case 'commented':
      return 'commented';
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
  if ((e.entity_type === 'task' || e.entity_type === 'comment') && e.entity_key)
    return (
      <a className="subject" {...linkProps(`/t/${e.entity_key}`)}>
        <span className="mono muted">{e.entity_key}</span> <span className="u">{e.entity_title}</span>
      </a>
    );
  if (e.entity_title) return <span className="subject">{e.entity_title}</span>;
  return null;
}

const canRevert = (e: LogEvent) => !NOT_UNDOABLE.has(e.entity_type) && !(e.entity_type === 'workspace' && e.action === 'created');

function EventItem({ e, names, people, showSubject, revert }: {
  e: LogEvent;
  names: Names;
  people: Map<string, PersonRow>;
  showSubject: boolean;
  revert: boolean;
}) {
  const action = e.action === 'commented' || e.action === 'imported' ? 'created' : e.action;
  const changes = visibleChanges(action, e.changes).filter((c) => e.entity_type !== 'comment' || !COMMENT_HIDDEN.has(c.field));
  return (
    <li className="event" data-seq={e.seq} data-action={e.action}>
      <span className="mono muted time" title={new Date(e.at).toString()}>
        {clock(e.at)}
      </span>
      <div className="who">
        <span className="name">{e.actor_name ?? 'System'}</span>
        {e.agent || e.via === 'mcp' ? (
          <span className="ai-badge" title={e.agent ?? 'Made through MCP'}>AI</span>
        ) : null}
        <span className="via">via {VIA[e.via] ?? e.via}</span>
        {e.agent && <span className="muted small">{e.agent}</span>}
      </div>
      <div className="what">
        <div className="headline">
          {showSubject && <Subject e={e} />}
          <span className="muted">{showSubject ? `· ${e.entity_type.replace('_', ' ')} ${e.action.replace('_', ' ')}` : verb(e, names)}</span>
          <span className="mono muted seq">#{e.seq}</span>
        </div>
        {e.action === 'deleted' || e.action === 'restored' ? null : (
          <dl className="changes">
            {changes.map((c) => (
              <ChangeRow key={c.field} c={c} e={e} names={names} people={people} />
            ))}
          </dl>
        )}
        {revert && canRevert(e) && (
          <RevertControl eventId={e.id} seq={e.seq} batch={false} projectId={e.project_id} names={names} people={people} />
        )}
      </div>
    </li>
  );
}

/** Events newest first, grouped by day; one batch's events stay together.
 * Each event has "Revert event N", and each batch "Revert batch". */
export function EventList({ events, names, showSubject, label, revert = true }: {
  events: LogEvent[];
  names: Names;
  showSubject: boolean;
  label: string;
  revert?: boolean;
}) {
  const { byId } = usePeople();
  const allNames = useMemo<Names>(
    () => ({ ...names, people: new Map([...names.people, ...[...byId.values()].map((p) => [p.id, p.name] as [string, string])]) }),
    [names, byId],
  );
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
                  <EventItem key={group[0].seq} e={group[0]} names={allNames} people={byId} showSubject={showSubject} revert={revert} />
                ) : (
                  <li key={group[0].seq} className="batch">
                    <div className="batch-head">
                      <span>
                        One change, {group.length} events in one batch
                        {group.some((g) => g.action === 'moved' || g.action === 'left_project') ? ' (a move between projects)' : ''}
                      </span>
                      {revert && group.some(canRevert) && (
                        <RevertControl eventId={group[0].id} seq={group[0].seq} batch projectId={group[0].project_id}
                          names={allNames} people={byId} strong />
                      )}
                    </div>
                    <ol className="events">
                      {group.map((e) => (
                        <EventItem key={e.seq} e={e} names={allNames} people={byId} showSubject={showSubject} revert={revert} />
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
