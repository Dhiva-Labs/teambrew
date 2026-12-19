// The "imported" mark on an event in History (plan, section 5 and M7):
// - Whole-workspace import (moves): sets `imported_at`; shows "imported".
// - Project merge import (M7): also attaches `imported` provenance; shows
//   "Imported by X, originally recorded as Y" (and "(undone)" if undone).
import type { LogEvent } from '../../api';

function day(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
}

export function ImportedMark({ event }: { event: Pick<LogEvent, 'imported_at' | 'imported'> }) {
  if (event.imported) {
    const p = event.imported;
    const on = day(p.imported_at);
    return (
      <span className="mv-imported-wrap">
        <span className="mv-imported" title={`From ${p.source_workspace} on ${on}. ${p.note}`}>
          imported{p.undone ? ' (undone)' : ''}
        </span>
        <span className="muted small mv-imported-note">{p.note}</span>
      </span>
    );
  }
  if (!event.imported_at) return null;
  const on = day(event.imported_at);
  return (
    <span className="mv-imported" title={`Brought in from a desktop workspace on ${on}. Its author and time are the original ones.`}>
      imported
      <span className="sr">, on {on}</span>
    </span>
  );
}
