// "My team": the page a lead or manager runs their team from. Who they
// follow and how loaded each person is this week, the follow-ups on
// deadlines (blocked first, then late, then due soon) with a Nudge, the
// requests waiting for them, and the team calendar.
import { useState } from 'react';
import { api } from '../../api';
import { Avatar } from '../../components/bits';
import { shortDate } from '../../format';
import { linkProps } from '../../router';
import { useAct, useFetch, useStore } from '../../store';
import { TeamCalendar } from './teamcal';
import { relativeTime } from './time';
import type { FollowUp, MyTeam, Requests, TeamPerson } from './types';

function LoadBar({ p }: { p: TeamPerson }) {
  const cap = p.capacity_hours || 40;
  const pct = Math.min(100, Math.round((p.week_hours / cap) * 100));
  const over = p.week_hours > cap;
  return (
    <div className="load" title={`${p.week_hours} of ${cap} hours planned this week`}>
      <div className="load-track" role="meter" aria-valuemin={0} aria-valuemax={cap} aria-valuenow={p.week_hours}
        aria-label={`${p.name}: ${p.week_hours} of ${cap} hours this week`}>
        <span className={over ? 'load-fill over' : 'load-fill'} style={{ width: `${pct}%` }} />
      </div>
      <span className={`small ${over ? 'late-text' : 'muted'}`}>{p.week_hours} / {cap} h</span>
    </div>
  );
}

function PersonCard({ p }: { p: TeamPerson }) {
  return (
    <li className="team-card">
      <div className="row">
        <Avatar name={p.name} colour={p.colour} size={32} />
        <div className="grow">
          <div className="person-name">{p.name}{p.direct && <span className="pill role-pill">Reports to you</span>}</div>
          <div className="muted small">{[p.job_title, p.team].filter(Boolean).join(' · ') || 'No job title yet'}</div>
        </div>
      </div>
      <dl className="team-stats">
        <div><dt>Open</dt><dd>{p.open}</dd></div>
        <div className={p.overdue ? 'late-text' : undefined}><dt>Overdue</dt><dd>{p.overdue}</dd></div>
        <div><dt>Due in 7 days</dt><dd>{p.due_soon}</dd></div>
        <div className={p.blocked ? 'late-text' : undefined}><dt>Blocked</dt><dd>{p.blocked}</dd></div>
      </dl>
      <LoadBar p={p} />
    </li>
  );
}

const GROUP: Record<FollowUp['group'], string> = { blocked: 'Blocked', overdue: 'Overdue', due_soon: 'Due soon' };

