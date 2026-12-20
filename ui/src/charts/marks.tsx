// The chart forms Reports uses, as plain SVG: stacked bars (with an
// optional capacity line), horizontal stacked bars, lines, a donut and a
// dumbbell on a date axis. Each takes its data, a title and a summary, and
// renders inside ChartFrame, so each has a legend, keyboard focus on its
// points with a tip, and its numbers as a table.
import { type ReactNode } from 'react';
import { ChartFrame, Legend, type TableData, Tip, type Tone, axisTop, fmt, labelEvery, useRoving, useWidth } from './core';

export type Series = { key: string; name: string; tone: Tone; values: (number | null)[]; dashed?: boolean };

const PAD = { l: 40, r: 12, t: 10, b: 26 };

function YGrid({ top, x0, x1, y0, y1, unit = '' }: { top: number; x0: number; x1: number; y0: number; y1: number; unit?: string }) {
  return (
    <g className="chart-grid" aria-hidden="true">
      {[0, 1, 2, 3, 4].map((i) => {
        const y = y1 - ((y1 - y0) * i) / 4;
        return (
          <g key={i}>
            <line x1={x0} x2={x1} y1={y} y2={y} />
            <text x={x0 - 6} y={y + 4} textAnchor="end">{fmt((top * i) / 4)}{i === 4 ? unit : ''}</text>
          </g>
        );
      })}
    </g>
  );
}

type Common = { title: string; summary?: ReactNode; empty?: string | null; actions?: ReactNode; height?: number; className?: string };

/** Vertical bars, the series stacked in order from the baseline. With
 *  `capacity`, a dashed step line, and any bar above it drawn in the
 *  warning tone (`overTone`) and named "over". */
export function StackedBars({ labels, series, capacity, unit = '', title, summary, empty, actions, height = 220, className, tableLabel = 'Period', onPick, picked, pickHint }: Common & {
  labels: string[];
  series: Series[];
  capacity?: number[];
  unit?: string;
  tableLabel?: string;
  /** Makes each bar a button (click, Enter or Space). */
  onPick?: (i: number) => void;
  picked?: number | null;
  pickHint?: string;
}) {
  const [box, width] = useWidth<HTMLDivElement>();
  const { root, active, point, onKeyDown } = useRoving(labels.length, onPick);
  const totals = labels.map((_, i) => series.reduce((s, x) => s + (x.values[i] ?? 0), 0));
  const top = axisTop([...totals, ...(capacity ?? [])]);
  const [x0, x1, y0, y1] = [PAD.l, width - PAD.r, PAD.t, height - PAD.b];
  const step = (x1 - x0) / Math.max(1, labels.length);
  const bw = Math.max(3, Math.min(40, step * 0.68));
  const y = (v: number) => y1 - ((y1 - y0) * v) / top;
  const every = labelEvery(labels.length, x1 - x0);
  const over = (i: number) => !!capacity && totals[i] > capacity[i] + 1e-9;
  const table: TableData = {
    columns: [tableLabel, ...series.map((s) => s.name), ...(capacity ? ['Capacity', 'Over'] : ['Total'])],
    rows: labels.map((l, i) => [
      l,
      ...series.map((s) => fmt(s.values[i] ?? 0)),
      ...(capacity ? [fmt(capacity[i]), over(i) ? `Yes, by ${fmt(totals[i] - capacity[i])}${unit}` : 'No'] : [fmt(totals[i])]),
    ]),
  };
  const legend = [
    ...series.map((s) => ({ name: s.name, tone: s.tone })),
    ...(capacity ? [{ name: 'Over capacity', tone: 'over' as Tone }, { name: 'Capacity', tone: 'capacity' as Tone, line: true, dashed: true }] : []),
  ];
  const describe = (i: number) =>
    `${labels[i]}: ${series.map((s) => `${s.name} ${fmt(s.values[i] ?? 0)}${unit}`).join(', ')}${capacity ? `; capacity ${fmt(capacity[i])}${unit}${over(i) ? ', over' : ''}` : `; total ${fmt(totals[i])}`}`;
  return (
    <ChartFrame title={title} summary={summary} legend={<Legend items={legend} />} table={table} empty={empty} actions={actions} className={className}>
      <div className="chart-plot" ref={box}>
        <svg ref={root} width={width} height={height} viewBox={`0 0 ${width} ${height}`} onKeyDown={onKeyDown} role="group" aria-label={`${title}. Use the arrow keys to move between bars${onPick ? ', and Enter to choose one' : ''}.`}>
          <YGrid top={top} x0={x0} x1={x1} y0={y0} y1={y1} unit={unit} />
          {labels.map((l, i) => {
            const cx = x0 + step * (i + 0.5);
            let acc = 0;
            return (
              <g key={i} className={`chart-col${active === i ? ' on' : ''}${picked === i ? ' picked' : ''}`} {...point(i, `${describe(i)}${picked === i ? ', selected' : ''}${pickHint ? `. ${pickHint}` : ''}`)}>
                <rect className="chart-hit" x={cx - step / 2} y={y0} width={step} height={y1 - y0} />
                {series.map((s) => {
                  const v = s.values[i] ?? 0;
                  if (v <= 0) return null;
                  const yTop = y(acc + v);
                  const h = y(acc) - yTop;
                  acc += v;
                  const tone = capacity && over(i) ? 'over' : s.tone;
                  return <rect key={s.key} className={`chart-bar tone-${tone}`} x={cx - bw / 2} y={yTop} width={bw} height={Math.max(0, h - 1)} rx={Math.min(3, bw / 4)} />;
                })}
                {i % every === 0 && <text className="chart-x" x={cx} y={y1 + 16} textAnchor="middle">{l}</text>}
              </g>
            );
          })}
          {capacity && (
            <path className="chart-line tone-capacity dashed" d={capacity.map((c, i) => `${i ? 'L' : 'M'}${x0 + step * i},${y(c)} H${x0 + step * (i + 1)}`).join(' ')} />
          )}
          <line className="chart-axis" x1={x0} x2={x1} y1={y1} y2={y1} />
        </svg>
        {active !== null && (
          <Tip x={x0 + step * (active + 0.5)} y={y(totals[active])} width={width}>
            <strong>{labels[active]}</strong>
            {series.map((s) => <span key={s.key}>{s.name}: {fmt(s.values[active] ?? 0)}{unit}</span>)}
            {capacity ? <span>Capacity: {fmt(capacity[active])}{unit}{over(active) ? ' (over)' : ''}</span> : <span>Total: {fmt(totals[active])}</span>}
          </Tip>
        )}
      </div>
    </ChartFrame>
  );
}

