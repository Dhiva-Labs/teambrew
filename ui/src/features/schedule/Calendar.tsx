// The Calendar: month and week, tasks as all-day spans by planned dates,
// deadlines marked, for one project or all of them, filtered by person.
// Drag a span to another day, or its end to stretch it; arrow keys too.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api, type Person } from '../../api';
import { navigate } from '../../router';
import { useAct, useFetch } from '../../store';
import type { ProjectViewProps } from '../slots';
import {
  type DatesPreview,
  type Holiday,
  MONTH_NAMES,
  WEEKDAYS,
  WorkWeek,
  dayNum,
  dayStr,
  label,
  mondayOf,
  moveSentence,
  parts,
  plural,
  setDates,
  span,
  todayNum,
} from './lib';
import { type ToastMsg, UndoToast } from './Toast';

type CalTask = {
  id: string;
  key: string;
  project_id: string;
  parent_id: string | null;
  title: string;
  status: string;
  planned_start: string | null;
  planned_end: string | null;
  deadline: string | null;
  completed_at: string | null;
  milestone: boolean;
  assignee_id: string | null;
};

type CalData = {
  tasks: CalTask[];
  projects: { id: string; key: string; name: string; colour: string }[];
  people: Person[];
  holidays: Holiday[];
  working_days: string;
};

type Item = { t: CalTask; s: number; e: number; deadline: boolean };
type Drag = { id: string; kind: 'move' | 'end'; grab: number; s: number; e: number; delta: number };

function dragged(d: Drag): [number, number] {
  return d.kind === 'move' ? [d.s + d.delta, d.e + d.delta] : [d.s, Math.max(d.s, d.e + d.delta)];
}

/** The patch a drop makes: a move keeps a one-date task one-date; a stretch sets the end. */
function patchOf(t: CalTask, kind: Drag['kind'], s: number, e: number): { planned_start?: string; planned_end?: string } {
  const patch: { planned_start?: string; planned_end?: string } = {};
  if (kind === 'move') {
    if (t.planned_start) patch.planned_start = dayStr(s);
    if (t.planned_end) patch.planned_end = dayStr(e);
  } else {
    patch.planned_end = dayStr(e);
    if (!t.planned_start) patch.planned_start = dayStr(s);
  }
  return patch;
}

function firstOfMonth(n: number): number {
  const p = parts(n);
  return Math.round(Date.UTC(p.y, p.m, 1) / 86_400_000);
}

function addMonths(n: number, k: number): number {
  const p = parts(n);
  return Math.round(Date.UTC(p.y, p.m + k, 1) / 86_400_000);
}

/** Items laid out in lanes for one week: spans clipped to the week. */
function lanes(items: Item[], ws: number): { item: Item; a: number; b: number; lane: number }[] {
  const we = ws + 6;
  const inWeek = items
    .filter((i) => i.s <= we && i.e >= ws)
    .map((i) => ({ item: i, a: Math.max(i.s, ws), b: Math.min(i.e, we), lane: 0 }))
    .sort((x, y) => x.a - y.a || y.b - y.a - (x.b - x.a) || (x.item.deadline ? 1 : 0) - (y.item.deadline ? 1 : 0));
  const ends: number[] = [];
  for (const x of inWeek) {
    let l = ends.findIndex((end) => end < x.a);
    if (l === -1) {
      l = ends.length;
      ends.push(x.b);
    } else ends[l] = x.b;
    x.lane = l;
  }
  return inWeek;
}

