// The Timeline (Gantt) of one project: bars from planned start to end,
// milestones, dependency arrows, deadline and finish markers, the today
// line, baselines as ghost bars, and weekends and holidays shaded. Drag and
// stretch use pointer events (plan, D4); every bar also moves by keyboard.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api, ApiError, type Label, type Project, type Task } from '../../api';
import { Avatar, StatusChip } from '../../components/bits';
import { linkProps } from '../../router';
import { useAct, useFetch, useStore } from '../../store';
import type { ProjectViewProps } from '../slots';
import {
  type Baseline,
  type DatesPreview,
  type Dep,
  type MoveOutcome,
  type ShiftOutcome,
  type TimelineData,
  WorkWeek,
  dayNum,
  dayStr,
  finishNote,
  isoWeekday,
  label,
  mondayOf,
  monthShort,
  moveSentence,
  parts,
  plural,
  setDates,
  span,
  todayNum,
} from './lib';
import { type ToastMsg, UndoToast } from './Toast';

const RH = 44;
const ZOOMS = { day: 36, week: 18, month: 6, quarter: 2 } as const;
type Zoom = keyof typeof ZOOMS;
const ZOOM_NAMES: Record<Zoom, string> = { day: 'Day', week: 'Week', month: 'Month', quarter: 'Quarter' };
const LETTERS = ['M', 'T', 'W', 'T', 'F', 'S', 'S'];
/** The longest range shown, in days: about three years. */
const SPAN_CAP = 3 * 366;
/** A bar narrower than this has no stretch handles: all of it moves the bar. */
const GRIP_MIN = 28;

type Drag = { kind: 'move' | 'start' | 'end'; id: string; x0: number; s: number; e: number; delta: number };
type LinkDrag = { from: string; x: number; y: number; over: string | null };
/** What the bar being dragged would push, as the server plans it. */
type Live = { spans: Map<string, [number, number]>; conflicts: Set<string> };

/** Parents before their subtasks, in list order. */
function ordered(tasks: Task[]): { task: Task; depth: number }[] {
  const ids = new Set(tasks.map((t) => t.id));
  const kids = new Map<string, Task[]>();
  for (const t of tasks) {
    const p = t.parent_id && ids.has(t.parent_id) ? t.parent_id : '';
    kids.set(p, [...(kids.get(p) ?? []), t]);
  }
  const out: { task: Task; depth: number }[] = [];
  const walk = (p: string, depth: number) => {
    for (const t of kids.get(p) ?? []) {
      out.push({ task: t, depth });
      if (depth < 20) walk(t.id, depth + 1);
    }
  };
  walk('', 0);
  return out;
}

function dragged(d: Drag): [number, number] {
  if (d.kind === 'move') return [d.s + d.delta, d.e + d.delta];
  if (d.kind === 'start') return [Math.min(d.s + d.delta, d.e), d.e];
  return [d.s, Math.max(d.e + d.delta, d.s)];
}

/** The patch a new span makes, keeping a one-date task one-date where it can. */
function patchFor(t: Task, kind: Drag['kind'], s: number, e: number): { planned_start?: string; planned_end?: string } {
  if (kind === 'start') return t.planned_end ? { planned_start: dayStr(s) } : { planned_start: dayStr(s), planned_end: dayStr(e) };
  if (kind === 'end') return t.planned_start ? { planned_end: dayStr(e) } : { planned_start: dayStr(s), planned_end: dayStr(e) };
  const p: { planned_start?: string; planned_end?: string } = {};
  if (t.planned_start) p.planned_start = dayStr(s);
  if (t.planned_end) p.planned_end = dayStr(e);
  return p;
}

