// The lead's team calendar: a month of the team's tasks coloured by person,
// with deadlines, holidays and days off. Drag a task to another day to move
// its dates; drop a task on a person to assign it to them. Keyboard: on a
// task, Alt+Left and Alt+Right move it a day; each task in "Not assigned"
// has its own "Assign to" picker. Pick a person for their week and load.
import { useMemo, useState } from 'react';
import { api, ApiError } from '../../api';
import { Avatar } from '../../components/bits';
import { shortDate } from '../../format';
import { linkProps } from '../../router';
import { useAct, useFetch, useStore } from '../../store';
import { usePeople } from './people';
import { AskLead } from './responsibility';
import type { CalTask, TeamCalendarData } from './types';

const DAY = 86_400_000;

function iso(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}
function parse(s: string): Date {
  const [y, m, d] = s.split('-').map(Number);
  return new Date(y, m - 1, d, 12);
}
function addDays(s: string, n: number): string {
  return iso(new Date(parse(s).getTime() + n * DAY));
}
function mondayOf(d: Date): Date {
  const x = new Date(d.getFullYear(), d.getMonth(), d.getDate(), 12);
  x.setDate(x.getDate() - ((x.getDay() + 6) % 7));
  return x;
}

/** The days a task shows on: its planned span, or its deadline. */
function spans(t: CalTask, day: string): boolean {
  const s = t.planned_start ?? t.planned_end;
  const e = t.planned_end ?? t.planned_start;
  if (s && e && s <= day && day <= e) return true;
  return t.deadline === day;
}

/** Moves a task's dates by `delta` days. */
function shifted(t: CalTask, delta: number): Record<string, string | null> {
  const out: Record<string, string | null> = {};
  if (t.planned_start) out.planned_start = addDays(t.planned_start, delta);
  if (t.planned_end) out.planned_end = addDays(t.planned_end, delta);
  if (t.deadline) out.deadline = addDays(t.deadline, delta);
  return out;
}

type Refused = { task: CalTask; to: string | null; why: string };

