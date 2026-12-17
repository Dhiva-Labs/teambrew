// The workspace audit page (plan, section 5): every event, filtered by
// person, project, type, AI and dates, with revert and export.
import { useEffect, useState } from 'react';
import { api } from '../../api';
import { Icon } from '../../components/bits';
import { EventList } from '../../components/EventList';
import { useNames } from '../../names';
import { useStore } from '../../store';
import { usePeople } from './people';
import type { AuditEvent } from './types';

const TYPES: [string, string][] = [
  ['task', 'Tasks'],
  ['project', 'Projects'],
  ['comment', 'Comments'],
  ['label', 'Labels'],
  ['user', 'People'],
  ['user_access', 'Access'],
  ['membership', 'Memberships'],
  ['dependency', 'Dependencies'],
  ['workspace', 'Workspace'],
];

const KEYS = ['person', 'project', 'type', 'ai', 'from', 'to'] as const;
type Filter = Record<(typeof KEYS)[number], string>;

function readFilter(): Filter {
  const q = new URLSearchParams(location.search);
  return Object.fromEntries(KEYS.map((k) => [k, q.get(k) ?? ''])) as Filter;
}

function query(f: Filter): string {
  const q = new URLSearchParams();
  for (const k of KEYS) if (f[k]) q.set(k, f[k]);
  return q.toString();
}

const DOWN = <path d="M12 4v12M6 11l6 6 6-6M4 20h16" />;

export function AuditPage() {
  const { version, projects, setError } = useStore();
  const { all: people } = usePeople();
  const names = useNames(null);
  const [f, setF] = useState<Filter>(readFilter);
  const [events, setEvents] = useState<AuditEvent[]>([]);
  const [more, setMore] = useState(false);
  const qs = query(f);

  useEffect(() => {
    history.replaceState(null, '', `/audit${qs ? `?${qs}` : ''}`);
    let live = true;
    api.get<AuditEvent[]>(`/api/events?limit=100${qs ? `&${qs}` : ''}`).then((e) => {
      if (live) {
        setEvents(e);
        setMore(e.length === 100);
      }
    });
    return () => {
      live = false;
    };
  }, [qs, version]);

  const older = async () => {
    const last = events[events.length - 1];
    const e = await api.get<AuditEvent[]>(`/api/events?limit=100&before=${last.seq}${qs ? `&${qs}` : ''}`);
    setEvents([...events, ...e]);
    setMore(e.length === 100);
  };

  const download = async (format: 'csv' | 'jsonl') => {
    let res: Response;
    try {
      res = await fetch(`/api/events/export?format=${format}${qs ? `&${qs}` : ''}`);
    } catch (e) {
      setError(`The export failed: ${e instanceof Error ? e.message : String(e)}`);
      return;
    }
    if (!res.ok) {
      // Never save an error body as if it were the log.
      const body = await res.json().catch(() => null);
      setError(`The export failed: ${(body && body.error) || `request failed (${res.status})`}`);
      return;
    }
    setError(null);
    const blob = await res.blob();
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `crewline-log.${format}`;
    document.body.append(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  };

  const set = (k: keyof Filter, v: string) => setF((x) => ({ ...x, [k]: v }));

  return (
    <div className="view audit-view">
      <header className="page-header">
        <h1>Audit</h1>
        <p className="muted small">
          Every change in the workspace, newest first, from the activity log. Reverting writes new events; nothing is
          ever erased.
        </p>
      </header>
      <div role="group" aria-label="Filter the log" className="toolbar audit-filters">
        <label className="select">
          <span>Person</span>
          <select aria-label="Filter by person" value={f.person} onChange={(e) => set('person', e.target.value)}>
            <option value="">Everyone</option>
            {people.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
          </select>
        </label>
        <label className="select">
          <span>Project</span>
          <select aria-label="Filter by project" value={f.project} onChange={(e) => set('project', e.target.value)}>
            <option value="">Every project</option>
            {projects.map((p) => <option key={p.id} value={p.id}>{p.key} {p.name}</option>)}
          </select>
        </label>
        <label className="select">
          <span>Type</span>
          <select aria-label="Filter by type" value={f.type} onChange={(e) => set('type', e.target.value)}>
            <option value="">Anything</option>
            {TYPES.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
          </select>
        </label>
        <label className="check boxed">
          <input type="checkbox" checked={f.ai === '1'} onChange={(e) => set('ai', e.target.checked ? '1' : '')} />
          Made by AI
        </label>
        <label className="select">
          <span>From</span>
          <input type="date" aria-label="From date" value={f.from} onChange={(e) => set('from', e.target.value)} />
        </label>
        <label className="select">
          <span>To</span>
          <input type="date" aria-label="To date" value={f.to} onChange={(e) => set('to', e.target.value)} />
        </label>
        {qs && (
          <button type="button" className="link-btn" onClick={() => setF(Object.fromEntries(KEYS.map((k) => [k, ''])) as Filter)}>
            Clear filters
          </button>
        )}
        <span className="push inline">
          <button type="button" className="btn small" onClick={() => download('csv')}><Icon d={DOWN} size={15} />Export CSV</button>
          <button type="button" className="btn small" onClick={() => download('jsonl')}><Icon d={DOWN} size={15} />Export JSON lines</button>
        </span>
      </div>
      <div className="audit-columns">
        <div className="panel grow">
          {events.length === 0 ? (
            <p className="muted pad">{qs ? 'No events match these filters.' : 'Nothing in the log yet.'}</p>
          ) : (
            <EventList events={events} names={names} showSubject label="Audit log" />
          )}
        </div>
        <aside className="panel about-undo" aria-labelledby="h-undo">
          <h2 id="h-undo">How undo works</h2>
          <ul>
            <li><strong>Revert event N</strong> undoes one event. <strong>Revert batch</strong> undoes every event in its batch, such as a move with its subtasks.</li>
            <li>Reverting writes new events. Nothing is erased.</li>
            <li>Revert checks that the values are still the ones the event set, and warns you if someone changed them since.</li>
            <li>Sign-in and access changes are logged but can't be reverted.</li>
          </ul>
        </aside>
      </div>
      {more && (
        <button type="button" className="btn" onClick={older}>Show older events</button>
      )}
    </div>
  );
}