export function TimelineView({ project }: ProjectViewProps) {
  const { data, error } = useFetch<TimelineData>(`/api/schedule/projects/${project.id}/timeline`);
  const { data: labels } = useFetch<Label[]>(`/api/projects/${project.id}/labels`);
  const act = useAct();
  const [zoom, setZoom] = useState<Zoom>('week');
  const [baselineId, setBaselineId] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [selectedDep, setSelectedDep] = useState<string | null>(null);
  const [drag, setDrag] = useState<Drag | null>(null);
  const dragRef = useRef<Drag | null>(null);
  const [link, setLink] = useState<LinkDrag | null>(null);
  const linkRef = useRef<LinkDrag | null>(null);
  const [pending, setPending] = useState<Map<string, [number, number]>>(new Map());
  const [live, setLive] = useState<Live | null>(null);
  const liveRef = useRef<Live | null>(null);
  const liveSeq = useRef(0);
  const [toast, setToast] = useState<ToastMsg | null>(null);
  const [dialog, setDialog] = useState<'baseline' | 'shift' | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const grid = useRef<HTMLDivElement>(null);
  const dw = ZOOMS[zoom];
  const today = todayNum();

  // New data replaces what a drop showed while it was saving, once no save
  // is in flight: the live stream refetches whenever anything changes, and
  // an answer to a request sent before a save committed must not undo it.
  const saving = useRef(0);
  useEffect(() => {
    if (saving.current === 0) setPending(new Map());
  }, [data]);

  const rows = useMemo(() => ordered(data?.tasks ?? []), [data]);
  const rowOf = useMemo(() => new Map(rows.map((r, i) => [r.task.id, i])), [rows]);
  const byId = useMemo(() => new Map((data?.tasks ?? []).map((t) => [t.id, t])), [data]);
  const week = useMemo(() => new WorkWeek(data?.working_days, data?.holidays ?? []), [data]);
  const people = useMemo(() => new Map((data?.people ?? []).map((p) => [p.id, p])), [data]);
  const baseline: Baseline | null = useMemo(() => {
    const bs = data?.baselines ?? [];
    if (baselineId === '') return null;
    return bs.find((b) => b.id === baselineId) ?? bs[0] ?? null;
  }, [data, baselineId]);
  const baseOf = useMemo(() => new Map((baseline?.tasks ?? []).map((b) => [b.task_id, b])), [baseline]);
  const keyOf = useCallback((id: string) => byId.get(id)?.key ?? 'a task in another project', [byId]);

  const spanOf = useCallback(
    (t: Task): [number, number] | null => {
      if (drag && drag.id === t.id) return dragged(drag);
      const pushed = drag ? live?.spans.get(t.id) : undefined;
      return pushed ?? pending.get(t.id) ?? span(t);
    },
    [drag, pending, live],
  );

  // While a bar is dragged, the server plans the drop at each new day: the
  // tasks it would push show where they would land, and the red flags it
  // would raise show at once (plan, section 7.5). Late answers are dropped.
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
    api.post<DatesPreview>(`/api/schedule/tasks/${t.id}/dates/preview`, patchFor(t, d.kind, s, e)).then(
      (p) => {
        if (seq !== liveSeq.current) return;
        const spans = new Map<string, [number, number]>();
        for (const m of p.moved) {
          const sp = m.pushed ? span({ planned_start: m.new_start, planned_end: m.new_end }) : null;
          if (sp) spans.set(m.id, sp);
        }
        liveRef.current = { spans, conflicts: new Set(p.conflicts) };
        setLive(liveRef.current);
      },
      () => {
        if (seq !== liveSeq.current) return;
        liveRef.current = null;
        setLive(null);
      },
    );
  }, [dragKey, byId]);

  // The days shown: every date in view and today, padded, from a Monday.
  // Past about three years, a window of three years: while any work falls
  // within a year of today, the one holding today and the most dates;
  // otherwise the one holding the most dates. So one far-off date, such as
  // a typo year, cannot push today and the current work off the grid, and a
  // project wholly in the past still shows its own years. Bars running past
  // either end are cut at it; tasks left wholly outside are named above it.
  const [lo, hi] = useMemo(() => {
    const ns: number[] = [];
    let near = false;
    const add = (s: number, e = s) => {
      ns.push(s);
      if (e !== s) ns.push(e);
      if (s <= today + 365 && e >= today - 365) near = true;
    };
    for (const t of data?.tasks ?? []) {
      const sp = span(t);
      if (sp) add(sp[0], sp[1]);
      if (t.deadline) add(dayNum(t.deadline));
      if (t.completed_at) add(dayNum(t.completed_at));
    }
    for (const b of baseline?.tasks ?? []) {
      const bs = span(b);
      if (bs) add(bs[0], bs[1]);
    }
    ns.sort((p, q) => p - q);
    let a = Math.min(today, ns[0] ?? today);
    let z = Math.max(today, ns[ns.length - 1] ?? today);
    if (z - a > SPAN_CAP) {
      // The first index whose date is at least n.
      const from = (n: number) => {
        let l = 0;
        let r = ns.length;
        while (l < r) {
          const m = (l + r) >> 1;
          if (ns[m] < n) l = m + 1;
          else r = m;
        }
        return l;
      };
      const starts = near ? [today, ...ns.filter((n) => n >= today - SPAN_CAP && n < today)] : ns;
      let best = -1;
      for (const s0 of starts) {
        const i = from(s0);
        const j = from(s0 + SPAN_CAP + 1);
        if (j - i > best) {
          best = j - i;
          a = s0;
          z = j > i ? ns[j - 1] : s0;
          if (near) z = Math.max(z, today);
        }
      }
    }
    a = mondayOf(a - 7);
    // Room after the last date: about a screen's worth at each zoom.
    z = z + (zoom === 'quarter' ? 150 : zoom === 'month' ? 56 : 28);
    return [a, z];
  }, [data, baseline, today, zoom]);
  // Tasks whose saved dates fall wholly outside the range: not drawn.
  const outside = useMemo(
    () =>
      rows
        .map((r) => r.task)
        .filter((t) => {
          const sp = span(t);
          return sp !== null && (sp[1] < lo || sp[0] > hi);
        }),
    [rows, lo, hi],
  );
  const isOutside = useMemo(() => new Set(outside.map((t) => t.id)), [outside]);
  const days = hi - lo + 1;
  const x = (n: number) => (n - lo) * dw;
  /** Like x, held to the grid's edges (for the end of a bar cut at one). */
  const cx = (n: number) => x(Math.min(Math.max(n, lo), hi + 1));
  /** The part of a span inside the range; a span wholly past an edge keeps one day at it. */
  const clip = (s: number, e: number): [number, number] => [Math.min(Math.max(s, lo), hi), Math.max(Math.min(e, hi), lo)];
  const inRange = (n: number) => n >= lo && n <= hi;
  const width = days * dw;
  const height = Math.max(rows.length, 1) * RH;

  const scrollToToday = useCallback(() => {
    const el = scroller.current;
    // A project wholly in the past or future opens at its own start.
    if (el) el.scrollLeft = today >= lo && today <= hi ? Math.max(0, (today - lo) * dw - 160) : 0;
  }, [today, lo, hi, dw]);
  const scrolledOnce = useRef(false);
  useEffect(() => {
    if (data && !scrolledOnce.current) {
      scrolledOnce.current = true;
      scrollToToday();
    }
  }, [data, scrollToToday]);
  useEffect(() => scrollToToday(), [zoom]);

  const save = useCallback(
    async (t: Task, patch: { planned_start?: string | null; planned_end?: string | null }, show?: [number, number]) => {
      if (show) setPending((p) => new Map(p).set(t.id, show));
      saving.current += 1;
      const out = await act(() => setDates(t.id, patch)).finally(() => {
        saving.current -= 1;
      });
      if (!out) {
        setPending(new Map());
        return;
      }
      setToast({ text: moveSentence(out, keyOf), eventId: out.event_id, id: Date.now() });
    },
    [act, keyOf],
  );

  // Pointer drags: move, stretch either end, or link to another bar.
  useEffect(() => {
    if (!drag) return;
    const move = (e: PointerEvent) => {
      const d = dragRef.current;
      if (!d) return;
      const delta = Math.round((e.clientX - d.x0) / dw);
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
        setSelected(d.id);
        setSelectedDep(null);
        return;
      }
      const [s, e] = dragged(d);
      // The pushed bars stay where the preview put them until the new plan loads.
      const l = liveRef.current;
      if (l && l.spans.size > 0) {
        setPending((p) => {
          const n = new Map(p);
          for (const [id, sp] of l.spans) n.set(id, sp);
          return n;
        });
      }
      void save(t, patchFor(t, d.kind, s, e), [s, e]);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
    return () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
    };
  }, [drag !== null, dw, byId, save]);

  useEffect(() => {
    if (!link) return;
    const move = (e: PointerEvent) => {
      const g = grid.current;
      const l = linkRef.current;
      if (!g || !l) return;
      const r = g.getBoundingClientRect();
      const px = e.clientX - r.left;
      const py = e.clientY - r.top;
      const row = rows[Math.floor(py / RH)];
      const over = row && row.task.id !== l.from && py >= 0 ? row.task.id : null;
      linkRef.current = { ...l, x: px, y: py, over };
      setLink(linkRef.current);
    };
    const up = () => {
      const l = linkRef.current;
      linkRef.current = null;
      setLink(null);
      if (l?.over) {
        void act(() => api.post<MoveOutcome>('/api/schedule/dependencies', { predecessor_id: l.from, successor_id: l.over })).then((out) => {
          if (out) setToast({ text: `${keyOf(l.over!)} now waits for ${keyOf(l.from)}.${out.moved.length ? ` ${moveSentence(out, keyOf)}` : ''}`, eventId: out.event_id, id: Date.now() });
        });
      }
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
    return () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
    };
  }, [link !== null, rows, act, keyOf]);

  const startDrag = (e: React.PointerEvent, kind: Drag['kind'], t: Task) => {
    if (e.button !== 0) return;
    const sp = span(t);
    if (!sp) return;
    e.preventDefault();
    e.stopPropagation();
    const d: Drag = { kind, id: t.id, x0: e.clientX, s: sp[0], e: sp[1], delta: 0 };
    dragRef.current = d;
    setDrag(d);
  };

  const startLink = (e: React.PointerEvent, t: Task) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const g = grid.current;
    if (!g) return;
    const r = g.getBoundingClientRect();
    const l = { from: t.id, x: e.clientX - r.left, y: e.clientY - r.top, over: null };
    linkRef.current = l;
    setLink(l);
  };

  const onBarKey = (e: React.KeyboardEvent, t: Task) => {
    const sp = spanOf(t);
    if (!sp) return;
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      setSelected(t.id);
      setSelectedDep(null);
      return;
    }
    if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
    e.preventDefault();
    const k = e.key === 'ArrowRight' ? 1 : -1;
    const kind: Drag['kind'] = e.shiftKey ? 'end' : 'move';
    const d: Drag = { kind, id: t.id, x0: 0, s: sp[0], e: sp[1], delta: k };
    const [s, en] = dragged(d);
    if (s === sp[0] && en === sp[1]) return;
    setSelected(t.id);
    void save(t, patchFor(t, kind, s, en), [s, en]);
  };

  // Keyboard: Delete removes the selected link; Escape clears the selection.
  useEffect(() => {
    const on = (e: KeyboardEvent) => {
      const el = e.target as HTMLElement;
      if (el.closest('input, textarea, select, dialog')) return;
      if (e.key === 'Escape') {
        setSelected(null);
        setSelectedDep(null);
      } else if ((e.key === 'Delete' || e.key === 'Backspace') && selectedDep) {
        e.preventDefault();
        void act(() => api.del(`/api/schedule/dependencies/${selectedDep}`)).then(() => setSelectedDep(null));
      }
    };
    window.addEventListener('keydown', on);
    return () => window.removeEventListener('keydown', on);
  }, [selectedDep, act]);

  if (error) return <div className="view"><p className="error-text">{error}</p></div>;
  if (!data) return <div className="view"><p className="muted">Loading the timeline…</p></div>;

  const sel = selected ? byId.get(selected) ?? null : null;
  const selDep = selectedDep ? data.dependencies.find((d) => d.id === selectedDep) ?? null : null;
  const conflicts = data.dependencies.filter((d) => d.conflict);
  // While dragging, the flags are the ones the drop would leave.
  const bad = (d: Dep) => (drag && live ? live.conflicts.has(d.id) : d.conflict);
  const conflictBySucc = new Map<string, Dep[]>();
  for (const d of data.dependencies.filter(bad)) conflictBySucc.set(d.successor_id, [...(conflictBySucc.get(d.successor_id) ?? []), d]);
  const livePushed = drag && live ? live.spans.size : 0;
  const liveFlags = drag && live ? data.dependencies.filter((d) => bad(d) && !d.conflict).length : 0;

  // Shading: weekends and holidays, merged into runs. At quarter zoom a
  // weekend is a few pixels, so only holidays are shaded.
  const shades: [number, number, boolean][] = [];
  for (let n = lo; n <= hi; n++) {
    if (week.isWorking(n)) continue;
    const hol = week.holidays.has(n);
    if (zoom === 'quarter' && !hol) continue;
    const last = shades[shades.length - 1];
    if (last && last[1] === n - 1 && last[2] === hol) last[1] = n;
    else shades.push([n, n, hol]);
  }

  // Header labels.
  const top: { n: number; text: string }[] = [];
  const bottom: { n: number; text: string; off: boolean; days?: number }[] = [];
  for (let n = lo; n <= hi; n++) {
    const p = parts(n);
    if (zoom === 'day') {
      if (p.d === 1 || n === lo) top.push({ n, text: `${monthShort(p.m)} ${p.y}` });
      bottom.push({ n, text: `${LETTERS[isoWeekday(n) - 1]} ${p.d}`, off: !week.isWorking(n) });
    } else if (zoom === 'week') {
      if (isoWeekday(n) === 1) top.push({ n, text: label(n) });
      bottom.push({ n, text: LETTERS[isoWeekday(n) - 1], off: !week.isWorking(n) });
    } else if (zoom === 'month') {
      if (p.d === 1 || n === lo) top.push({ n, text: `${monthShort(p.m)} ${p.y}` });
      if (isoWeekday(n) === 1) bottom.push({ n, text: String(p.d), off: false, days: 7 });
    } else {
      if ((p.d === 1 && p.m % 3 === 0) || n === lo) top.push({ n, text: `Q${Math.floor(p.m / 3) + 1} ${p.y}` });
      if (p.d === 1) {
        const days = Math.round(Date.UTC(p.y, p.m + 1, 1) / 86_400_000) - n;
        bottom.push({ n, text: monthShort(p.m), off: false, days });
      }
    }
  }
  // The first label sits at the left edge; drop it when the next one would overlap it.
  if (top.length > 1 && top[0].n === lo && (top[1].n - lo) * dw < 90) top.shift();
  const lines =
    zoom === 'month' || zoom === 'quarter'
      ? (zoom === 'month' ? top : bottom).map((t) => t.n)
      : bottom.filter((b) => isoWeekday(b.n) === 1).map((b) => b.n);

  const barY = (i: number) => i * RH + 10;

  // Dependency arrows between rows of this project.
  const arrows = data.dependencies.flatMap((d) => {
    const pi = rowOf.get(d.predecessor_id);
    const si = rowOf.get(d.successor_id);
    if (pi === undefined || si === undefined) return [];
    if (isOutside.has(d.predecessor_id) || isOutside.has(d.successor_id)) return [];
    const ps = spanOf(rows[pi].task);
    const ss = spanOf(rows[si].task);
    if (!ps || !ss) return [];
    const x1 = cx(ps[1] + 1) + (rows[pi].task.milestone ? -dw / 2 + 9 : 0);
    const y1 = pi * RH + RH / 2;
    const x2 = cx(ss[0]) + (rows[si].task.milestone ? dw / 2 - 9 : 0);
    const y2 = si * RH + RH / 2;
    const xm = x1 + 8;
    let path: string;
    if (x2 - 10 >= xm) path = `M${x1},${y1} H${xm} V${y2} H${x2 - 2}`;
    else {
      const yb = si > pi ? si * RH + 2 : (si + 1) * RH - 2;
      path = `M${x1},${y1} H${xm} V${yb} H${x2 - 12} V${y2} H${x2 - 2}`;
    }
    return [{ d, path }];
  });

  const linkFrom = link ? rowOf.get(link.from) : undefined;
  const linkFromSpan = linkFrom !== undefined ? spanOf(rows[linkFrom].task) : null;

  const auto = project.auto_schedule;

  return (
    <div className="view sched-timeline">
      <div className="toolbar">
        <div role="group" aria-label="Zoom" className="seg">
          {(Object.keys(ZOOMS) as Zoom[]).map((z) => (
            <button key={z} type="button" aria-pressed={zoom === z} className={zoom === z ? 'on' : ''} onClick={() => setZoom(z)}>{ZOOM_NAMES[z]}</button>
          ))}
        </div>
        <button type="button" className="btn" onClick={scrollToToday} disabled={!inRange(today)}
          title={inRange(today) ? undefined : 'Today is outside the dates this project covers'}>Today</button>
        <label className="select">
          <span className="sr">Baseline</span>
          <select aria-label="Baseline" value={baseline?.id ?? ''} onChange={(e) => setBaselineId(e.target.value)}>
            <option value="">No baseline</option>
            {data.baselines.map((b) => <option key={b.id} value={b.id}>Baseline: {b.name}</option>)}
          </select>
        </label>
        <button type="button" className="btn" onClick={() => setDialog('baseline')}>Take baseline</button>
        <button type="button" className="btn" onClick={() => setDialog('shift')}>Shift tasks</button>
        <label className="check" title="When a task moves later, move the tasks that wait for it too">
          <input type="checkbox" checked={auto} onChange={(e) => act(() => api.patch<Project>(`/api/projects/${project.id}`, { auto_schedule: e.target.checked }))} />
          Auto-schedule
        </label>
        {/* Both lines share one cell, so nothing shifts while dragging. */}
        <span className="muted small push sched-swap sched-hintbox">
          <span className={livePushed > 0 || liveFlags > 0 ? 'gone' : ''}>
            {auto
              ? 'Drag a bar to move it, or its ends to stretch it; the tasks after it move too, as one undoable change.'
              : 'Drag a bar to move it, or its ends to stretch it. Auto-schedule is off: tasks after it that start too early get a red flag.'}
          </span>
          <span className={`sched-hint${livePushed > 0 || liveFlags > 0 ? '' : ' gone'}`}>
            {livePushed > 0
              ? `Drop here and ${plural(livePushed, 'task')} after it ${livePushed === 1 ? 'moves' : 'move'} too, shown with dashed edges.`
              : liveFlags > 0
                ? `Drop here and ${plural(liveFlags, 'task')} will start before the task ${liveFlags === 1 ? 'it waits' : 'they wait'} for: a red flag.`
                : ''}
          </span>
        </span>
      </div>
      {conflicts.length > 0 && (
        <p className="sched-flagline" role="status">
          <span className="sched-flag" aria-hidden="true">!</span>
          {plural(conflicts.length, 'task')} {conflicts.length === 1 ? 'starts' : 'start'} before the task {conflicts.length === 1 ? 'it waits' : 'they wait'} for can finish:{' '}
          {conflicts.map((d) => d.successor_key).join(', ')}. Select one to push it.
        </p>
      )}
      {outside.length > 0 && (
        <p className="muted small sched-outside" role="status">
          {outside.length === 1 ? '1 task has' : `${outside.length} tasks have`} dates outside the range shown:{' '}
          {outside.map((t, i) => (
            <span key={t.id}>
              {i > 0 && ', '}
              <button type="button" className="btn small" onClick={() => { setSelected(t.id); setSelectedDep(null); }}>{t.key}</button>{' '}
              {label(span(t)![0], true)}
            </span>
          ))}
          . Select one to change its dates.
        </p>
      )}
      <UndoToast msg={toast} onDone={() => setToast(null)} />

      {rows.length === 0 ? (
        <div className="panel sched-empty">
          <h2>No tasks yet</h2>
          <p className="muted">Add tasks in the List and give them planned dates; each one shows here as a bar you can drag.</p>
          <a className="btn" {...linkProps(`/p/${project.key}`)}>Open the List</a>
        </div>
      ) : (
        <div className="sched-body">
          <div className="sched-gantt panel">
            <div className="sched-labels" role="list" aria-label="Tasks">
              <div className="sched-head sched-head-left">Task</div>
              {rows.map(({ task: t, depth }) => {
                const who = t.assignee_id ? people.get(t.assignee_id) : undefined;
                return (
                  <div key={t.id} role="listitem" className={`sched-label${selected === t.id ? ' selected' : ''}`} style={{ paddingLeft: 14 + depth * 14 }}>
                    <span className="mono muted small sched-key">{t.key}</span>
                    <a className="sched-title" {...linkProps(`/t/${t.key}`)}>{t.title}</a>
                    {who && <span title={who.name}><Avatar name={who.name} colour={who.colour} size={22} /></span>}
                  </div>
                );
              })}
            </div>
            <div className="sched-scroll" ref={scroller}>
              <div style={{ width }}>
                <div className="sched-head" aria-hidden="true">
                  <div className="sched-head-top">
                    {top.map((t) => <span key={t.n} style={{ left: x(t.n) }}>{t.text}</span>)}
                  </div>
                  <div className="sched-head-bottom">
                    {bottom.map((b) => <span key={b.n} className={b.off ? 'off' : ''} style={{ left: x(b.n), width: (b.days ?? 1) * dw }}>{b.text}</span>)}
                  </div>
                </div>
                <div className="sched-grid" ref={grid} style={{ height }} data-day-width={dw} data-first-day={dayStr(lo)}
                  onPointerDown={(e) => { if (e.target === e.currentTarget) { setSelected(null); setSelectedDep(null); } }}>
                  {shades.map(([a, b, hol]) => (
                    <div key={a} className={`sched-shade${hol ? ' holiday' : ''}`} style={{ left: x(a), width: (b - a + 1) * dw }}
                      title={hol ? week.holidays.get(a) : undefined} aria-hidden="true" />
                  ))}
                  {lines.map((n) => <div key={n} className="sched-vline" style={{ left: x(n) }} aria-hidden="true" />)}
                  {rows.map((_, i) => <div key={i} className="sched-hline" style={{ top: (i + 1) * RH - 1 }} aria-hidden="true" />)}
                  {selected && rowOf.has(selected) && <div className="sched-rowsel" style={{ top: rowOf.get(selected)! * RH }} aria-hidden="true" />}
                  {today >= lo && today <= hi && (
                    <>
                      <div className="sched-today" style={{ left: x(today) + dw / 2 - 1 }} aria-hidden="true" />
                      <div className="sched-today-tag" style={{ left: x(today) + dw / 2 - 22 }}>Today</div>
                    </>
                  )}
                  <svg className="sched-arrows" width={width} height={height} aria-hidden="true">
                    <defs>
                      <marker id="sched-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
                        <path d="M0,0 L10,5 L0,10 z" className="sched-arrowhead" />
                      </marker>
                      <marker id="sched-arrow-bad" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
                        <path d="M0,0 L10,5 L0,10 z" className="sched-arrowhead bad" />
                      </marker>
                    </defs>
                    {arrows.map(({ d, path }) => (
                      <g key={d.id} data-dep={d.id} className={`sched-dep${bad(d) ? ' bad' : ''}${selectedDep === d.id ? ' on' : ''}`}>
                        <path d={path} className="line" markerEnd={`url(#${bad(d) ? 'sched-arrow-bad' : 'sched-arrow'})`} />
                        <path d={path} className="hit" onPointerDown={(e) => { e.stopPropagation(); setSelectedDep(d.id); setSelected(null); }} />
                      </g>
                    ))}
                    {link && linkFrom !== undefined && linkFromSpan && (
                      <line x1={cx(linkFromSpan[1] + 1) + 6} y1={linkFrom * RH + RH / 2} x2={link.x} y2={link.y} className="sched-linkline" />
                    )}
                  </svg>
                  {rows.map(({ task: t }, i) => {
                    const b = baseOf.get(t.id);
                    const bs = b ? span(b) : null;
                    const sp = spanOf(t);
                    if (!bs || bs[1] < lo || bs[0] > hi) return null;
                    if (sp && sp[0] === bs[0] && sp[1] === bs[1]) return null;
                    const [gs, ge] = clip(bs[0], bs[1]);
                    return <div key={`b-${t.id}`} className="sched-ghost" title={`Baseline: ${label(bs[0])} to ${label(bs[1])}`}
                      style={{ top: i * RH + RH - 9, left: x(gs), width: Math.max((ge - gs + 1) * dw, 4) }} data-baseline={t.key} />;
                  })}
                  {rows.map(({ task: t }, i) => {
                    const sp = spanOf(t);
                    const isDone = !!t.completed_at;
                    const flags = conflictBySucc.get(t.id) ?? [];
                    const dl = t.deadline ? dayNum(t.deadline) : null;
                    const fin = t.completed_at ? dayNum(t.completed_at) : null;
                    const note = finishNote(t);
                    const isLinkTarget = link?.over === t.id;
                    const isPushed = !!drag && drag.id !== t.id && !!live?.spans.has(t.id);
                    if (isOutside.has(t.id)) return null;
                    if (!sp) {
                      return (
                        <button key={t.id} type="button" className="btn small sched-adddates" style={{ top: i * RH + 4, left: inRange(today) ? Math.max(0, x(today) - 40) : 8 }}
                          onClick={() => { const d = week.isWorking(today) ? today : week.add(today, 1); void save(t, { planned_start: dayStr(d), planned_end: dayStr(d) }, [d, d]); }}>
                          Add {t.key} to the timeline
                        </button>
                      );
                    }
                    const [s, e] = sp;
                    // Drawn cut at the range's edges; an end cut off has no stretch handle.
                    const [ds, de] = clip(s, e);
                    const cutL = s < lo;
                    const cutR = e > hi;
                    // A short bar has no stretch handles, so pressing anywhere on it moves it.
                    const bw = Math.max((de - ds + 1) * dw - 2, 6);
                    const grips = bw >= GRIP_MIN;
                    const name = `${t.key} ${t.title}, ${t.milestone ? `milestone, ${label(e)}` : `${label(s)} to ${label(e)}`}${isDone ? ', finished' : ''}${flags.length ? ', starts too early' : ''}`;
                    const common = {
                      tabIndex: 0,
                      role: 'button',
                      'aria-label': name,
                      'aria-describedby': 'sched-keys',
                      'aria-pressed': selected === t.id,
                      'data-task': t.key,
                      'data-start': dayStr(s),
                      'data-end': dayStr(e),
                      onKeyDown: (ev: React.KeyboardEvent) => onBarKey(ev, t),
                      onFocus: () => setSelected(t.id),
                    };
                    return (
                      <div key={t.id}>
                        {t.milestone ? (
                          <div {...common} className={`sched-milestone${isDone ? ' done' : ''}${flags.length ? ' bad' : ''}${isLinkTarget ? ' target' : ''}${isPushed ? ' pushing' : ''}`}
                            style={{ top: barY(i) + 1, left: x(de) + dw / 2 - 11 }} onPointerDown={(ev) => startDrag(ev, 'move', t)}>
                            <span className="sched-diamond" />
                          </div>
                        ) : (
                          <div {...common}
                            className={`sched-bar${isDone ? ' done' : ''}${flags.length ? ' bad' : ''}${selected === t.id ? ' on' : ''}${isLinkTarget ? ' target' : ''}${drag?.id === t.id ? ' dragging' : ''}${isPushed ? ' pushing' : ''}${cutL ? ' cut-l' : ''}${cutR ? ' cut-r' : ''}`}
                            style={{ top: barY(i), left: x(ds) + 1, width: bw, background: project.colour }}
                            title={[
                              grips ? '' : 'Drag to move it. Zoom in to stretch it, or use Shift with Left or Right.',
                              cutL ? `Starts ${label(s, true)}, before the dates shown.` : '',
                              cutR ? `Ends ${label(e, true)}, after the dates shown.` : '',
                            ].filter(Boolean).join(' ') || undefined}
                            onPointerDown={(ev) => startDrag(ev, 'move', t)}>
                            {t.progress > 0 && t.progress < 100 && !isDone && <span className="sched-progress" style={{ width: `${t.progress}%` }} aria-hidden="true" />}
                            {(de - ds + 1) * dw > 44 && (
                              <span className="sched-bartext" aria-hidden="true">
                                {isDone ? '✓' : t.progress > 0 ? `${t.progress}%` : ''}
                              </span>
                            )}
                            {grips && !cutL && <span className="sched-grip left" aria-hidden="true" onPointerDown={(ev) => startDrag(ev, 'start', t)} />}
                            {grips && !cutR && <span className="sched-grip right" aria-hidden="true" onPointerDown={(ev) => startDrag(ev, 'end', t)} />}
                          </div>
                        )}
                        <span className="sched-linkdot" aria-hidden="true" title={`Drag onto another task to make it wait for ${t.key}`}
                          style={{ top: barY(i) + 7, left: t.milestone ? x(de + 1) - dw / 2 + 12 : x(ds) + 1 + bw + (cutR ? -16 : 4) }}
                          onPointerDown={(ev) => startLink(ev, t)} data-link-from={t.key} />
                        {flags.length > 0 && (
                          <span className="sched-flag on-bar" style={{ top: barY(i) - 6, left: x(ds) - 8 }}
                            title={`Starts before ${flags.map((f) => f.predecessor_key).join(', ')} can finish`} aria-hidden="true">!</span>
                        )}
                        {dl !== null && inRange(dl) && !t.milestone && (
                          <span className="sched-deadline" style={{ top: barY(i) - 6, left: x(dl + 1) - 1 }} title={`Deadline ${label(dl)}`} aria-hidden="true" />
                        )}
                        {fin !== null && inRange(fin) && (
                          <>
                            <span className="sched-finish" style={{ top: barY(i) + 1, left: x(fin + 1) - 11 }} title={`Finished ${label(fin)}`} aria-hidden="true">✓</span>
                            {note && note.tone !== 'ontime' && (
                              <span className={`sched-finishnote ${note.tone}`} style={{ top: barY(i) + 3, left: x(fin + 1) + 14 }} data-finish={t.key}>{note.text}</span>
                            )}
                          </>
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            </div>
          </div>
          <Details key={sel?.id ?? selDep?.id ?? 'none'} task={sel} dep={selDep} data={data} week={week} baseline={baseline}
            onSave={save} onToast={setToast} keyOf={keyOf} onClose={() => { setSelected(null); setSelectedDep(null); }} />
        </div>
      )}
      <p id="sched-keys" className="muted small">
        Keyboard: Tab to a bar, then Left or Right moves it a day and Shift with Left or Right changes its end. Enter shows its details. Delete removes a selected link.
      </p>
      <Legend baseline={baseline} />
      <BaselineDialog open={dialog === 'baseline'} project={project} onClose={() => setDialog(null)} onTaken={(id) => setBaselineId(id)} />
      <ShiftDialog open={dialog === 'shift'} project={project} labels={labels ?? []} data={data} onClose={() => setDialog(null)}
        onDone={(out) => setToast({ text: `${plural(out.shifted, 'task')} shifted${out.pushed ? `, ${plural(out.pushed, 'task')} pushed after them` : ''}.`, eventId: out.event_id, id: Date.now() })} />
    </div>
  );
}

function Legend({ baseline }: { baseline: Baseline | null }) {
  return (
    <div className="sched-legend" aria-label="Legend">
      <span><span className="lg-bar" aria-hidden="true" />Planned start to end</span>
      <span><span className="lg-ghost" aria-hidden="true" />{baseline ? `Baseline (${baseline.name})` : 'Baseline'}</span>
      <span><span className="lg-deadline" aria-hidden="true" />Deadline</span>
      <span><span className="lg-finish" aria-hidden="true" />Finished (the result date)</span>
      <span><span className="lg-diamond" aria-hidden="true" />Milestone</span>
      <span><span className="lg-flag" aria-hidden="true">!</span>Starts before the task it waits for</span>
      <span><span className="lg-shade" aria-hidden="true" />Weekend or holiday</span>
    </div>
  );
}

/** A date that saves when it loses focus or Enter is pressed, never per keystroke. */
function DateField({ label: text, value, onSave }: { label: string; value: string | null; onSave: (v: string | null) => void }) {
  const [v, setV] = useState(value ?? '');
  useEffect(() => setV(value ?? ''), [value]);
  const commit = () => {
    if (v === (value ?? '')) return;
    if (v !== '' && !/^\d{4}-\d{2}-\d{2}$/.test(v)) return;
    onSave(v || null);
  };
  return (
    <label className="field"><span>{text}</span>
      <input type="date" value={v} onChange={(e) => setV(e.target.value)} onBlur={commit}
        onKeyDown={(e) => e.key === 'Enter' && (e.target as HTMLInputElement).blur()} />
    </label>
  );
}

/** The side panel: a selected task's dates and links, or a selected link. */
function Details({ task, dep, data, week, baseline, onSave, onToast, keyOf, onClose }: {
  task: Task | null;
  dep: Dep | null;
  data: TimelineData;
  week: WorkWeek;
  baseline: Baseline | null;
  onSave: (t: Task, patch: { planned_start?: string | null; planned_end?: string | null }, show?: [number, number]) => Promise<void>;
  onToast: (m: ToastMsg) => void;
  keyOf: (id: string) => string;
  onClose: () => void;
}) {
  const act = useAct();
  const [linkTo, setLinkTo] = useState('');
  const [lag, setLag] = useState('0');
  const [depLag, setDepLag] = useState(String(dep?.lag_days ?? 0));
  if (dep) {
    return (
      <aside className="panel sched-panel" aria-label="Link details">
        <div className="row"><h2 className="grow">Link</h2><button type="button" className="btn small" onClick={onClose}>Close</button></div>
        <p><strong>{dep.successor_key}</strong> {dep.successor_title} waits for <strong>{dep.predecessor_key}</strong> {dep.predecessor_title} to finish{dep.lag_days ? `, then ${plural(dep.lag_days, 'working day')}` : ''}.</p>
        {dep.conflict && <p className="sched-bad-text">It starts too early: the earliest it can start is {label(dep.earliest_start)}.</p>}
        <form className="inline" onSubmit={(e) => { e.preventDefault(); void act(() => api.patch(`/api/schedule/dependencies/${dep.id}`, { lag_days: Number(depLag) })); }}>
          <label className="field"><span>Lag in working days</span><input type="number" min={-60} max={365} value={depLag} onChange={(e) => setDepLag(e.target.value)} /></label>
          <button type="submit" className="btn small">Save lag</button>
        </form>
        <button type="button" className="btn danger" onClick={() => void act(() => api.del(`/api/schedule/dependencies/${dep.id}`)).then(onClose)}>Remove link</button>
      </aside>
    );
  }
  if (!task) {
    return (
      <aside className="panel sched-panel muted" aria-label="Task details">
        <h2>Details</h2>
        <p className="small">Select a bar to see its dates, what it waits for and what waits for it. Select an arrow to change or remove a link.</p>
      </aside>
    );
  }
  const t = task;
  const sp = span(t);
  const waits = data.dependencies.filter((d) => d.successor_id === t.id);
  const blocks = data.dependencies.filter((d) => d.predecessor_id === t.id);
  const b = baseline?.tasks.find((x) => x.task_id === t.id);
  const bs = b ? span(b) : null;
  // In working days, as the slippage report and Portfolio count it.
  const drift = bs && sp ? week.diff(bs[1], sp[1]) : null;
  const note = finishNote(t);
  const others = data.tasks.filter((o) => o.id !== t.id && !waits.some((d) => d.predecessor_id === o.id) && !blocks.some((d) => d.successor_id === o.id));
  const shiftBy = (k: number) => {
    if (!sp) return;
    const s = week.add(sp[0], k);
    const e = week.add(sp[1], k);
    void onSave(t, patchFor(t, 'move', s, e), [s, e]);
  };
  const depRow = (d: Dep, other: 'pred' | 'succ') => (
    <li key={d.id}>
      <span className="grow">
        <a {...linkProps(`/t/${other === 'pred' ? d.predecessor_key : d.successor_key}`)} className="mono">{other === 'pred' ? d.predecessor_key : d.successor_key}</a>{' '}
        {other === 'pred' ? d.predecessor_title : d.successor_title}
        {d.lag_days !== 0 && <span className="muted small"> · lag {d.lag_days}</span>}
        {d.conflict && <span className="sched-bad-text small"> · starts too early</span>}
      </span>
      <button type="button" className="btn small" onClick={() => act(() => api.del(`/api/schedule/dependencies/${d.id}`))}
        aria-label={`Remove the link between ${d.predecessor_key} and ${d.successor_key}`}>Remove</button>
    </li>
  );
  return (
    <aside className="panel sched-panel" aria-label="Task details">
      <div className="row">
        <span className="mono muted">{t.key}</span>
        <span className="grow" />
        <button type="button" className="btn small" onClick={onClose}>Close</button>
      </div>
      <h2><a {...linkProps(`/t/${t.key}`)}>{t.title}</a></h2>
      <div className="row"><StatusChip status={t.status} statuses={data.project.statuses} />{t.milestone && <span className="milestone"><span className="diamond" />Milestone</span>}</div>
      <div className="grid sched-dates">
        <DateField label="Planned start" value={t.planned_start} onSave={(v) => onSave(t, { planned_start: v })} />
        <DateField label="Planned end" value={t.planned_end} onSave={(v) => onSave(t, { planned_end: v })} />
      </div>
      {sp && (
        <div className="row">
          <button type="button" className="btn small" onClick={() => shiftBy(-1)}>1 working day earlier</button>
          <button type="button" className="btn small" onClick={() => shiftBy(1)}>1 working day later</button>
        </div>
      )}
      <dl className="facts small">
        <dt>Deadline</dt><dd>{t.deadline ? <span className="deadline"><span className="deadline-mark" />{label(t.deadline)}</span> : 'None'}</dd>
        <dt>Finished</dt><dd>{t.completed_at ? <>{label(t.completed_at)}{note && <span className={`ap ap-${note.tone}`}> · {note.text}</span>}</> : 'Not yet'}</dd>
        {baseline && <><dt>Baseline</dt><dd>{bs ? `${label(bs[0])} to ${label(bs[1])}` : 'Not in this baseline'}{drift ? <span className={drift > 0 ? 'ap ap-late' : 'ap ap-early'}> · ends {plural(Math.abs(drift), 'working day')} {drift > 0 ? 'later' : 'earlier'}</span> : null}</dd></>}
      </dl>
      {waits.filter((d) => d.conflict).map((d) => (
        <div key={d.id} className="sched-conflict">
          <p><span className="sched-flag" aria-hidden="true">!</span> Starts before {d.predecessor_key} can finish. The earliest it can start is {label(d.earliest_start)}.</p>
          <button type="button" className="btn small" onClick={async () => {
            const out = await act(() => api.post<MoveOutcome>(`/api/schedule/tasks/${d.predecessor_id}/push`));
            if (out) onToast({ text: moveSentence(out, keyOf), eventId: out.event_id, id: Date.now() });
          }}>Push the tasks after {d.predecessor_key}</button>
        </div>
      ))}
      <section aria-label="Waits for">
        <h3 className="sched-h3">Waits for</h3>
        {waits.length ? <ul className="sched-deps">{waits.map((d) => depRow(d, 'pred'))}</ul> : <p className="muted small">Nothing: it can start any time.</p>}
      </section>
      <section aria-label="Blocks">
        <h3 className="sched-h3">Blocks</h3>
        {blocks.length ? <ul className="sched-deps">{blocks.map((d) => depRow(d, 'succ'))}</ul> : <p className="muted small">No task waits for it.</p>}
      </section>
      <form className="sched-addlink" onSubmit={async (e) => {
        e.preventDefault();
        if (!linkTo) return;
        const out = await act(() => api.post<MoveOutcome>('/api/schedule/dependencies', { predecessor_id: linkTo, successor_id: t.id, lag_days: Number(lag) || 0 }));
        if (out) {
          setLinkTo('');
          if (out.moved.length) onToast({ text: moveSentence(out, keyOf), eventId: out.event_id, id: Date.now() });
        }
      }}>
        <label className="field"><span>Make it wait for</span>
          <select value={linkTo} onChange={(e) => setLinkTo(e.target.value)}>
            <option value="">Choose a task</option>
            {others.map((o) => <option key={o.id} value={o.id}>{o.key} {o.title}</option>)}
          </select>
        </label>
        <label className="field sched-lag"><span>Lag (working days)</span><input type="number" min={-60} max={365} value={lag} onChange={(e) => setLag(e.target.value)} /></label>
        <button type="submit" className="btn small" disabled={!linkTo}>Add link</button>
      </form>
    </aside>
  );
}

function useDialog(open: boolean) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) d.showModal();
    if (!open && d.open) d.close();
  }, [open]);
  return ref;
}

function BaselineDialog({ open, project, onClose, onTaken }: { open: boolean; project: Project; onClose: () => void; onTaken: (id: string) => void }) {
  const ref = useDialog(open);
  const act = useAct();
  const [name, setName] = useState('');
  useEffect(() => {
    if (open) setName(`Baseline – ${label(todayNum(), true)}`);
  }, [open]);
  return (
    <dialog ref={ref} className="dialog" onClose={onClose} aria-labelledby="h-baseline">
      <form onSubmit={async (e) => {
        e.preventDefault();
        const b = await act(() => api.post<Baseline>(`/api/schedule/projects/${project.id}/baselines`, { name }));
        if (b) {
          onTaken(b.id);
          onClose();
        }
      }}>
        <h2 id="h-baseline">Take a baseline</h2>
        <p className="muted small">Saves every task's planned dates as they are now. The timeline then shows them as grey ghost bars, and the slippage report counts each task's drift from them.</p>
        <label className="field"><span>Name</span><input autoFocus required maxLength={80} value={name} onChange={(e) => setName(e.target.value)} /></label>
        <div className="row end">
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="submit" className="btn primary">Save baseline</button>
        </div>
      </form>
    </dialog>
  );
}

function ShiftDialog({ open, project, labels, data, onClose, onDone }: {
  open: boolean;
  project: Project;
  labels: Label[];
  data: TimelineData;
  onClose: () => void;
  onDone: (out: ShiftOutcome) => void;
}) {
  const ref = useDialog(open);
  const { refresh, setError } = useStore();
  const [days, setDays] = useState('5');
  const [dir, setDir] = useState<'later' | 'earlier'>('later');
  const [from, setFrom] = useState('');
  const [who, setWho] = useState('');
  const [lab, setLab] = useState('');
  const [withDone, setWithDone] = useState(false);
  const [preview, setPreview] = useState<ShiftOutcome | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    if (open) {
      setPreview(null);
      setErr(null);
    }
  }, [open]);
  const body = () => ({
    days: (dir === 'later' ? 1 : -1) * Math.abs(Math.trunc(Number(days) || 0)),
    from: from || null,
    assignee_id: who || null,
    label_id: lab || null,
    include_done: withDone,
  });
  const changed = () => setPreview(null);
  const runPreview = async () => {
    try {
      setErr(null);
      setPreview(await api.post<ShiftOutcome>(`/api/schedule/projects/${project.id}/shift/preview`, body()));
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    }
  };
  return (
    <dialog ref={ref} className="dialog sched-shift" onClose={onClose} aria-labelledby="h-shift">
      <form onSubmit={async (e) => {
        e.preventDefault();
        if (!preview) {
          await runPreview();
          return;
        }
        // Send the previewed list: if the plan changed since, the server
        // refuses and the dialog shows the new preview instead.
        const expect = preview.moved.map((m) => ({ id: m.id, new_start: m.new_start, new_end: m.new_end }));
        let out: ShiftOutcome;
        try {
          out = await api.post<ShiftOutcome>(`/api/schedule/projects/${project.id}/shift`, { ...body(), expect });
        } catch (e) {
          const msg = e instanceof Error ? e.message : String(e);
          if (e instanceof ApiError && e.status === 409) {
            await runPreview();
          }
          setErr(msg);
          return;
        }
        setError(null);
        refresh();
        onDone(out);
        onClose();
      }}>
        <h2 id="h-shift">Shift tasks in {project.key}</h2>
        <p className="muted small">Moves the open tasks you pick by working days, skipping weekends and holidays. You see the full list, with the tasks their links push, before anything changes. It applies as one change with one undo.</p>
        <div className="grid">
          <label className="field"><span>Working days</span><input type="number" min={1} max={730} required value={days} onChange={(e) => { setDays(e.target.value); changed(); }} /></label>
          <div className="field"><span id="shift-dir">Direction</span>
            <div role="radiogroup" aria-labelledby="shift-dir" className="seg">
              {(['later', 'earlier'] as const).map((d) => (
                <button key={d} type="button" role="radio" aria-checked={dir === d} className={dir === d ? 'on' : ''} onClick={() => { setDir(d); changed(); }}>{d === 'later' ? 'Later' : 'Earlier'}</button>
              ))}
            </div>
          </div>
          <label className="field"><span>Only tasks starting on or after</span><input type="date" value={from} onChange={(e) => { setFrom(e.target.value); changed(); }} /></label>
          <label className="field"><span>Assigned to</span>
            <select value={who} onChange={(e) => { setWho(e.target.value); changed(); }}>
              <option value="">Anyone</option>
              <option value="none">Not assigned</option>
              {data.people.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
            </select>
          </label>
          <label className="field"><span>Label</span>
            <select value={lab} onChange={(e) => { setLab(e.target.value); changed(); }}>
              <option value="">Any label</option>
              {labels.filter((l) => !l.deleted_at).map((l) => <option key={l.id} value={l.id}>{l.name}</option>)}
            </select>
          </label>
          <label className="check check-field"><input type="checkbox" checked={withDone} onChange={(e) => { setWithDone(e.target.checked); changed(); }} />Finished tasks too</label>
        </div>
        {err && <p className="error-text" role="alert">{err}</p>}
        {preview && (
          <div className="sched-preview" aria-live="polite">
            <p><strong>{plural(preview.moved.length, 'task')} will move:</strong> {plural(preview.shifted, 'picked task')}, {plural(preview.pushed, 'pushed by a dependency', 'pushed by dependencies')}.
              {!preview.auto_schedule && (preview.pushed > 0
                ? ` Auto-schedule is off in ${project.key}, so its tasks are not pushed; the pushed tasks are in projects with auto-schedule on.`
                : ` Auto-schedule is off in ${project.key}, so its tasks are not pushed.`)}
              {preview.conflicts_after > 0 && ` Afterwards ${plural(preview.conflicts_after, 'task')} will start before the task it waits for.`}
            </p>
            {preview.moved.length > 0 ? (
              <div className="table-wrap"><table className="sched-table">
                <thead><tr><th>Task</th><th>Now</th><th>After</th><th>Why</th></tr></thead>
                <tbody>{preview.moved.map((m) => (
                  <tr key={m.id}><td><span className="mono">{m.key}</span> {m.title}</td>
                    <td className="date">{label(m.old_start ?? m.old_end)}{m.old_end && m.old_end !== m.old_start ? ` to ${label(m.old_end)}` : ''}</td>
                    <td className="date">{label(m.new_start ?? m.new_end)}{m.new_end && m.new_end !== m.new_start ? ` to ${label(m.new_end)}` : ''}</td>
                    <td>{m.pushed ? 'Pushed by a link' : 'Picked'}</td></tr>
                ))}</tbody>
              </table></div>
            ) : <p className="muted small">No task matches. Change the filters.</p>}
          </div>
        )}
        <div className="row end">
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          {preview ? (
            <>
              <button type="button" className="btn" onClick={runPreview}>Preview again</button>
              <button type="submit" className="btn primary" disabled={preview.moved.length === 0}>Shift {plural(preview.moved.length, 'task')}</button>
            </>
          ) : <button type="submit" className="btn primary">Preview</button>}
        </div>
      </form>
    </dialog>
  );
}