/** One horizontal bar per row, the series stacked left to right. */
export function HBars({ rows, series, title, summary, empty, actions, className, rowLabel = 'Name', rowHeight = 26 }: Common & {
  rows: { label: string; values: number[] }[];
  series: { key: string; name: string; tone: Tone }[];
  rowLabel?: string;
  rowHeight?: number;
}) {
  const [box, width] = useWidth<HTMLDivElement>();
  const { root, active, point, onKeyDown } = useRoving(rows.length);
  const totals = rows.map((r) => r.values.reduce((a, b) => a + b, 0));
  const top = axisTop(totals);
  const labelW = Math.min(170, Math.max(90, width * 0.28));
  const [x0, x1] = [labelW, width - 36];
  const rowH = rowHeight;
  const height = rows.length * rowH + 8;
  const x = (v: number) => ((x1 - x0) * v) / top;
  const table: TableData = { columns: [rowLabel, ...series.map((s) => s.name), 'Total'], rows: rows.map((r, i) => [r.label, ...r.values.map(fmt), fmt(totals[i])]) };
  const describe = (i: number) => `${rows[i].label}: ${fmt(totals[i])} in all; ${series.map((s, j) => `${s.name} ${fmt(rows[i].values[j])}`).join(', ')}`;
  return (
    <ChartFrame title={title} summary={summary} legend={<Legend items={series} />} table={table} empty={empty} actions={actions} className={className}>
      <div className="chart-plot" ref={box}>
        <svg ref={root} width={width} height={height} viewBox={`0 0 ${width} ${height}`} onKeyDown={onKeyDown} role="group" aria-label={`${title}. Use the arrow keys to move between rows.`}>
          {rows.map((r, i) => {
            const yy = 4 + i * rowH;
            let acc = 0;
            return (
              <g key={r.label + i} className={`chart-col${active === i ? ' on' : ''}`} {...point(i, describe(i))}>
                <rect className="chart-hit" x={0} y={yy} width={width} height={rowH} />
                <text className="chart-y" x={x0 - 8} y={yy + Math.min(28, rowH - 8) / 2 + 8} textAnchor="end">{r.label.length > 24 ? `${r.label.slice(0, 23)}…` : r.label}</text>
                {r.values.map((v, j) => {
                  if (v <= 0) return null;
                  const at = x0 + x(acc);
                  acc += v;
                  return <rect key={j} className={`chart-bar tone-${series[j].tone}`} x={at} y={yy + 4} width={Math.max(1, x(v) - 1)} height={Math.min(28, rowH - 8)} rx={3} />;
                })}
                <text className="chart-val" x={x0 + x(totals[i]) + 6} y={yy + Math.min(28, rowH - 8) / 2 + 8}>{fmt(totals[i])}</text>
              </g>
            );
          })}
        </svg>
        {active !== null && (
          <Tip x={x0 + x(totals[active])} y={4 + active * rowH} width={width}>
            <strong>{rows[active].label}</strong>
            {series.map((s, j) => <span key={s.key}>{s.name}: {fmt(rows[active].values[j])}</span>)}
          </Tip>
        )}
      </div>
    </ChartFrame>
  );
}

