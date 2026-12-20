// The pieces every chart shares: its frame (title, summary, legend, the
// "Show table" view that screen readers always get), the width it is
// drawn at, the axis scale, and keyboard focus that moves between points
// with the arrow keys (one tab stop per chart).
import { type KeyboardEvent, type ReactNode, type RefObject, useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';

/** The colour roles a mark can take; charts.css gives each a light and a
 *  dark value. Identity colours for series, plus warning for over. */
export type Tone = 'ontime' | 'late' | 'nodate' | 'planned' | 'over' | 'scope' | 'done' | 'baseline' | 'actual' | 'capacity';

export type TableData = { columns: string[]; rows: (string | number)[][] };

/** A round top for an axis that holds `max`. */
export function niceMax(max: number): number {
  if (!(max > 0)) return 1;
  const mag = 10 ** Math.floor(Math.log10(max));
  for (const m of [1, 2, 2.5, 5, 10]) if (m * mag >= max) return m * mag;
  return 10 * mag;
}

/** An axis top for counts: whole numbers at each of the four gridlines. */
export function countMax(max: number): number {
  return Math.max(4, Math.ceil(niceMax(max) / 4) * 4);
}

/** The axis top: whole steps when every value is a whole number. */
export function axisTop(values: number[]): number {
  const max = Math.max(0, ...values);
  return values.every((v) => Number.isInteger(v)) ? countMax(max) : niceMax(max);
}

export function fmt(v: number): string {
  return Number.isInteger(v) ? String(v) : v.toFixed(1);
}

/** The width an element is drawn at, kept up to date. */
export function useWidth<T extends HTMLElement>(fallback = 640): [RefObject<T | null>, number] {
  const ref = useRef<T>(null);
  const [w, setW] = useState(fallback);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const read = () => setW(Math.max(240, Math.round(el.getBoundingClientRect().width)));
    read();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(read);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, w];
}

/** Arrow-key focus across a chart's points: one tab stop, then Left/Right
 *  (or Up/Down), Home and End. Returns the props for each point and which
 *  one is active (focused or hovered). */
export function useRoving(count: number, onPick?: (i: number) => void) {
  const [active, setActive] = useState<number | null>(null);
  const [stop, setStop] = useState(0);
  const root = useRef<SVGSVGElement>(null);
  useEffect(() => {
    if (stop >= count) setStop(Math.max(0, count - 1));
  }, [count, stop]);
  const focusAt = useCallback((i: number) => {
    const el = root.current?.querySelector<SVGElement>(`[data-i="${i}"]`);
    el?.focus();
  }, []);
  const onKeyDown = (e: KeyboardEvent) => {
    const raw = (e.target as Element).getAttribute?.('data-i');
    if (raw === null || raw === undefined) return;
    const at = Number(raw);
    let next: number | null = null;
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown') next = Math.min(count - 1, at + 1);
    else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') next = Math.max(0, at - 1);
    else if (e.key === 'Home') next = 0;
    else if (e.key === 'End') next = count - 1;
    else if ((e.key === 'Enter' || e.key === ' ') && onPick) {
      e.preventDefault();
      onPick(at);
      return;
    } else if (e.key === 'Escape') {
      (e.target as SVGElement).blur();
      setActive(null);
      return;
    }
    if (next === null) return;
    e.preventDefault();
    focusAt(next);
  };
  const point = (i: number, label: string) => ({
    'data-i': i,
    tabIndex: i === stop ? 0 : -1,
    role: onPick ? 'button' : 'img',
    'aria-label': label,
    focusable: 'true' as const,
    onFocus: () => {
      setActive(i);
      setStop(i);
    },
    onBlur: () => setActive((a) => (a === i ? null : a)),
    onMouseEnter: () => setActive(i),
    ...(onPick ? { onClick: () => onPick(i), style: { cursor: 'pointer' } } : {}),
    onMouseLeave: () => setActive((a) => (a === i ? null : a)),
  });
  return { root, active, point, onKeyDown };
}

export function Legend({ items }: { items: { name: string; tone: Tone; dashed?: boolean; line?: boolean }[] }) {
  if (items.length < 2) return null;
  return (
    <ul className="chart-legend" aria-hidden="true">
      {items.map((it) => (
        <li key={it.name}>
          <span className={`chart-key ${it.line ? 'line' : ''} ${it.dashed ? 'dashed' : ''} tone-${it.tone}`} />
          {it.name}
        </li>
      ))}
    </ul>
  );
}

/** A floating note beside the active point, inside the plot. */
export function Tip({ x, y, width, children }: { x: number; y: number; width: number; children: ReactNode }) {
  const left = Math.min(Math.max(8, x + 12), width - 200);
  return (
    <div className="chart-tip" style={{ left, top: Math.max(0, y - 10) }} aria-hidden="true">
      {children}
    </div>
  );
}

/** A chart's frame: title, one-line summary, legend, the plot, and its
 *  numbers as a table (visible on "Show table"; always there for screen
 *  readers). With `empty`, the plot gives way to that message. */
export function ChartFrame({ title, summary, legend, table, empty, actions, children, className = '' }: {
  title: string;
  summary?: ReactNode;
  legend?: ReactNode;
  table: TableData;
  empty?: string | null;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  const id = useId();
  const [open, setOpen] = useState(false);
  return (
    <figure className={`chart ${className}`} aria-labelledby={`${id}-t`}>
      <div className="chart-head">
        <h3 id={`${id}-t`}>{title}</h3>
        {actions}
        <button type="button" className="link-btn small chart-table-btn no-print" aria-expanded={open} aria-controls={`${id}-tbl`} onClick={() => setOpen(!open)}>
          {open ? 'Hide table' : 'Show table'}
        </button>
      </div>
      {summary && <p className="chart-summary">{summary}</p>}
      {empty ? <p className="chart-empty muted">{empty}</p> : (
        <>
          {legend}
          {children}
        </>
      )}
      <div id={`${id}-tbl`} className={open ? 'chart-table table-wrap' : 'sr'}>
        <table className="tasks">
          <caption className="sr">{title}</caption>
          <thead>
            <tr>{table.columns.map((c, i) => <th key={i} scope="col">{c}</th>)}</tr>
          </thead>
          <tbody>
            {table.rows.map((r, i) => (
              <tr key={i}>
                {r.map((v, j) => (j === 0 ? <th key={j} scope="row">{v}</th> : <td key={j} className="num">{v}</td>))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </figure>
  );
}

/** Which x labels to print so they never collide. */
export function labelEvery(count: number, width: number, minGap = 56): number {
  return Math.max(1, Math.ceil(count / Math.max(1, Math.floor(width / minGap))));
}
