// The audit page's grouped view: one row per batch (a move with its
// subtasks, a push, a revert), with its field changes as "old → new"
// chips, expandable to every event in it; and a side panel for the chosen
// row with the full events, "Revert event N", "Revert batch" and the
// later-change warning (the same controls as History).
import { useEffect, useMemo, useRef, useState } from 'react';
import type { Change } from '../../api';
import { AiBadge } from '../ai';
import { EventList } from '../../components/EventList';
import { clock, dayHeading, fieldName, localDay, showValue, visibleChanges, type Names } from '../../format';
import { linkProps } from '../../router';
import type { AuditEvent, PersonRow } from './types';

const VIA: Record<string, string> = { app: 'app', web: 'web', api: 'API', mcp: 'MCP', cli: 'command line', system: 'system' };

const PEOPLE_FIELDS = new Set(['assignee_id', 'author_id', 'lead_id']);
const HIDDEN = new Set(['sort_key', 'deleted_at', 'project_id', 'task_id', 'author_id', 'number']);

/** Events grouped by batch, keeping the list's order (newest first). */
export function batchesOf(events: AuditEvent[]): AuditEvent[][] {
  const out: AuditEvent[][] = [];
  for (const e of events) {
    const last = out[out.length - 1];
    if (last && e.batch_id && last[0].batch_id === e.batch_id) last.push(e);
    else out.push([e]);
  }
  return out;
}

function value(c: Change, v: unknown, e: AuditEvent, names: Names, people: Map<string, PersonRow>): string {
  if (PEOPLE_FIELDS.has(c.field)) return v ? people.get(String(v))?.name ?? 'someone' : 'nobody';
  if (c.field === 'watchers' && Array.isArray(v)) return v.length ? v.map((id) => people.get(String(id))?.name ?? 'someone').join(', ') : 'nobody';
  if (c.field === 'body' && typeof v === 'string') return v.length > 40 ? `${v.slice(0, 40)}…` : v;
  const s = showValue(e.entity_type === 'project' && c.field === 'status' ? 'status_project' : c.field, v, names, e.project_id);
  if (s === null) return 'none';
  return s.length > 40 ? `${s.slice(0, 40)}…` : s;
}

function Chips({ e, names, people, max = 4 }: { e: AuditEvent; names: Names; people: Map<string, PersonRow>; max?: number }) {
  const action = e.action === 'commented' || e.action === 'imported' ? 'created' : e.action;
  const changes = visibleChanges(action, e.changes).filter((c) => !HIDDEN.has(c.field));
  if (e.action === 'deleted' || e.action === 'restored') return <span className="chip-change">{e.action}</span>;
  const shown = changes.slice(0, max);
  return (
    <>
      {shown.map((c) => (
        <span key={c.field} className="chip-change">
          <span className="chip-field">{fieldName(c.field)}</span>{' '}
          {action === 'created' ? (
            <span className="val new">{value(c, c.new, e, names, people)}</span>
          ) : (
            <>
              <span className="val">{value(c, c.old, e, names, people)}</span>
              <span aria-hidden="true"> → </span>
              <span className="sr">to</span>
              <span className="val new">{value(c, c.new, e, names, people)}</span>
            </>
          )}
        </span>
      ))}
      {changes.length > max && <span className="muted small">and {changes.length - max} more</span>}
    </>
  );
}

function subject(e: AuditEvent) {
  if ((e.entity_type === 'task' || e.entity_type === 'comment') && e.entity_key) {
    return (
      <a className="subject" {...linkProps(`/t/${e.entity_key}`)} onClick={(ev) => ev.stopPropagation()}>
        <span className="mono muted">{e.entity_key}</span> <span className="u">{e.entity_title}</span>
      </a>
    );
  }
  return <span className="subject">{e.entity_title ?? e.entity_type.replace('_', ' ')}</span>;
}