/** Lines over the same x labels; null values break the line (no data). */
export function Lines({ labels, series, unit = '', title, summary, empty, actions, height = 220, className, tableLabel = 'Date' }: Common & {
  labels: string[];
  series: Series[];
  unit?: string;
  tableLabel?: string;
}) {
  const [box, width] = useWidth<HTMLDivElement>();
  const { root, active, point, onKeyDown } = useRoving(labels.length);
  const top = axisTop(series.flatMap((s) => s.values.filter((v): v is number => v !== null)));
  const [x0, x1, y0, y1] = [PAD.l, width - PAD.r, PAD.t, height - PAD.b];
  const n = labels.length;
  const x = (i: number) => (n <= 1 ? (x0 + x1) / 2 : x0 + ((x1 - x0) * i) / (n - 1));
  const y = (v: number) => y1 - ((y1 - y0) * v) / top;
  const every = labelEvery(n, x1 - x0, 64);
  const path = (vals: (number | null)[]) => {
    let d = '';
    let pen = false;
    vals.forEach((v, i) => {
      if (v === null) {
        pen = false;
        return;
      }
      d += `${pen ? 'L' : 'M'}${x(i).toFixed(1)},${y(v).toFixed(1)} `;
      pen = true;
    });
    return d;
  };
  const show = (v: number | null) => (v === null ? 'no data' : `${fmt(v)}${unit}`);
  const table: TableData = { columns: [tableLabel, ...series.map((s) => s.name)], rows: labels.map((l, i) => [l, ...series.map((s) => show(s.values[i]))]) };
  const describe = (i: number) => `${labels[i]}: ${series.map((s) => `${s.name} ${show(s.values[i])}`).join(', ')}`;
  const step = n > 1 ? (x1 - x0) / (n - 1) : x1 - x0;
  return (
    <ChartFrame title={title} summary={summary} legend={<Legend items={series.map((s) => ({ name: s.name, tone: s.tone, line: true, dashed: s.dashed }))} />} table={table} empty={empty} actions={actions} className={className}>
      <div className="chart-plot" ref={box}>
        <svg ref={root} width={width} height={height} viewBox={`0 0 ${width} ${height}`} onKeyDown={onKeyDown} role="group" aria-label={`${title}. Use the arrow keys to move along the dates.`}>
          <YGrid top={top} x0={x0} x1={x1} y0={y0} y1={y1} unit={unit} />
          {active !== null && <line className="chart-cross" x1={x(active)} x2={x(active)} y1={y0} y2={y1} />}
          {series.map((s) => <path key={s.key} className={`chart-line tone-${s.tone}${s.dashed ? ' dashed' : ''}`} d={path(s.values)} />)}
          {labels.map((l, i) => (
            <g key={i} className={`chart-col${active === i ? ' on' : ''}`} {...point(i, describe(i))}>
              <rect className="chart-hit" x={x(i) - step / 2} y={y0} width={step} height={y1 - y0} />
              {active === i && series.map((s) => s.values[i] !== null && <circle key={s.key} className={`chart-dot tone-${s.tone}`} cx={x(i)} cy={y(s.values[i] as number)} r={4.5} />)}
              {i % every === 0 && <text className="chart-x" x={x(i)} y={y1 + 16} textAnchor={i === 0 ? 'start' : 'middle'}>{l}</text>}
            </g>
          ))}
          <line className="chart-axis" x1={x0} x2={x1} y1={y1} y2={y1} />
        </svg>
        {active !== null && (
          <Tip x={x(active)} y={y0 + 10} width={width}>
            <strong>{labels[active]}</strong>
            {series.map((s) => <span key={s.key}>{s.name}: {show(s.values[active])}</span>)}
          </Tip>
        )}
      </div>
    </ChartFrame>
  );
}

