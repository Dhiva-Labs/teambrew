// The activity log, as the workspace audit page (plan, section 5) and as a
// project's Activity feed: every event, filtered by person, project, type,
// how it came in, field, AI and dates, with revert and export. Filters live
// in the URL.
import { useEffect, useRef, useState } from 'react';
import { api, type Project } from '../../api';
import { Icon } from '../../components/bits';
import { EventList } from '../../components/EventList';
import { useNames } from '../../names';
import { linkProps } from '../../router';
import { useStore } from '../../store';
import { DetailPanel, GroupedList } from './audit_rows';
import { AuditTimeline } from './audit_timeline';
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

const VIAS: [string, string][] = [
  ['app', 'App'],
  ['web', 'Web'],
  ['api', 'API'],
  ['mcp', 'MCP'],
  ['cli', 'Command line'],
  ['system', 'System'],
];

const FIELDS: [string, string][] = [
  ['title', 'Title'],
  ['status', 'Status'],
  ['priority', 'Priority'],
  ['assignee_id', 'Assignee'],
  ['watchers', 'Watchers'],
  ['planned_start', 'Planned start'],
  ['planned_end', 'Planned end'],
  ['deadline', 'Deadline'],
  ['completed_at', 'Finished'],
  ['progress', 'Progress'],
  ['estimate_hours', 'Estimate'],
  ['labels', 'Labels'],
  ['parent_id', 'Parent task'],
  ['description', 'Description'],
  ['project_id', 'Project'],
];

const KEYS = ['person', 'project', 'type', 'via', 'field', 'ai', 'undone', 'from', 'to'] as const;
type Filter = Record<(typeof KEYS)[number], string>;
const NONE = Object.fromEntries(KEYS.map((k) => [k, ''])) as Filter;

function readFilter(): Filter {
  const q = new URLSearchParams(location.search);
  return Object.fromEntries(KEYS.map((k) => [k, q.get(k) ?? ''])) as Filter;
}

function query(f: Filter, project: Project | undefined): string {
  const q = new URLSearchParams();
  for (const k of KEYS) if (f[k] && !(project && k === 'project')) q.set(k, f[k]);
  return q.toString();
}

/** The start of the local day `d` (YYYY-MM-DD), `add` days on, as an instant. */
function dayStart(d: string, add = 0): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(d);
  if (!m) return d;
  return new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]) + add).toISOString();
}

/** What the API is asked: the filters, plus the fixed project. The days are
 *  where the person is, as the list groups them, so From and To go as the
 *  instants that start the From day and the day after To. */
function apiQuery(f: Filter, project: Project | undefined): string {
  const q = new URLSearchParams();
  if (project) q.set('project', project.id);
  for (const k of KEYS) {
    if (!f[k] || (project && k === 'project')) continue;
    q.set(k, k === 'from' ? dayStart(f.from) : k === 'to' ? dayStart(f.to, 1) : f[k]);
  }
  return q.toString();
}

const DOWN = <path d="M12 4v12M6 11l6 6 6-6M4 20h16" />;
const PAGE = 100;
/** The most events the API sends at once. */
const MAX_PAGE = 500;

/** Events matching `q`, newest first: one page, or, with `keep`, every one
 *  down to the event with seq `keep`. */
async function loadDown(q: string, keep: number | null): Promise<AuditEvent[]> {
  const size = keep === null ? PAGE : MAX_PAGE;
  const out: AuditEvent[] = [];
  let before: number | null = null;
  for (;;) {
    const page: AuditEvent[] = await api.get<AuditEvent[]>(
      `/api/events?limit=${size}${before !== null ? `&before=${before}` : ''}${q ? `&${q}` : ''}`,
    );
    out.push(...page);
    const last: AuditEvent | undefined = page[page.length - 1];
    if (keep === null || page.length < size || !last || last.seq <= keep) break;
    before = last.seq;
  }
  return keep === null ? out : out.filter((e) => e.seq >= keep);
}

/** Saved filters: kept in this window's own storage, so they are this
 *  computer's, like the theme. */
const SAVED = 'crewline.audit.saved';
type Saved = { name: string; q: string };

function loadSaved(): Saved[] {
  try {
    const v = JSON.parse(localStorage.getItem(SAVED) ?? '[]');
    return Array.isArray(v) ? v.filter((x) => typeof x?.name === 'string' && typeof x?.q === 'string') : [];
  } catch {
    return [];
  }
}