function BatchRow({ group, names, people, open, onOpen, chosen }: {
  group: AuditEvent[];
  names: Names;
  people: Map<string, PersonRow>;
  open: boolean;
  onOpen: () => void;
  chosen: boolean;
}) {
  const [expanded, setExpanded] = useState(false);
  const e = group[0];
  const entities = new Set(group.map((g) => g.entity_id)).size;
  const undone = group.some((g) => g.reverted_by_batch);
  const isRevert = group.some((g) => g.reverts_event_id);
  return (
    <li className={`event batch-row${chosen ? ' chosen' : ''}`} data-seq={e.seq} data-action={e.action} data-events={group.length}>
      <span className="mono muted time" title={new Date(e.at).toString()}>{clock(e.at)}</span>
      <div className="who">
        <span className="name">{e.actor_name ?? 'System'}</span>
        {e.agent ? <AiBadge agent={e.agent} /> : e.via === 'mcp' ? <span className="ai-badge" title="Made through MCP">AI</span> : null}
        <span className="via">via {VIA[e.via] ?? e.via}</span>
      </div>
      <div className="what">
        <div className="headline">
          {subject(e)}
          <span className="muted">· {e.entity_type.replace('_', ' ')} {e.action.replace('_', ' ')}</span>
          {entities > 1 && <span className="muted small">and {entities - 1} more</span>}
          {undone && <span className="tag tag-undone">Undone</span>}
          {isRevert && <span className="tag">Revert{e.reverts_seq ? ` of #${e.reverts_seq}` : ''}</span>}
          <span className="mono muted seq">#{e.seq}{group.length > 1 ? `–${group[group.length - 1].seq}` : ''}</span>
        </div>
        <div className="chips"><Chips e={e} names={names} people={people} /></div>
        {expanded && group.length > 1 && (
          <ul className="batch-rest">
            {group.slice(1).map((g) => (
              <li key={g.seq}>
                <span className="mono muted small">#{g.seq}</span> {subject(g)} <Chips e={g} names={names} people={people} max={3} />
              </li>
            ))}
          </ul>
        )}
        <div className="row batch-actions">
          {group.length > 1 && (
            <button type="button" className="link-btn small" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
              {expanded ? 'Hide' : 'Show'} the {group.length} events in this batch
            </button>
          )}
          <button type="button" className="btn small" aria-pressed={open} onClick={onOpen}>Details and revert</button>
        </div>
      </div>
    </li>
  );
}

/** The grouped list, by day. `chosen` is the first seq of the batch the
 *  side panel shows. */
export function GroupedList({ events, names, people, label, chosen, onChoose }: {
  events: AuditEvent[];
  names: Names;
  people: Map<string, PersonRow>;
  label: string;
  chosen: number | null;
  onChoose: (seq: number | null) => void;
}) {
  const groups = useMemo(() => batchesOf(events), [events]);
  const days: [string, AuditEvent[][]][] = [];
  for (const g of groups) {
    const d = localDay(g[0].at);
    const last = days[days.length - 1];
    if (last && last[0] === d) last[1].push(g);
    else days.push([d, [g]]);
  }
  return (
    <div className="event-days" aria-label={label} role="region">
      {days.map(([d, gs]) => {
        const h = dayHeading(d);
        return (
          <section key={d} className="day">
            <h3>{h.rel && <span>{h.rel}</span>} <span className="muted">{h.date}</span></h3>
            <ul className="events grouped">
              {gs.map((g) => (
                <BatchRow key={g[0].seq} group={g} names={names} people={people} chosen={chosen === g[0].seq}
                  open={chosen === g[0].seq} onOpen={() => onChoose(chosen === g[0].seq ? null : g[0].seq)} />
              ))}
            </ul>
          </section>
        );
      })}
    </div>
  );
}

/** The side panel for one batch: its events with the revert controls. */
export function DetailPanel({ events, seq, names, onClose }: {
  events: AuditEvent[];
  seq: number;
  names: Names;
  onClose: () => void;
}) {
  const group = useMemo(() => batchesOf(events).find((g) => g[0].seq === seq) ?? null, [events, seq]);
  const panel = useRef<HTMLElement>(null);
  useEffect(() => {
    panel.current?.focus({ preventScroll: true });
  }, [seq]);
  const close = () => {
    onClose();
    setTimeout(() => document.querySelector<HTMLElement>(`.batch-row[data-seq="${seq}"] .batch-actions .btn`)?.focus(), 0);
  };
  if (!group) return null;
  return (
    <aside ref={panel} tabIndex={-1} className="log-aside audit-detail panel" aria-label="Event details"
      onKeyDown={(e) => e.key === 'Escape' && close()}>
      <div className="log-head">
        <h2>{group.length > 1 ? `Batch of ${group.length} events` : `Event ${group[0].seq}`}</h2>
        <button type="button" className="btn small" onClick={close}>Close</button>
      </div>
      <p className="muted small">
        {new Date(group[0].at).toLocaleString()} · {group[0].actor_name ?? 'System'}
        {group[0].batch_id ? <> · batch <span className="mono">{group[0].batch_id.slice(0, 8)}</span></> : null}
      </p>
      <EventList events={group} names={names} showSubject label="Events in this batch" />
    </aside>
  );
}