/** Parts of a whole, with a figure in the middle. */
export function Donut({ parts, centre, centreLabel, title, summary, empty, actions, className, side }: Common & {
  parts: { key: string; name: string; tone: Tone; value: number }[];
  centre: string;
  centreLabel: string;
  side?: ReactNode;
}) {
  const { root, active, point, onKeyDown } = useRoving(parts.length);
  const sum = parts.reduce((a, p) => a + p.value, 0);
  const [r, sw, size] = [62, 20, 160];
  const circ = 2 * Math.PI * r;
  const table: TableData = { columns: ['Result', 'Tasks', 'Share'], rows: parts.map((p) => [p.name, p.value, sum ? `${Math.round((p.value / sum) * 100)}%` : '–']) };
  let at = 0;
  return (
    <ChartFrame title={title} summary={summary} table={table} empty={empty ?? (sum === 0 ? 'Nothing finished in this period yet.' : null)} actions={actions} className={className}>
      <div className="chart-donut">
        <svg ref={root} width={size} height={size} viewBox={`0 0 ${size} ${size}`} onKeyDown={onKeyDown} role="group" aria-label={`${title}. Use the arrow keys to move between parts.`}>
          <circle cx={size / 2} cy={size / 2} r={r} className="chart-ring" strokeWidth={sw} fill="none" />
          {parts.map((p, i) => {
            const len = sum ? (circ * p.value) / sum : 0;
            const off = at;
            at += len;
            if (p.value <= 0) return null;
            return (
              <circle key={p.key} cx={size / 2} cy={size / 2} r={r} fill="none" strokeWidth={active === i ? sw + 6 : sw}
                className={`chart-arc tone-${p.tone}`} strokeDasharray={`${Math.max(0.5, len - 2)} ${circ}`} strokeDashoffset={-off}
                transform={`rotate(-90 ${size / 2} ${size / 2})`}
                {...point(i, `${p.name}: ${p.value} of ${sum} (${Math.round((p.value / sum) * 100)}%)`)} />
            );
          })}
          <text x={size / 2} y={size / 2 + 4} textAnchor="middle" className="chart-centre">{centre}</text>
          <text x={size / 2} y={size / 2 + 22} textAnchor="middle" className="chart-centre-label">{centreLabel}</text>
        </svg>
        <ul className="chart-parts">
          {parts.map((p, i) => (
            <li key={p.key} className={active === i ? 'on' : ''}>
              <span className={`chart-key tone-${p.tone}`} aria-hidden="true" />
              <span>{p.name}</span>
              <strong>{p.value}</strong>
              <span className="muted small">{sum ? `${Math.round((p.value / sum) * 100)}%` : ''}</span>
            </li>
          ))}
          {side}
        </ul>
      </div>
    </ChartFrame>
  );
}

export type DumbbellRow = { label: string; baseline: string | null; planned: string | null; actual: string | null; note?: string };

function day(s: string): number {
  const [y, m, d] = s.slice(0, 10).split('-').map(Number);
  return Date.UTC(y, m - 1, d) / 86_400_000;
}

function dayText(n: number): string {
  return new Date(n * 86_400_000).toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric', timeZone: 'UTC' });
}

/** Per row, three dates on one axis: baseline (hollow), planned (filled,
 *  joined to the baseline; the join in the warning tone when the plan
 *  moved later) and the actual finish (a diamond). */