function fromQuery(q: string): Filter {
  const p = new URLSearchParams(q);
  return Object.fromEntries(KEYS.map((k) => [k, p.get(k) ?? ''])) as Filter;
}

function SavedFilters({ qs, onApply }: { qs: string; onApply: (f: Filter) => void }) {
  const [saved, setSaved] = useState<Saved[]>(loadSaved);
  const [naming, setNaming] = useState(false);
  const [name, setName] = useState('');
  const keep = (list: Saved[]) => {
    setSaved(list);
    localStorage.setItem(SAVED, JSON.stringify(list));
  };
  const current = saved.find((s) => s.q === qs);
  return (
    <span className="audit-saved">
      {saved.length > 0 && (
        <label className="select">
          <span>Saved</span>
          <select aria-label="Saved filters" value={current?.name ?? ''} onChange={(e) => {
            const s = saved.find((x) => x.name === e.target.value);
            if (s) onApply(fromQuery(s.q));
          }}>
            <option value="">Choose a saved filter</option>
            {saved.map((s) => <option key={s.name} value={s.name}>{s.name}</option>)}
          </select>
        </label>
      )}
      {current && (
        <button type="button" className="link-btn small" onClick={() => keep(saved.filter((s) => s !== current))}>
          Forget "{current.name}"
        </button>
      )}
      {qs && !current && !naming && (
        <button type="button" className="link-btn small" onClick={() => setNaming(true)}>Save this filter</button>
      )}
      {naming && (
        <form className="audit-saved" onSubmit={(e) => {
          e.preventDefault();
          const n = name.trim();
          if (!n) return;
          keep([...saved.filter((s) => s.name !== n), { name: n, q: qs }]);
          setNaming(false);
          setName('');
        }}>
          <input aria-label="Name for this filter" placeholder="Name it" value={name} autoFocus onChange={(e) => setName(e.target.value)}
            onKeyDown={(e) => e.key === 'Escape' && setNaming(false)} />
          <button type="submit" className="btn small" disabled={!name.trim()}>Save</button>
          <button type="button" className="link-btn small" onClick={() => setNaming(false)}>Cancel</button>
        </form>
      )}
    </span>
  );
}

