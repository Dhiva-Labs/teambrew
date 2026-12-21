// People and My Work.
import { useState } from 'react';
import { api, type Task } from '../../api';
import { Avatar, StatusChip, Swatch } from '../../components/bits';
import { shortDate } from '../../format';
import { linkProps } from '../../router';
import { useAct, useFetch, useStore } from '../../store';
import { PermissionsPanel } from './permissions';
import type { PersonRow } from './types';
import { CanSee, VisibilityEditor, hasVisibility, suggestedScope, useSetsVisibility } from './visibility';

/** Suggestions for a job title; any text is fine. */
export const JOB_TITLES = ['Developer', 'Designer', 'QA', 'Product manager', 'Engineering manager', 'Lead', 'Analyst', 'Support'];

const COLOURS = ['#E8D9C4', '#CFE0D8', '#DCD3EC', '#F1D4C2', '#CBDDF0', '#FBE3CF', '#D7EBDD', '#E4E1F7'];

function ColourPicker({ value, onChange, name }: { value: string; onChange: (c: string) => void; name: string }) {
  return (
    <fieldset className="field colours">
      <legend>Colour</legend>
      {COLOURS.map((c) => (
        <label key={c} className="colour-option" title={c}>
          <input type="radio" name={name} value={c} checked={value === c} onChange={() => onChange(c)} />
          <Avatar name="" colour={c} size={24} />
          <span className="sr">{c}</span>
        </label>
      ))}
    </fieldset>
  );
}

function PersonForm({ person, people, onDone }: {
  person?: PersonRow;
  people: PersonRow[];
  /** Called with the manager they now report to, when that changed. */
  onDone: (newManager?: string) => void;
}) {
  const act = useAct();
  const { app } = useStore();
  const [name, setName] = useState(person?.name ?? '');
  const [email, setEmail] = useState(person?.email ?? '');
  const [colour, setColour] = useState(person?.colour ?? COLOURS[1]);
  const [jobTitle, setJobTitle] = useState(person?.job_title ?? '');
  const [team, setTeam] = useState(person?.team ?? '');
  const [manager, setManager] = useState(person?.manager_id ?? '');
  const idp = person ? `p-${person.id}` : 'new-person';
  // Someone who signs in edits their own name, email and colour; an owner
  // or admin still places them in the team.
  const placementOnly = !!person && person.id !== app?.me?.id && (person.can_sign_in || person.role === 'owner');
  const teams = [...new Set(people.map((p) => p.team).filter((t): t is string => !!t))].sort();
  const managers = people.filter((p) => !p.deleted_at && !p.disabled && p.id !== person?.id);
  return (
    <form className="panel form person-form" aria-label={person ? `Edit ${person.name}` : 'Add a person'}
      onSubmit={async (e) => {
        e.preventDefault();
        const placement = { job_title: jobTitle || null, team: team || null, manager_id: manager || null };
        const body = placementOnly ? placement : { name, email, colour, ...placement };
        const ok = await act(() => (person ? api.patch(`/api/people/${person.id}`, body) : api.post('/api/people', body)));
        if (ok) onDone(manager && manager !== (person?.manager_id ?? '') ? manager : undefined);
      }}>
      {!placementOnly && (
        <div className="grid">
          <label className="field">
            <span>Name</span>
            <input id={`${idp}-name`} value={name} onChange={(e) => setName(e.target.value)} maxLength={80} required autoFocus />
          </label>
          <label className="field">
            <span>Email (optional)</span>
            <input id={`${idp}-email`} type="email" value={email} onChange={(e) => setEmail(e.target.value)} maxLength={254} />
          </label>
        </div>
      )}
      {placementOnly && (
        <p className="muted small">{person?.name} signs in, so they change their own name and email. You can still say where they sit in the team.</p>
      )}
      <div className="grid three">
        <label className="field">
          <span>Job title</span>
          <input id={`${idp}-title`} list="job-titles" value={jobTitle} onChange={(e) => setJobTitle(e.target.value)} maxLength={80}
            placeholder="For example Developer" />
        </label>
        <label className="field">
          <span>Team or department</span>
          <input id={`${idp}-team`} list="team-names" value={team} onChange={(e) => setTeam(e.target.value)} maxLength={80}
            placeholder="For example Web" />
        </label>
        <label className="field">
          <span>Reports to</span>
          <select id={`${idp}-manager`} value={manager} onChange={(e) => setManager(e.target.value)}>
            <option value="">Nobody</option>
            {managers.map((p) => <option key={p.id} value={p.id}>{p.name}{p.job_title ? ` (${p.job_title})` : ''}</option>)}
          </select>
        </label>
      </div>
      <datalist id="job-titles">{JOB_TITLES.map((t) => <option key={t} value={t} />)}</datalist>
      <datalist id="team-names">{teams.map((t) => <option key={t} value={t} />)}</datalist>
      {!placementOnly && <ColourPicker value={colour} onChange={setColour} name={`${idp}-colour`} />}
      <div className="row end">
        <button type="button" className="btn" onClick={() => onDone()}>Cancel</button>
        <button type="submit" className="btn primary">{person ? 'Save' : 'Add person'}</button>
      </div>
    </form>
  );
}