export function TeamCalendar() {
  const { app, refresh, setError } = useStore();
  const act = useAct();
  const { byId } = usePeople();
  const [month, setMonth] = useState(() => {
    const d = new Date();
    return new Date(d.getFullYear(), d.getMonth(), 1, 12);
  });
  const [filter, setFilter] = useState<'team' | 'all'>('team');
  const [person, setPerson] = useState<string>('');
  const [refused, setRefused] = useState<Refused | null>(null);
  const [dragging, setDragging] = useState<string | null>(null);
  const gridStart = mondayOf(month);
  const days = Array.from({ length: 42 }, (_, i) => iso(new Date(gridStart.getTime() + i * DAY)));
  const from = days[0];
  const to = days[41];
  const { data } = useFetch<TeamCalendarData>(`/api/team/calendar?from=${from}&to=${to}&filter=${filter}`);
  const today = iso(new Date());
  const projects = useMemo(() => new Map((data?.projects ?? []).map((p) => [p.id, p])), [data]);
  const holidays = useMemo(() => new Map((data?.holidays ?? []).map((h) => [h.date, h.name])), [data]);
  const working = (data?.working_days ?? '1,2,3,4,5').split(',').map(Number);
  const team = (data?.team ?? []).map((id) => byId.get(id)).filter((p): p is NonNullable<typeof p> => !!p && !p.deleted_at);
  const tasks = (data?.tasks ?? []).filter((t) => !t.completed_at && (!person || t.assignee_id === person));
  const all = [...(data?.tasks ?? []), ...(data?.unassigned ?? [])];
  const find = (id: string) => all.find((t) => t.id === id);
  const colourOf = (t: CalTask) => (t.assignee_id ? byId.get(t.assignee_id)?.colour : undefined) ?? 'var(--chip)';

  // Planned dates go through the schedule's own route (which pushes what
  // follows, with auto-schedule on); a deadline moves with them.
  const move = (t: CalTask, delta: number) => {
    if (!delta) return;
    const { deadline, ...planned } = shifted(t, delta);
    act(async () => {
      if (Object.keys(planned).length) await api.post(`/api/schedule/tasks/${t.id}/dates`, planned);
      if (deadline) await api.patch(`/api/tasks/${t.id}`, { deadline });
      return true;
    });
  };
  const moveTo = (t: CalTask, day: string) => {
    const anchor = t.planned_start ?? t.deadline ?? t.planned_end;
    if (!anchor) {
      act(() => api.post(`/api/schedule/tasks/${t.id}/dates`, { planned_start: day, planned_end: day }));
      return;
    }
    move(t, Math.round((parse(day).getTime() - parse(anchor).getTime()) / DAY));
  };
  const assign = async (t: CalTask, to: string | null) => {
    try {
      await api.patch(`/api/tasks/${t.id}`, { assignee_id: to });
      setRefused(null);
      setError(null);
      refresh();
    } catch (e) {
      if (e instanceof ApiError && e.status === 403) setRefused({ task: t, to, why: e.message });
      else await act(() => Promise.reject(e));
    }
  };
  const onDrop = (e: React.DragEvent, target: { day?: string; person?: string }) => {
    e.preventDefault();
    const id = e.dataTransfer.getData('text/x-teambrew-task') || dragging;
    setDragging(null);
    const t = id ? find(id) : undefined;
    if (!t) return;
    if (target.day) moveTo(t, target.day);
    if (target.person !== undefined) assign(t, target.person || null);
  };
  const chip = (t: CalTask, day?: string) => {
    const p = projects.get(t.project_id);
    const who = t.assignee_id ? byId.get(t.assignee_id) : undefined;
    const isDeadline = day && t.deadline === day;
    return (
      <a key={`${t.id}-${day ?? ''}`} {...linkProps(`/t/${t.key}`)} className={`tc-chip${isDeadline ? ' tc-deadline' : ''}`}
        draggable onDragStart={(e) => { e.dataTransfer.setData('text/x-teambrew-task', t.id); setDragging(t.id); }}
        onDragEnd={() => setDragging(null)}
        onKeyDown={(e) => {
          if (e.altKey && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
            e.preventDefault();
            move(t, e.key === 'ArrowLeft' ? -1 : 1);
          }
        }}
        style={{ borderInlineStartColor: colourOf(t) }}
        title={`${t.key} ${t.title}${who ? ` · ${who.name}` : ' · not assigned'}${p ? ` · ${p.name}` : ''}${t.deadline ? ` · deadline ${shortDate(t.deadline)}` : ''}. Alt+Left or Alt+Right moves it a day.`}>
        <span className="tc-dot" style={{ background: colourOf(t) }} aria-hidden="true" />
        {isDeadline && <span className="deadline-mark" aria-hidden="true" />}
        <span className="mono small">{t.key}</span> <span className="tc-title">{t.title}</span>
        <span className="sr">{who ? `, ${who.name}` : ', not assigned'}{isDeadline ? ', deadline' : ''}</span>
      </a>
    );
  };

  const weekStart = iso(mondayOf(parse(today >= from && today <= to ? today : days[7])));
  const week = Array.from({ length: 7 }, (_, i) => addDays(weekStart, i));
  const focus = person ? byId.get(person) : undefined;

  return (
    <section className="team-cal" aria-labelledby="h-teamcal">
      <div className="toolbar">
        <h2 id="h-teamcal" className="tc-month">
          {month.toLocaleDateString('en-GB', { month: 'long', year: 'numeric' })}
        </h2>
        <button type="button" className="btn small" onClick={() => setMonth(new Date(month.getFullYear(), month.getMonth() - 1, 1, 12))}>Previous month</button>
        <button type="button" className="btn small" onClick={() => { const d = new Date(); setMonth(new Date(d.getFullYear(), d.getMonth(), 1, 12)); }}>Today</button>
        <button type="button" className="btn small" onClick={() => setMonth(new Date(month.getFullYear(), month.getMonth() + 1, 1, 12))}>Next month</button>
        <label className="inline small push">
          <span>Show</span>
          <select value={filter} onChange={(e) => setFilter(e.target.value as 'team' | 'all')} aria-label="Whose tasks">
            <option value="team">My team</option>
            <option value="all">Everyone I can see</option>
          </select>
        </label>
        <label className="inline small">
          <span>Person</span>
          <select value={person} onChange={(e) => setPerson(e.target.value)} aria-label="One person's tasks and week">
            <option value="">Everyone</option>
            {team.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
          </select>
        </label>
      </div>
      {refused && (
        <AskLead taskId={refused.task.id} kind="assign" payload={{ assignee_id: refused.to }} why={refused.why}
          summary={refused.to ? `Assign ${refused.task.key} to ${byId.get(refused.to)?.name ?? 'them'}` : `Unassign ${refused.task.key}`}
          onDone={() => setRefused(null)} />
      )}
      <div className="tc-layout">
        <div className="tc-main">
          <div className="tc-grid" role="grid" aria-label="Team calendar">
            <div role="row" className="tc-head">
              {['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'].map((d) => <div role="columnheader" key={d}>{d}</div>)}
            </div>
            {Array.from({ length: 6 }, (_, w) => (
              <div role="row" className="tc-week" key={w}>
                {days.slice(w * 7, w * 7 + 7).map((day) => {
                  const d = parse(day);
                  const off = !working.includes(((d.getDay() + 6) % 7) + 1) || holidays.has(day);
                  const here = tasks.filter((t) => spans(t, day));
                  const shown = here.slice(0, 4);
                  return (
                    <div role="gridcell" key={day}
                      className={`tc-day${d.getMonth() !== month.getMonth() ? ' other' : ''}${off ? ' off' : ''}${day === today ? ' today' : ''}`}
                      aria-label={`${d.toLocaleDateString('en-GB', { weekday: 'long', day: 'numeric', month: 'long' })}${holidays.get(day) ? `, ${holidays.get(day)}` : ''}, ${here.length} task${here.length === 1 ? '' : 's'}`}
                      onDragOver={(e) => e.preventDefault()} onDrop={(e) => onDrop(e, { day })}>
                      <div className="tc-date">
                        <span>{d.getDate()}</span>
                        {holidays.get(day) && <span className="tc-holiday small">{holidays.get(day)}</span>}
                      </div>
                      {shown.map((t) => chip(t, day))}
                      {here.length > shown.length && <span className="muted small">+{here.length - shown.length} more</span>}
                    </div>
                  );
                })}
              </div>
            ))}
          </div>
        </div>
        <aside className="tc-side" aria-label="People and unassigned tasks">
          <h3 className="small">Drop on a person to assign</h3>
          <ul className="plain-list tc-people">
            {team.map((p) => (
              <li key={p.id} className="tc-person" onDragOver={(e) => e.preventDefault()} onDrop={(e) => onDrop(e, { person: p.id })}
                aria-label={`${p.name}: drop a task here to assign it`}>
                <Avatar name={p.name} colour={p.colour} size={22} />
                <span className="grow">{p.name}{p.id === app?.me?.id && <span className="muted small"> (you)</span>}</span>
                <span className="tc-dot" style={{ background: p.colour }} aria-hidden="true" />
              </li>
            ))}
          </ul>
          <h3 className="small">Not assigned</h3>
          {(data?.unassigned ?? []).length === 0 && <p className="muted small">Every open task has someone.</p>}
          <ul className="plain-list tc-unassigned">
            {(data?.unassigned ?? []).slice(0, 30).map((t) => (
              <li key={t.id}>
                {chip(t)}
                <label className="sr" htmlFor={`as-${t.id}`}>Assign {t.key} to</label>
                <select id={`as-${t.id}`} value="" onChange={(e) => e.target.value && assign(t, e.target.value)}>
                  <option value="">Assign to…</option>
                  {team.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
                </select>
              </li>
            ))}
          </ul>
        </aside>
      </div>
      {focus && <PersonWeek id={focus.id} name={focus.name} colour={focus.colour} week={week} tasks={tasks} holidays={holidays} />}
      <p className="muted small">
        Drag a task to another day to move its dates (its whole span moves; with auto-schedule on, what follows it moves
        too). Drop a task on a person to assign it. Holidays and days off are shaded.
      </p>
    </section>
  );
}

function PersonWeek({ id, name, colour, week, tasks, holidays }: {
  id: string;
  name: string;
  colour: string;
  week: string[];
  tasks: CalTask[];
  holidays: Map<string, string>;
}) {
  const { data } = useFetch<{ people: { id: string; week_hours: number; capacity_hours: number; name: string }[] }>('/api/team/my-team');
  const load = data?.people.find((p) => p.id === id);
  return (
    <section className="panel pad tc-week-view" aria-labelledby="h-week">
      <div className="row">
        <Avatar name={name} colour={colour} size={26} />
        <h3 id="h-week">{name}'s week from {shortDate(week[0])}</h3>
        {load && (
          <span className={`small push ${load.week_hours > (load.capacity_hours || 40) ? 'late-text' : 'muted'}`}>
            {load.week_hours} of {load.capacity_hours || 40} hours planned
          </span>
        )}
      </div>
      <div className="tc-week-cols">
        {week.map((day) => {
          const here = tasks.filter((t) => spans(t, day));
          return (
            <div key={day} className={holidays.has(day) ? 'off' : undefined}>
              <div className="small muted">{parse(day).toLocaleDateString('en-GB', { weekday: 'short', day: 'numeric' })}</div>
              {holidays.get(day) && <div className="tc-holiday small">{holidays.get(day)}</div>}
              {here.length === 0 && <div className="muted small">Free</div>}
              {here.map((t) => (
                <a key={t.id} {...linkProps(`/t/${t.key}`)} className="tc-chip" style={{ borderInlineStartColor: colour }}>
                  <span className="mono small">{t.key}</span> <span className="tc-title">{t.title}</span>
                </a>
              ))}
            </div>
          );
        })}
      </div>
    </section>
  );
}