function Select({ label, value, onChange, all, options }: {
  label: string;
  value: string;
  onChange: (v: string) => void;
  all: string;
  options: [string, string][];
}) {
  return (
    <label className="select">
      <span>{label}</span>
      <select aria-label={`Filter by ${label.toLowerCase()}`} value={value} onChange={(e) => onChange(e.target.value)}>
        <option value="">{all}</option>
        {options.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
      </select>
    </label>
  );
}

/** The log with its filters. With `project`, only that project's events. */
export function EventLog({ project }: { project?: Project }) {
  const { version, projects, setError } = useStore();
  const { all: people } = usePeople();
  const names = useNames(project?.id ?? null);
  const [f, setF] = useState<Filter>(readFilter);
  const [events, setEvents] = useState<AuditEvent[] | null>(null);
  const [more, setMore] = useState(false);
  const [view, setView] = useState<'batches' | 'events'>(() => (localStorage.getItem('crewline.audit.view') === 'events' ? 'events' : 'batches'));
  const grouped = !project && view === 'batches';
  const [chosen, setChosen] = useState<number | null>(null);
  // What the list shows: for which query, and down to which event.
  const shown = useRef<{ q: string; oldest: number | null }>({ q: '', oldest: null });
  const qs = query(f, project);
  const api_qs = apiQuery(f, project);

  useEffect(() => setF(readFilter()), [project?.id]);
  useEffect(() => {
    const url = `${location.pathname}${qs ? `?${qs}` : ''}`;
    if (url !== `${location.pathname}${location.search}`) history.replaceState(null, '', url);
    let live = true;
    // New filters start at the newest page. The same filters after a change
    // anywhere (live updates come from every window and process) reload down
    // to the oldest event shown, so pages read with "Show older events" stay.
    const keep = shown.current.q === api_qs ? shown.current.oldest : null;
    loadDown(api_qs, keep)
      .then((list) => {
        if (!live) return;
        const floor = list.length ? list[list.length - 1].seq : Infinity;
        setEvents((cur) => (keep === null || !cur ? list : [...list, ...cur.filter((x) => x.seq < floor)]));
        if (keep === null) {
          setMore(list.length === PAGE);
          shown.current = { q: api_qs, oldest: list.length ? floor : null };
        }
      })
      .catch((e) => live && setError(String(e.message ?? e)));
    return () => {
      live = false;
    };
  }, [qs, api_qs, version, setError]);

  const older = async () => {
    if (!events?.length) return;
    const q = api_qs;
    const last = events[events.length - 1];
    let e: AuditEvent[];
    try {
      e = await api.get<AuditEvent[]>(`/api/events?limit=${PAGE}&before=${last.seq}${q ? `&${q}` : ''}`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      return;
    }
    if (shown.current.q !== q) return; // the filters changed meanwhile
    // A refresh may have landed meanwhile: add only what is older than the list.
    setEvents((cur) => {
      const floor = cur?.length ? cur[cur.length - 1].seq : Infinity;
      return [...(cur ?? []), ...e.filter((x) => x.seq < floor)];
    });
    if (e.length) shown.current.oldest = Math.min(shown.current.oldest ?? Infinity, e[e.length - 1].seq);
    setMore(e.length === PAGE);
  };

  const download = async (format: 'csv' | 'jsonl') => {
    let res: Response;
    try {
      res = await fetch(`/api/events/export?format=${format}${api_qs ? `&${api_qs}` : ''}`);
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
    a.download = `crewline-log${project ? `-${project.key}` : ''}.${format}`;
    document.body.append(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  };

  const set = (k: keyof Filter, v: string) => setF((x) => ({ ...x, [k]: v }));
  const list = events ?? [];
  const { byId } = usePeople();
  const chips: [keyof Filter, string][] = [];
  const nameOf = (opts: [string, string][], v: string) => opts.find((o) => o[0] === v)?.[1] ?? v;
  if (f.person) chips.push(['person', `Person: ${byId.get(f.person)?.name ?? 'someone'}`]);
  if (f.project && !project) chips.push(['project', `Project: ${projects.find((p) => p.id === f.project)?.key ?? f.project}`]);
  if (f.type) chips.push(['type', `Type: ${nameOf(TYPES, f.type)}`]);
  if (f.via) chips.push(['via', `Via: ${nameOf(VIAS, f.via)}`]);
  if (f.field) chips.push(['field', `Field: ${nameOf(FIELDS, f.field)}`]);
  if (f.ai) chips.push(['ai', 'Made by AI']);
  if (f.undone) chips.push(['undone', 'Undone']);
  if (f.from && f.from === f.to) chips.push(['from', `Day: ${f.from}`]);
  else {
    if (f.from) chips.push(['from', `From: ${f.from}`]);
    if (f.to) chips.push(['to', `To: ${f.to}`]);
  }
  const base = apiQuery({ ...f, from: '', to: '' }, project);
  const aside = (
        <aside className="log-aside" aria-label="About the activity log">
          <section className="panel about-undo" aria-labelledby="h-undo">
            <h2 id="h-undo">How undo works</h2>
            <ul>
              <li><strong>Revert event N</strong> undoes one event. <strong>Revert batch</strong> undoes every event in its batch, such as a move with its subtasks or a dependency push.</li>
              <li>Reverting writes new events. Nothing is erased.</li>
              <li>Revert checks that the values are still the ones the event set, and warns you if someone changed them since.</li>
              <li>Sign-in and access changes are logged but can't be reverted.</li>
            </ul>
          </section>
          <section className="panel about-undo" aria-labelledby="h-about-log">
            <h2 id="h-about-log">About this log</h2>
            <ul>
              <li>
                Every change{project ? ` to ${project.key}` : ''} is here: who made it, what changed from what, when, and how
                (the app, the web, the API, MCP, admin commands or the system).
              </li>
              <li>Changes made by an AI carry the <span className="ai-badge">AI</span> badge and the name of the token it used.</li>
              <li>Events are kept forever. Export saves them as CSV or JSON lines.</li>
            </ul>
            {project && <a {...linkProps('/audit')} className="btn small">Workspace audit page</a>}
          </section>
        </aside>
  );
  const ai = list.filter((e) => e.agent || e.via === 'mcp').length;

  const setView2 = (v: 'batches' | 'events') => {
    setView(v);
    setChosen(null);
    localStorage.setItem('crewline.audit.view', v);
  };
  const shownChosen = grouped && chosen !== null && list.some((e) => e.seq === chosen) ? chosen : null;

  return (
    <>
      <div role="group" aria-label="Filter the log" className="toolbar audit-filters">
        <Select label="Person" value={f.person} onChange={(v) => set('person', v)} all="Everyone"
          options={people.map((p) => [p.id, p.name])} />
        {!project && (
          <Select label="Project" value={f.project} onChange={(v) => set('project', v)} all="Every project"
            options={projects.map((p) => [p.id, `${p.key} ${p.name}`])} />
        )}
        <Select label="Type" value={f.type} onChange={(v) => set('type', v)} all="Anything" options={TYPES} />
        <Select label="Via" value={f.via} onChange={(v) => set('via', v)} all="Any" options={VIAS} />
        <Select label="Field" value={f.field} onChange={(v) => set('field', v)} all="Any field" options={FIELDS} />
        <label className="check boxed">
          <input type="checkbox" checked={f.ai === '1'} onChange={(e) => set('ai', e.target.checked ? '1' : '')} />
          Made by AI
        </label>
        <label className="check boxed" title="Changes that were reverted, and the reverts">
          <input type="checkbox" checked={f.undone === '1'} onChange={(e) => set('undone', e.target.checked ? '1' : '')} />
          Undone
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
          <button type="button" className="link-btn" onClick={() => setF(NONE)}>
            Clear filters
          </button>
        )}
        <span className="push inline">
          <button type="button" className="btn small" onClick={() => download('csv')}><Icon d={DOWN} size={15} />Export CSV</button>
          <button type="button" className="btn small" onClick={() => download('jsonl')}><Icon d={DOWN} size={15} />Export JSON lines</button>
        </span>
      </div>
      {(chips.length > 0 || !project) && (
        <div className="audit-chips" role="group" aria-label="Active filters">
          {chips.map(([k, text]) => (
            <span key={k} className="filter-chip">
              {text}
              <button type="button" aria-label={`Remove filter ${text}`} onClick={() => setF((x) => ({ ...x, [k]: '', ...(k === 'from' && x.from === x.to ? { to: '' } : {}) }))}>×</button>
            </span>
          ))}
          {!project && <SavedFilters qs={qs} onApply={setF} />}
        </div>
      )}
      {!project && (
        <AuditTimeline base={base} from={f.from} to={f.to} onDay={(d) => setF((x) => ({ ...x, from: d ?? '', to: d ?? '' }))} />
      )}
      <div className="audit-columns">
        <div className="grow log-col">
          <div className="panel">
            <div className="log-head">
              <h2>Every change, newest first</h2>
              {events && (
                <span className="muted small">
                  {list.length}{more ? '+' : ''} event{list.length === 1 ? '' : 's'}
                  {ai ? ` · ${ai} made by AI` : ''}
                </span>
              )}
              {!project && (
                <div role="radiogroup" aria-label="Show the log" className="seg push">
                  {([['batches', 'By batch'], ['events', 'Every event']] as const).map(([v, l]) => (
                    <button key={v} type="button" role="radio" aria-checked={view === v} className={view === v ? 'on' : ''} onClick={() => setView2(v)}>{l}</button>
                  ))}
                </div>
              )}
            </div>
            {events && list.length === 0 ? (
              <p className="muted pad">{qs ? 'No events match these filters.' : 'Nothing in the log yet.'}</p>
            ) : grouped ? (
              <GroupedList events={list} names={names} people={byId} label="Audit log" chosen={shownChosen} onChoose={setChosen} />
            ) : (
              <EventList events={list} names={names} showSubject label={project ? `${project.name} activity` : 'Audit log'} />
            )}
          </div>
          {more && (
            <button type="button" className="btn older" onClick={older}>Show older events</button>
          )}
        </div>
        {shownChosen !== null ? <DetailPanel events={list} seq={shownChosen} names={names} onClose={() => setChosen(null)} /> : aside}
      </div>
    </>
  );
}

export function AuditPage() {
  return (
    <div className="view audit-view">
      <header className="page-header">
        <h1>Audit</h1>
        <p className="muted small">
          Every change in the workspace, newest first, from the activity log. Reverting writes new events; nothing is
          ever erased.
        </p>
      </header>
      <EventLog />
    </div>
  );
}