const ROLE: Record<string, string> = { owner: 'Owner', admin: 'Admin', member: 'Member', guest: 'Guest' };

export function PeoplePage() {
  const { app } = useStore();
  const [showRemoved, setShowRemoved] = useState(false);
  const { data } = useFetch<PersonRow[]>(`/api/people${showRemoved ? '?deleted=1' : ''}`);
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const [teamFilter, setTeamFilter] = useState('');
  // Whose "What they can see" is open, and whether they were just made a manager.
  const [seeing, setSeeing] = useState<{ id: string; madeManager: boolean } | null>(null);
  const setsVisibility = useSetsVisibility();
  const act = useAct();
  const doneEditing = (newManager?: string) => {
    setEditing(null);
    setAdding(false);
    // Someone now has a report: an owner or admin chooses what they can see.
    const m = newManager ? everyone.find((p) => p.id === newManager) : undefined;
    if (setsVisibility && m && hasVisibility(m) && !m.visibility) setSeeing({ id: m.id, madeManager: true });
  };
  const everyone = data ?? [];
  const people = teamFilter ? everyone.filter((p) => (p.team ?? '') === (teamFilter === '-' ? '' : teamFilter)) : everyone;
  const byId = new Map(everyone.map((p) => [p.id, p]));
  const teams = [...new Set(everyone.map((p) => p.team).filter((t): t is string => !!t))].sort();
  return (
    <div className="view people-view">
      <header className="page-header row">
        <div>
          <h1>People</h1>
          <p className="muted small">
            Everyone you can assign tasks to in {app?.workspace?.name}. People added here have no sign-in; on a team
            server they can claim their row through an invite, and their tasks stay theirs.
          </p>
        </div>
        <button type="button" className="btn primary push" onClick={() => setAdding(true)} disabled={adding}>Add person</button>
      </header>
      {adding && <PersonForm people={everyone} onDone={doneEditing} />}
      <div className="toolbar">
        <label className="check">
          <input type="checkbox" checked={showRemoved} onChange={(e) => setShowRemoved(e.target.checked)} />
          Show removed people
        </label>
        {teams.length > 0 && (
          <label className="inline small">
            <span>Team</span>
            <select value={teamFilter} onChange={(e) => setTeamFilter(e.target.value)} aria-label="Show one team">
              <option value="">Every team</option>
              {teams.map((t) => <option key={t} value={t}>{t}</option>)}
              <option value="-">No team</option>
            </select>
          </label>
        )}
        <span className="push muted small">{people.filter((p) => !p.deleted_at).length} people</span>
      </div>
      <ul className="panel plain-list people-list" aria-label="People">
        {people.map((p) =>
          editing === p.id ? (
            <li key={p.id}><PersonForm person={p} people={everyone} onDone={doneEditing} /></li>
          ) : (
            <li key={p.id} className={p.deleted_at ? 'removed' : undefined}>
              <Avatar name={p.name} colour={p.colour} size={32} />
              <div className="grow">
                <div className="person-name">
                  {p.name}
                  {p.id === app?.me?.id && <span className="muted small"> (you)</span>}
                  {p.deleted_at && <span className="pill deleted-pill">Removed</span>}
                </div>
                {(p.job_title || p.team || p.manager_id) && (
                  <div className="person-place small">
                    {p.job_title && <span className="pill role-pill">{p.job_title}</span>}
                    {p.team && <span className="muted">{p.team}</span>}
                    {p.manager_id && <span className="muted">Reports to {byId.get(p.manager_id)?.name ?? 'someone removed'}</span>}
                    {!!p.reports && <span className="muted">{p.reports} report{p.reports === 1 ? '' : 's'}</span>}
                  </div>
                )}
                <div className="muted small">
                  {p.email ?? 'No email'} · {ROLE[p.role] ?? p.role} ·{' '}
                  {p.can_sign_in ? 'Can sign in' : p.role === 'owner' ? 'Opens this workspace on this computer' : 'No sign-in'}
                </div>
                {!p.deleted_at && ((p.leads ?? 0) > 0 || (p.reports ?? 0) > 0 || p.visibility || p.role !== 'member') && (
                  <div className="small"><CanSee person={p} /></div>
                )}
                {seeing?.id === p.id && (
                  <>
                    {seeing.madeManager && (
                      <p className="small">{p.name} now has people reporting to them. Choose what they can see.</p>
                    )}
                    <VisibilityEditor person={p} suggest={seeing.madeManager ? suggestedScope({ ...p, reports: Math.max(p.reports ?? 0, 1) }) : undefined}
                      onDone={() => setSeeing(null)} />
                  </>
                )}
              </div>
              <span className="small muted">
                {p.open_tasks} open task{p.open_tasks === 1 ? '' : 's'}
              </span>
              {p.deleted_at ? (
                <button type="button" className="btn small" onClick={() => act(() => api.post(`/api/people/${p.id}/restore`))}>
                  Bring back {p.name}
                </button>
              ) : (
                <>
                  <button type="button" className="btn small" onClick={() => setEditing(p.id)}>Edit {p.name}</button>
                  {setsVisibility && hasVisibility(p) && seeing?.id !== p.id && (
                    <button type="button" className="btn small" onClick={() => setSeeing({ id: p.id, madeManager: false })}>
                      What {p.name} can see
                    </button>
                  )}
                  {p.role !== 'owner' && p.id !== app?.me?.id && (
                    <button type="button" className="btn small danger" onClick={() => act(() => api.del(`/api/people/${p.id}`))}>
                      Remove {p.name}
                    </button>
                  )}
                </>
              )}
            </li>
          ),
        )}
        {data && people.length === 0 && <li className="muted">Nobody here yet.</li>}
      </ul>
      <p className="note">
        Removing someone keeps their tasks assigned to them and every change they made in the log; bring them back at
        any time. Give people a job title, a team and a manager to see who handles what; a manager follows their
        reports on <a {...linkProps('/my-team')}>My team</a>. Who leads, edits or only views a project is set in that
        project's Settings, under Members.
      </p>
      <PermissionsPanel />
    </div>
  );
}

