// "Revert event N" and "Revert batch" (plan, section 5 and D22). The first
// click asks the server without confirming; if anything changed since the
// event, it shows what and waits for "Revert anyway".
import { useState } from 'react';
import { api } from '../../api';
import { Icon, icons } from '../../components/bits';
import { fieldName, showValue, type Names } from '../../format';
import { useAct } from '../../store';
import type { Conflict, PersonRow, RevertOutcome } from './types';

function valueText(c: Conflict, v: unknown, names: Names, people: Map<string, PersonRow>, projectId: string | null): string {
  if (v === 'deleted') return 'deleted';
  if (c.field === 'assignee_id' || c.field === 'author_id' || c.field === 'lead_id')
    return v ? people.get(String(v))?.name ?? 'someone' : 'nobody';
  return showValue(c.field ?? '', v, names, projectId) ?? 'none';
}

function conflictText(c: Conflict, names: Names, people: Map<string, PersonRow>, projectId: string | null): string {
  if (c.reason && !c.changed_in && !c.changed_by) {
    if (c.added_since) return `${c.added_since} ${c.entity_type}(s) ${c.reason}.`;
    const fields = c.fields?.map(fieldName).join(', ') ?? (c.field ? fieldName(c.field) : null);
    return `${c.entity_type}${fields ? ` (${fields})` : ''}: ${c.reason}.`;
  }
  const field = c.field ?? 'value';
  const who = c.changed_by ?? 'Someone';
  if (field === 'subtask') {
    // A subtask that is not part of this revert, deleted with its parent.
    const sub = [c.entity_key, typeof c.current === 'string' ? c.current : null].filter(Boolean).join(' ') || 'A subtask';
    const last = c.changed_in ? ` ${who} last changed it in event ${c.changed_in}.` : '';
    return `${sub} is a subtask of this task and not part of this revert.${last} Reverting deletes it too.`;
  }
  const what = c.entity_key ? `${c.entity_key}: ` : '';
  const now = valueText({ ...c, field }, c.current, names, people, projectId);
  const back =
    c.restore_to === 'deleted'
      ? 'Reverting deletes it anyway.'
      : `Reverting sets it back to ${valueText({ ...c, field }, c.restore_to, names, people, projectId)}.`;
  return `${what}${fieldName(field)} has changed since this event: ${who} set it to ${now}${c.changed_in ? ` in event ${c.changed_in}` : ''}. ${back}`;
}

export function RevertControl({ eventId, seq, batch, projectId, names, people, strong }: {
  eventId: string;
  seq: number;
  batch: boolean;
  projectId: string | null;
  names: Names;
  people: Map<string, PersonRow>;
  strong?: boolean;
}) {
  const act = useAct();
  const [asking, setAsking] = useState<RevertOutcome | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const label = batch ? 'Revert batch' : `Revert event ${seq}`;
  const warnId = `revert-${eventId}-${batch ? 'b' : 'e'}`;

  const run = async (confirm: boolean) => {
    const out = await act(() => api.post<RevertOutcome>(`/api/events/${eventId}/revert`, { batch, confirm }));
    if (!out) return;
    if (out.reverted) {
      setAsking(null);
      setNote(out.message ?? null);
    } else if (out.conflicts.length > 0) {
      setAsking(out);
    } else {
      setAsking(null);
      setNote(out.message ?? 'Nothing to revert.');
    }
  };

  return (
    <div className="revert">
      <button type="button" className={`btn small${strong ? ' strong' : ''}`} onClick={() => run(false)}
        aria-expanded={asking ? true : undefined} aria-controls={asking ? warnId : undefined}>
        <Icon d={icons.undo} size={14} />
        {label}
      </button>
      {note && <span className="muted small" role="status">{note}</span>}
      {asking && (
        <div id={warnId} className="revert-warn" role="alert">
          <ul>
            {asking.conflicts.map((c, i) => (
              <li key={i}>{conflictText(c, names, people, projectId)}</li>
            ))}
          </ul>
          <div className="row">
            <button type="button" className="btn primary" onClick={() => run(true)}>Revert anyway</button>
            <button type="button" className="btn" onClick={() => setAsking(null)}>Cancel</button>
          </div>
        </div>
      )}
    </div>
  );
}