export function Dumbbell({ rows, title, summary, empty, actions, className }: Common & { rows: DumbbellRow[] }) {
  const [box, width] = useWidth<HTMLDivElement>();
  const { root, active, point, onKeyDown } = useRoving(rows.length);
  const all = rows.flatMap((r) => [r.baseline, r.planned, r.actual]).filter((d): d is string => !!d).map(day);
  const min = Math.min(...all);
  const max = Math.max(...all);
  const span = Math.max(1, max - min);
  const labelW = Math.min(190, Math.max(100, width * 0.26));
  const [x0, x1] = [labelW, width - 18];
  const rowH = 28;
  const height = rows.length * rowH + 30;
  const x = (d: string) => x0 + ((x1 - x0) * (day(d) - min)) / span;
  const show = (d: string | null) => (d ? dayText(day(d)) : '–');
  const table: TableData = { columns: ['Project', 'Baseline end', 'Planned end', 'Finished', 'Moved'], rows: rows.map((r) => [r.label, show(r.baseline), show(r.planned), r.actual ? show(r.actual) : 'Not yet', r.note ?? '']) };
  const describe = (r: DumbbellRow) => `${r.label}: baseline ${show(r.baseline)}, planned ${show(r.planned)}, ${r.actual ? `finished ${show(r.actual)}` : 'not finished'}${r.note ? `; ${r.note}` : ''}`;
  return (
    <ChartFrame title={title} summary={summary} table={table} empty={empty ?? (all.length === 0 ? 'No project has planned dates yet.' : null)} actions={actions} className={className}
      legend={<Legend items={[{ name: 'Baseline end', tone: 'baseline' }, { name: 'Planned end', tone: 'planned' }, { name: 'Finished', tone: 'actual' }]} />}>
      <div className="chart-plot" ref={box}>
        <svg ref={root} width={width} height={height} viewBox={`0 0 ${width} ${height}`} onKeyDown={onKeyDown} role="group" aria-label={`${title}. Use the arrow keys to move between projects.`}>
          {rows.map((r, i) => {
            const yy = 14 + i * rowH;
            const b = r.baseline ? x(r.baseline) : null;
            const p = r.planned ? x(r.planned) : null;
            const a = r.actual ? x(r.actual) : null;
            return (
              <g key={r.label + i} className={`chart-col${active === i ? ' on' : ''}`} {...point(i, describe(r))}>
                <rect className="chart-hit" x={0} y={yy - rowH / 2} width={width} height={rowH} />
                <text className="chart-y" x={x0 - 10} y={yy + 4} textAnchor="end">{r.label.length > 26 ? `${r.label.slice(0, 25)}…` : r.label}</text>
                <line className="chart-track" x1={x0} x2={x1} y1={yy} y2={yy} />
                {b !== null && p !== null && <line className={`chart-join tone-${p > b ? 'late' : 'planned'}`} x1={b} x2={p} y1={yy} y2={yy} />}
                {b !== null && <circle className="chart-dot hollow tone-baseline" cx={b} cy={yy} r={5.5} />}
                {p !== null && <circle className="chart-dot tone-planned" cx={p} cy={yy} r={5.5} />}
                {a !== null && <rect className="chart-dot tone-actual" x={a - 5} y={yy - 5} width={10} height={10} transform={`rotate(45 ${a} ${yy})`} />}
              </g>
            );
          })}
          {all.length > 0 && (
            <g className="chart-grid" aria-hidden="true">
              <text x={x0} y={height - 6}>{dayText(min)}</text>
              <text x={x1} y={height - 6} textAnchor="end">{dayText(max)}</text>
            </g>
          )}
        </svg>
        {active !== null && (
          <Tip x={rows[active].planned ? x(rows[active].planned!) : x0} y={14 + active * rowH} width={width}>
            <strong>{rows[active].label}</strong>
            <span>Baseline end: {show(rows[active].baseline)}</span>
            <span>Planned end: {show(rows[active].planned)}</span>
            <span>Finished: {rows[active].actual ? show(rows[active].actual) : 'not yet'}</span>
            {rows[active].note && <span>{rows[active].note}</span>}
          </Tip>
        )}
      </div>
    </ChartFrame>
  );
}