export function FollowUpsPanel() {
  const { data } = useFetch<FollowUp[]>('/api/team/follow-ups?days=7');
  const act = useAct();
  const [nudged, setNudged] = useState<Set<string>>(new Set());
  const rows = data ?? [];
  return (
    <section className="panel pad follow-ups" aria-labelledby="h-follow">
      <div className="row">
        <h2 id="h-follow">Due soon and overdue</h2>
        <span className="count-pill">{rows.length}</span>
        <span className="muted small push">Blocked first, then the latest. A nudge notifies the person and is logged.</span>
      </div>
      {data && rows.length === 0 && <p className="muted">Nothing blocked, late or due in the next 7 days. Nice.</p>}
      {rows.length > 0 && (
        <div className="table-wrap">
          <table className="tasks follow-table">
            <caption className="sr">Tasks to follow up</caption>
            <thead>
              <tr>
                <th scope="col">Task</th>
                <th scope="col">Who</th>
                <th scope="col">Due</th>
                <th scope="col">State</th>
                <th scope="col"><span className="sr">Nudge</span></th>
              </tr>
            </thead>
            <tbody>
              {rows.map((f) => (
                <tr key={f.task_id} className={`fu-${f.group}`}>
                  <th scope="row">
                    <span className="task-cell">
                      <span className="mono muted small">{f.key}</span>
                      <a {...linkProps(`/t/${f.key}`)} className="task-link">{f.title}</a>
                    </span>
                  </th>
                  <td>{f.assignee_name ?? <span className="muted">Nobody</span>}</td>
                  <td>
                    {f.due ? <span className="mono">{shortDate(f.due)}</span> : <span className="muted">No date</span>}
                    {f.days_late > 0 && <span className="ap ap-late">{f.days_late} day{f.days_late === 1 ? '' : 's'} late</span>}
                    {f.days_late <= 0 && f.due && <span className="muted small"> {f.days_late === 0 ? 'today' : `in ${-f.days_late} day${f.days_late === -1 ? '' : 's'}`}</span>}
                  </td>
                  <td>
                    <span className={`pill fu-pill-${f.group}`}>{GROUP[f.group]}</span>
                    {f.blocked_reason && <span className="small block">{f.blocked_reason}</span>}
                    {f.last_nudged_at && (
                      <span className="muted small block">Nudged {relativeTime(f.last_nudged_at)}{f.last_nudged_by ? ` by ${f.last_nudged_by}` : ''}</span>
                    )}
                  </td>
                  <td>
                    {f.assignee_id && (
                      <button type="button" className="btn small" disabled={nudged.has(f.task_id)}
                        aria-label={`Nudge ${f.assignee_name ?? 'them'} about ${f.key}`}
                        onClick={async () => {
                          const r = await act(() => api.post(`/api/team/tasks/${f.task_id}/nudge`, {}));
                          if (r) setNudged(new Set([...nudged, f.task_id]));
                        }}>
                        {nudged.has(f.task_id) ? 'Nudged' : 'Nudge'}
                      </button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}

export function RequestsPanel() {
  const { data } = useFetch<Requests>('/api/team/requests');
  const act = useAct();
  if (!data || (data.to_decide.length === 0 && data.mine.filter((r) => r.status === 'open').length === 0)) return null;
  const mineOpen = data.mine.filter((r) => r.status === 'open');
  return (
    <section className="panel pad requests" aria-labelledby="h-requests">
      <h2 id="h-requests">Requests</h2>
      {data.to_decide.length > 0 && (
        <ul className="plain-list" aria-label="Waiting for you">
          {data.to_decide.map((r) => (
            <li key={r.id}>
              <div className="grow">
                <strong>{r.requested_by_name ?? 'Someone'}</strong> asks: {r.summary} for{' '}
                {r.task_key && <a {...linkProps(`/t/${r.task_key}`)}>{r.task_key} {r.task_title}</a>}
                {r.note && <span className="muted small block">“{r.note}”</span>}
                <span className="muted small block">{relativeTime(r.created_at)}</span>
              </div>
              <button type="button" className="btn small primary" onClick={() => act(() => api.post(`/api/team/requests/${r.id}/decide`, { approve: true }))}>
                Approve
              </button>
              <button type="button" className="btn small" onClick={() => act(() => api.post(`/api/team/requests/${r.id}/decide`, { approve: false }))}>
                Decline
              </button>
            </li>
          ))}
        </ul>
      )}
      {mineOpen.length > 0 && (
        <>
          <h3 className="small">Yours, waiting</h3>
          <ul className="plain-list" aria-label="Your requests">
            {mineOpen.map((r) => (
              <li key={r.id}>
                <span className="grow">{r.summary} for {r.task_key}</span>
                <button type="button" className="btn small" onClick={() => act(() => api.post(`/api/team/requests/${r.id}/withdraw`))}>
                  Take back
                </button>
              </li>
            ))}
          </ul>
        </>
      )}
    </section>
  );
}

export function MyTeamPage() {
  const { app } = useStore();
  const { data } = useFetch<MyTeam>('/api/team/my-team');
  const [tab, setTab] = useState<'overview' | 'calendar'>('overview');
  const people = data?.people ?? [];
  const who = data?.everyone
    ? 'As an owner or admin you follow everyone.'
    : data
      ? `${data.reports} report${data.reports === 1 ? '' : 's'} to you, and you lead ${data.lead_projects.length} project${data.lead_projects.length === 1 ? '' : 's'}.`
      : '';
  return (
    <div className="view my-team">
      <header className="page-header">
        <h1>My team</h1>
        <p className="muted small">
          The people you manage or lead in {app?.workspace?.name}: what they have on, what is late or blocked, and their
          calendar. {who} Set who reports to whom on the <a {...linkProps('/people')}>People</a> page, and who leads a
          project in its Settings.
        </p>
      </header>
      <div role="tablist" aria-label="My team views" className="tabs">
        <button type="button" role="tab" className="tab" aria-selected={tab === 'overview'} onClick={() => setTab('overview')}>Overview</button>
        <button type="button" role="tab" className="tab" aria-selected={tab === 'calendar'} onClick={() => setTab('calendar')}>Team calendar</button>
      </div>
      {tab === 'overview' && (
        <>
          <RequestsPanel />
          <FollowUpsPanel />
          <section aria-labelledby="h-people-load">
            <h2 id="h-people-load">This week{data ? `, from ${shortDate(data.week_start)}` : ''}</h2>
            {data && people.length === 0 && (
              <p className="panel pad muted">
                Nobody yet. Give people a manager on the People page, or lead a project with members, and they show here.
              </p>
            )}
            <ul className="team-grid" aria-label="Your team">
              {people.map((p) => <PersonCard key={p.id} p={p} />)}
            </ul>
          </section>
        </>
      )}
      {tab === 'calendar' && <TeamCalendar />}
    </div>
  );
}
