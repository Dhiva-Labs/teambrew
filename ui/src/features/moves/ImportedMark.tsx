// The "imported" mark on an event in History (plan, section 5): set on every
// event a "Move to a server" import brought in, with its original author and
// time kept. History itself belongs to the team slice; it renders this
// beside the event's "via" chip.
import type { LogEvent } from '../../api';

function day(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
}

export function ImportedMark({ event }: { event: Pick<LogEvent, 'imported_at'> }) {
  if (!event.imported_at) return null;
  const on = day(event.imported_at);
  return (
    <span className="mv-imported" title={`Brought in from a desktop workspace on ${on}. Its author and time are the original ones.`}>
      imported
      <span className="sr">, on {on}</span>
    </span>
  );
}