// ---- My Work

function iso(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

/** Today's date in the workspace's IANA timezone, constructed as a local Date at noon. */
function workspaceToday(tz?: string | null): Date {
  if (tz) {
    try {
      const parts = new Intl.DateTimeFormat('en-CA', {
        timeZone: tz,
        year: 'numeric',
        month: '2-digit',
        day: '2-digit',
      }).formatToParts(new Date());
      const y = Number(parts.find((p) => p.type === 'year')?.value);
      const m = Number(parts.find((p) => p.type === 'month')?.value);
      const d = Number(parts.find((p) => p.type === 'day')?.value);
      if (y && m && d) return new Date(y, m - 1, d, 12, 0, 0);
    } catch {
      // Fall back to local clock if timezone is invalid.
    }
  }
  return new Date();
}

export function dueOf(t: Task): string | null {
  return t.deadline ?? t.planned_end ?? null;
}

type Group = { id: string; title: string; caption: string; empty: string; tasks: Task[] };

/** Overdue, today, the rest of this week (to Sunday), later, no date. */
export function groupMyWork(tasks: Task[], now = new Date()): Group[] {
  const today = iso(now);
  const sunday = new Date(now);
  sunday.setDate(now.getDate() + ((7 - now.getDay()) % 7));
  const endOfWeek = iso(sunday);
  const fmt = (d: Date) => d.toLocaleDateString('en-GB', { weekday: 'short', day: 'numeric', month: 'short' });
  const tomorrow = new Date(now);
  tomorrow.setDate(now.getDate() + 1);
  const groups: Group[] = [
    { id: 'overdue', title: 'Overdue', caption: '', empty: 'Nothing overdue.', tasks: [] },
    { id: 'today', title: 'Today', caption: now.toLocaleDateString('en-GB', { weekday: 'long', day: 'numeric', month: 'short' }), empty: 'Nothing due today.', tasks: [] },
    {
      id: 'week',
      title: 'This week',
      caption: endOfWeek > today ? `${fmt(tomorrow)} to ${fmt(sunday)}` : '',
      empty: 'Nothing due in the rest of this week.',
      tasks: [],
    },
    { id: 'later', title: 'Later', caption: '', empty: 'Nothing later.', tasks: [] },
    { id: 'none', title: 'No date', caption: 'No deadline or planned end', empty: 'Every task has a date.', tasks: [] },
  ];
  for (const t of tasks) {
    const due = dueOf(t);
    const g = !due ? 4 : due < today ? 0 : due === today ? 1 : due <= endOfWeek ? 2 : 3;
    groups[g].tasks.push(t);
  }
  return groups;
}

function daysBetween(a: string, b: string): number {
  const [y1, m1, d1] = a.split('-').map(Number);
  const [y2, m2, d2] = b.split('-').map(Number);
  return Math.round((Date.UTC(y2, m2 - 1, d2) - Date.UTC(y1, m1 - 1, d1)) / 86_400_000);
}

export function MyWorkPage() {
  const { app, projects } = useStore();
  const { data: tasks } = useFetch<Task[]>('/api/team/my-work');
  const { data: google } = useFetch<{ link?: { last_error?: string | null } | null }>('/api/calendar/google');
  const list = tasks ?? [];
  const wsNow = workspaceToday(app?.workspace?.timezone);
  const groups = groupMyWork(list, wsNow);
  const today = iso(wsNow);
  const overdue = groups[0].tasks.length;
  const byId = new Map(projects.map((p) => [p.id, p]));
  const googleErr = google?.link?.last_error ?? null;
  const reconnectGoogle = Boolean(googleErr && /reconnect google/i.test(googleErr));
  return (
    <div className="view my-work">
      <header className="page-header">
        <h1>My Work</h1>
        <p className="muted small">
          Your open tasks across every project in {app?.workspace?.name} · {list.length} open, {overdue} overdue. A
          task's date is its deadline, or else its planned end.
        </p>
      </header>
      {reconnectGoogle && (
        <div className="banner warn" role="status">
          <span className="grow">{googleErr}</span>
          <a {...linkProps('/settings/connections')} className="btn small">
            Reconnect Google
          </a>
        </div>
      )}
      {tasks && list.length === 0 && (
        <p className="panel pad muted">
          Nothing is assigned to you. Pick an assignee on a task, or in the List, to see it here.
        </p>
      )}
      {list.length > 0 &&
        groups.map((g) => (
          <section key={g.id} className="mw-group" aria-labelledby={`g-${g.id}`}>
            <div className="mw-head">
              <h2 id={`g-${g.id}`}>{g.title}</h2>
              <span className="count-pill">{g.tasks.length}</span>
              {g.caption && <span className="muted small">{g.caption}</span>}
            </div>
            {g.tasks.length === 0 ? (
              <p className="mw-empty">{g.empty}</p>
            ) : (
              <div className="table-wrap">
                <table className="tasks mw-table" aria-labelledby={`g-${g.id}`}>
                  <thead>
                    <tr>
                      <th scope="col" style={{ width: '46%' }}>Task</th>
                      <th scope="col" style={{ width: '20%' }}>Project</th>
                      <th scope="col" style={{ width: '20%' }}>Dates</th>
                      <th scope="col" style={{ width: '14%' }}>Status</th>
                    </tr>
                  </thead>
                  <tbody>
                    {g.tasks.map((t) => {
                      const p = byId.get(t.project_id);
                      const due = dueOf(t);
                      return (
                        <tr key={t.id}>
                          <th scope="row">
                            <span className="task-cell">
                              {p && <Swatch colour={p.colour} />}
                              <span className="mono muted small">{t.key}</span>
                              <a {...linkProps(`/t/${t.key}`)} className="task-link">{t.title}</a>
                            </span>
                          </th>
                          <td className="muted">{p?.name}</td>
                          <td>
                            <span className="mw-dates">
                              {t.deadline && (
                                <span className="deadline"><span aria-hidden="true" className="deadline-mark" />Deadline <span className="mono">{shortDate(t.deadline)}</span></span>
                              )}
                              {!t.deadline && t.planned_end && <span>Planned end <span className="mono">{shortDate(t.planned_end)}</span></span>}
                              {due && due < today && <span className="ap ap-late">{daysBetween(due, today)} day{daysBetween(due, today) === 1 ? '' : 's'} overdue</span>}
                              {!due && <span className="muted">No date</span>}
                            </span>
                          </td>
                          <td>{p && <StatusChip status={t.status} statuses={p.statuses} />}</td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </section>
        ))}
    </div>
  );
}