export function CalendarView({ project }: ProjectViewProps) {
  const act = useAct();
  const today = todayNum();
  const [mode, setMode] = useState<'month' | 'week'>('month');
  const [anchor, setAnchor] = useState(today);
  const [scope, setScope] = useState<'project' | 'all'>('project');
  const [who, setWho] = useState('');
  const [drag, setDrag] = useState<Drag | null>(null);
  const dragRef = useRef<Drag | null>(null);
  const [pending, setPending] = useState<Map<string, [number, number]>>(new Map());
  // What dropping the dragged bar now would push, as the server plans it.
  const [live, setLive] = useState<Map<string, [number, number]> | null>(null);
  const liveRef = useRef<Map<string, [number, number]> | null>(null);
  const liveSeq = useRef(0);
  const [toast, setToast] = useState<ToastMsg | null>(null);

  const first = mode === 'month' ? mondayOf(firstOfMonth(anchor)) : mondayOf(anchor);
  const weeks = mode === 'month' ? 6 : 1;
  const last = first + weeks * 7 - 1;
  const path = `/api/schedule/calendar?from=${dayStr(first)}&to=${dayStr(last)}${scope === 'project' ? `&project=${project.id}` : ''}`;
  const { data, error } = useFetch<CalData>(path);
  // Kept while a save is in flight: a live refetch sent before it
  // committed must not undo it (see the Timeline).
  const saving = useRef(0);
  useEffect(() => {
    if (saving.current === 0) setPending(new Map());
  }, [data]);

  const week = useMemo(() => new WorkWeek(data?.working_days, data?.holidays ?? []), [data]);
  const projects = useMemo(() => new Map((data?.projects ?? []).map((p) => [p.id, p])), [data]);
  const byId = useMemo(() => new Map((data?.tasks ?? []).map((t) => [t.id, t])), [data]);
  const keyOf = useCallback((id: string) => byId.get(id)?.key ?? 'a task', [byId]);

  const items: Item[] = useMemo(() => {
    const out: Item[] = [];
    for (const t of data?.tasks ?? []) {
      if (who === 'none' ? t.assignee_id !== null : who && t.assignee_id !== who) continue;
      let sp = span(t);
      if (drag && drag.id === t.id) sp = dragged(drag);
      else if (drag && live?.has(t.id)) sp = live.get(t.id)!;
      else if (pending.has(t.id)) sp = pending.get(t.id)!;
      if (sp) out.push({ t, s: sp[0], e: sp[1], deadline: false });
      if (t.deadline) {
        const d = dayNum(t.deadline);
        out.push({ t, s: d, e: d, deadline: true });
      }
    }
    return out;
  }, [data, who, drag, pending, live]);

  // While a bar is dragged, ask the server what the drop would push, at each new day.
  const dragKey = drag && drag.delta !== 0 ? `${drag.id} ${drag.kind} ${drag.delta}` : '';
  useEffect(() => {
    const seq = ++liveSeq.current;
    const d = dragRef.current;
    const t = d ? byId.get(d.id) : undefined;
    if (!dragKey || !d || !t) {
      liveRef.current = null;
      setLive(null);
      return;
    }
    const [s, e] = dragged(d);
    api.post<DatesPreview>(`/api/schedule/tasks/${t.id}/dates/preview`, patchOf(t, d.kind, s, e)).then(
      (p) => {
        if (seq !== liveSeq.current) return;
        const spans = new Map<string, [number, number]>();
        for (const m of p.moved) {
          const sp = m.pushed ? span({ planned_start: m.new_start, planned_end: m.new_end }) : null;
          if (sp) spans.set(m.id, sp);
        }
        liveRef.current = spans;
        setLive(spans);
      },
      () => {
        if (seq !== liveSeq.current) return;
        liveRef.current = null;
        setLive(null);
      },
    );
  }, [dragKey, byId]);

  const save = useCallback(
    async (t: CalTask, kind: Drag['kind'], s: number, e: number) => {
      setPending((p) => new Map(p).set(t.id, [s, e]));
      saving.current += 1;
      const out = await act(() => setDates(t.id, patchOf(t, kind, s, e))).finally(() => {
        saving.current -= 1;
      });
      if (!out) setPending(new Map());
      else setToast({ text: moveSentence(out, keyOf), eventId: out.event_id, id: Date.now() });
    },
    [act, keyOf],
  );

  useEffect(() => {
    if (!drag) return;
    const dayAt = (e: PointerEvent): number | null => {
      const el = document.elementFromPoint(e.clientX, e.clientY)?.closest('[data-day]');
      const d = el?.getAttribute('data-day');
      return d ? dayNum(d) : null;
    };
    const move = (e: PointerEvent) => {
      const d = dragRef.current;
      const at = dayAt(e);
      if (!d || at === null) return;
      const delta = at - d.grab;
      if (delta !== d.delta) {
        dragRef.current = { ...d, delta };
        setDrag(dragRef.current);
      }
    };
    const up = () => {
      const d = dragRef.current;
      dragRef.current = null;
      setDrag(null);
      if (!d) return;
      const t = byId.get(d.id);
      if (!t) return;
      if (d.delta === 0) {
        navigate(`/t/${t.key}`);
        return;
      }
      const [s, e] = dragged(d);
      // The pushed bars stay where the preview put them until the new plan loads.
      const l = liveRef.current;
      if (l && l.size > 0) {
        setPending((p) => {
          const n = new Map(p);
          for (const [id, sp] of l) n.set(id, sp);
          return n;
        });
      }
      void save(t, d.kind, s, e);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
    return () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
    };
  }, [drag !== null, byId, save]);

  const startDrag = (e: React.PointerEvent, it: Item, kind: Drag['kind']) => {
    if (e.button !== 0 || it.deadline) return;
    const el = document.elementsFromPoint(e.clientX, e.clientY).find((x) => x.hasAttribute('data-day'));
    const grab = el ? dayNum(el.getAttribute('data-day')!) : it.s;
    e.preventDefault();
    e.stopPropagation();
    const sp = span(it.t);
    if (!sp) return;
    const d: Drag = { id: it.t.id, kind, grab, s: sp[0], e: sp[1], delta: 0 };
    dragRef.current = d;
    setDrag(d);
  };

  const onKey = (e: React.KeyboardEvent, it: Item) => {
    if (e.key === 'Enter') {
      navigate(`/t/${it.t.key}`);
      return;
    }
    if (it.deadline || (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight')) return;
    e.preventDefault();
    // From where a press still saving put it, so quick presses add up.
    const sp = pending.get(it.t.id) ?? span(it.t);
    if (!sp) return;
    const k = e.key === 'ArrowRight' ? 1 : -1;
    if (e.shiftKey) void save(it.t, 'end', sp[0], Math.max(sp[0], sp[1] + k));
    else void save(it.t, 'move', sp[0] + k, sp[1] + k);
  };

  const p = parts(anchor);
  const title = mode === 'month' ? `${MONTH_NAMES[p.m]} ${p.y}` : `Week of ${label(first, true)}`;
  const step = (k: number) => setAnchor(mode === 'month' ? addMonths(anchor, k) : anchor + 7 * k);
  const shown = items.filter((i) => !i.deadline).length;

  return (
    <div className="view sched-calendar">
      <div className="toolbar">
        <div role="group" aria-label="Calendar range" className="seg">
          {(['month', 'week'] as const).map((m) => (
            <button key={m} type="button" aria-pressed={mode === m} className={mode === m ? 'on' : ''} onClick={() => setMode(m)}>{m === 'month' ? 'Month' : 'Week'}</button>
          ))}
        </div>
        <button type="button" className="btn" onClick={() => step(-1)} aria-label={mode === 'month' ? 'Previous month' : 'Previous week'}>‹</button>
        <button type="button" className="btn" onClick={() => setAnchor(today)}>Today</button>
        <button type="button" className="btn" onClick={() => step(1)} aria-label={mode === 'month' ? 'Next month' : 'Next week'}>›</button>
        <h2 className="cal-title" aria-live="polite">{title}</h2>
        <div role="group" aria-label="Projects shown" className="seg push">
          <button type="button" aria-pressed={scope === 'project'} className={scope === 'project' ? 'on' : ''} onClick={() => setScope('project')}>{project.key} only</button>
          <button type="button" aria-pressed={scope === 'all'} className={scope === 'all' ? 'on' : ''} onClick={() => setScope('all')}>All projects</button>
        </div>
        <label className="select">
          <span className="sr">Person</span>
          <select aria-label="Person" value={who} onChange={(e) => setWho(e.target.value)}>
            <option value="">Everyone</option>
            <option value="none">Not assigned</option>
            {(data?.people ?? []).map((x) => <option key={x.id} value={x.id}>{x.name}</option>)}
          </select>
        </label>
      </div>
      {/* Both lines share one cell, so the grid never shifts under the pointer while dragging. */}
      <p className="muted small sched-swap">
        <span className={drag && live && live.size > 0 ? 'gone' : ''}>Drag a bar to another day, or drag its right end to stretch it. The tasks after it move too when auto-schedule is on, as one undoable change. With a bar focused, Left and Right move it a day and Shift stretches it.</span>
        <span className={`cal-hint${drag && live && live.size > 0 ? '' : ' gone'}`}>{drag && live && live.size > 0 ? `Drop here and ${plural(live.size, 'task')} after it ${live.size === 1 ? 'moves' : 'move'} too, shown with dashed edges.` : ''}</span>
      </p>
      <UndoToast msg={toast} onDone={() => setToast(null)} />
      {error && <p className="error-text">{error}</p>}
      <div className={`cal ${mode}${drag ? ' dragging' : ''}`} role="grid" aria-label={title}>
        <div className="cal-dow" role="row">
          {WEEKDAYS.map((d, i) => <div key={d} role="columnheader" className={week.days.has(i + 1) ? '' : 'off'}>{mode === 'month' ? d.slice(0, 3) : `${d.slice(0, 3)} ${parts(first + i).d}`}</div>)}
        </div>
        {Array.from({ length: weeks }, (_, w) => {
          const ws = first + w * 7;
          const laid = lanes(items, ws);
          const n = laid.reduce((m, x) => Math.max(m, x.lane + 1), 0);
          return (
            <div key={ws} className="cal-week" role="row" style={{ minHeight: (mode === 'month' ? 34 : 44) + Math.max(n, mode === 'month' ? 2 : 6) * 26 + 6 }}>
              {Array.from({ length: 7 }, (_, i) => {
                const d = ws + i;
                const hol = week.holidays.get(d);
                const out = mode === 'month' && parts(d).m !== p.m;
                return (
                  <div key={d} role="gridcell" data-day={dayStr(d)} aria-label={`${label(d, true)}${hol ? `, holiday: ${hol}` : ''}`}
                    className={`cal-day${week.isWorking(d) ? '' : ' off'}${out ? ' out' : ''}${d === today ? ' today' : ''}`}>
                    <span className="cal-num">
                      {mode === 'month' ? parts(d).d : ''}
                      {d === today && <span className="cal-today">Today</span>}
                      {hol && <span className="cal-hol" title={hol}>{hol}</span>}
                    </span>
                  </div>
                );
              })}
              {laid.map(({ item: it, a, b, lane }) => {
                const proj = projects.get(it.t.project_id);
                const colour = proj?.colour ?? project.colour;
                const top = (mode === 'month' ? 30 : 40) + lane * 26;
                const style = { left: `calc(${((a - ws) / 7) * 100}% + 3px)`, width: `calc(${((b - a + 1) / 7) * 100}% - 6px)`, top };
                const done = !!it.t.completed_at;
                if (it.deadline) {
                  return (
                    <div key={`d-${it.t.id}-${ws}`} className="cal-deadline" style={style} tabIndex={0} role="button" data-deadline={it.t.key}
                      aria-label={`Deadline for ${it.t.key} ${it.t.title}, ${label(it.s)}`} onKeyDown={(e) => onKey(e, it)} onClick={() => navigate(`/t/${it.t.key}`)}>
                      <span className="deadline-mark" aria-hidden="true" />
                      <span className="cal-text">Deadline · <span className="mono">{it.t.key}</span> {it.t.title}</span>
                    </div>
                  );
                }
                const startsHere = it.s === a;
                const endsHere = it.e === b;
                return (
                  <div key={`s-${it.t.id}-${ws}`} className={`cal-seg${done ? ' done' : ''}${startsHere ? ' starts' : ''}${endsHere ? ' ends' : ''}${drag?.id === it.t.id ? ' dragging' : ''}${drag && drag.id !== it.t.id && live?.has(it.t.id) ? ' pushing' : ''}`}
                    style={{ ...style, background: colour }} tabIndex={startsHere ? 0 : -1} role="button" data-task={it.t.key}
                    data-start={dayStr(it.s)} data-end={dayStr(it.e)}
                    aria-label={`${it.t.key} ${it.t.title}, ${it.s === it.e ? label(it.s) : `${label(it.s)} to ${label(it.e)}`}${done ? ', finished' : ''}`}
                    onPointerDown={(e) => startDrag(e, it, 'move')} onKeyDown={(e) => onKey(e, it)}>
                    {it.t.milestone && <span className="cal-diamond" aria-hidden="true" />}
                    <span className="cal-text">{startsHere || a === ws ? <><span className="mono">{it.t.key}</span> {it.t.title}</> : ' '}</span>
                    {endsHere && <span className="cal-grip" aria-hidden="true" onPointerDown={(e) => startDrag(e, it, 'end')} />}
                  </div>
                );
              })}
            </div>
          );
        })}
      </div>
      {data && shown === 0 && (
        <p className="muted">
          {scope === 'project' ? `No ${project.key} tasks have planned dates in this ${mode}.` : `No tasks have planned dates in this ${mode}.`}{' '}
          Give tasks a planned start and end in the List or on the Timeline, and they show here.
        </p>
      )}
    </div>
  );
}
