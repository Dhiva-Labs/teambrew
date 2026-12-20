// Who reviews a task, whether it is blocked, the lead's Nudge, and "Ask the
// lead" for a change someone may not make themselves.
import { useState } from 'react';
import { api, type Task } from '../../api';
import { useAct, useFetch, useStore } from '../../store';
import { relativeTime } from './time';
import type { AccessRequest, Members, PersonRow } from './types';

/** Offered where a change was refused: sends it to the lead to approve. */
export function AskLead({ taskId, kind, payload, summary, why, onDone }: {
  taskId: string;
  kind: 'assign' | 'move';
  payload: Record<string, unknown>;
  summary: string;
  why: string;
  onDone: () => void;
}) {
  const act = useAct();
  const [note, setNote] = useState('');
  const [sent, setSent] = useState(false);
  if (sent)
    return (
      <div className="ask-lead sent" role="status">
        Sent to the lead. You'll get a notification when they decide.
        <button type="button" className="btn small" onClick={onDone}>OK</button>
      </div>
    );
  return (
    <div className="ask-lead" role="alert">
      <p className="small">{why}</p>
      <label className="sr" htmlFor={`ask-note-${taskId}`}>A note for the lead (optional)</label>
      <input id={`ask-note-${taskId}`} value={note} maxLength={500} placeholder="Why (optional)"
        onChange={(e) => setNote(e.target.value)} />
      <div className="inline">
        <button type="button" className="btn small primary" onClick={async () => {
          const r = await act(() => api.post('/api/team/requests', { kind, task: taskId, payload, note: note || null }));
          if (r) setSent(true);
        }}>
          Ask the lead: {summary}
        </button>
        <button type="button" className="btn small" onClick={onDone}>Cancel</button>
      </div>
    </div>
  );
}

const REVIEW_TEXT: Record<string, string> = {
  ready: 'Ready for review',
  approved: 'Approved',
  changes: 'Changes asked for',
};

export function TaskResponsibility({ task, people }: {
  task: Task;
  people: { live: PersonRow[]; byId: Map<string, PersonRow> };
}) {
  const { app } = useStore();
  const act = useAct();
  const me = app?.me?.id;
  const { live, byId } = people;
  const { data: members } = useFetch<Members>(`/api/team/projects/${task.project_id}/members`);
  const { data: requests } = useFetch<AccessRequest[]>(`/api/team/tasks/${task.id}/requests`);
  const [blocking, setBlocking] = useState(false);
  const [reason, setReason] = useState('');
  const [nudged, setNudged] = useState(false);
  const disabled = !!task.deleted_at;
  const isLead = !!members?.can_edit;
  const isReviewer = !!me && task.reviewer_id === me;
  const reviewer = task.reviewer_id ? byId.get(task.reviewer_id) : undefined;
  const patch = (body: Record<string, unknown>) => act(() => api.patch<Task>(`/api/tasks/${task.id}`, body));

  return (
    <div className="responsibility">
      <div className="grid">
        <label className="field">
          <span>Reviewer</span>
          <select aria-label="Reviewer" value={task.reviewer_id ?? ''} disabled={disabled}
            onChange={(e) => patch({ reviewer_id: e.target.value || null })}>
            <option value="">No reviewer</option>
            {reviewer && !live.some((p) => p.id === reviewer.id) && <option value={reviewer.id}>{reviewer.name} (removed)</option>}
            {live.map((p) => <option key={p.id} value={p.id}>{p.name}{p.job_title ? ` · ${p.job_title}` : ''}</option>)}
          </select>
        </label>
        <div className="field">
          <span id={`review-${task.id}`}>Review</span>
          <div className="inline" aria-labelledby={`review-${task.id}`}>
            {task.review_state ? (
              <span className={`pill review-${task.review_state}`}>{REVIEW_TEXT[task.review_state]}</span>
            ) : (
              <span className="muted small">{task.reviewer_id ? 'Not asked for yet' : 'Pick a reviewer to ask for one'}</span>
            )}
            {!disabled && task.reviewer_id && task.review_state !== 'ready' && task.review_state !== 'approved' && (
              <button type="button" className="btn small" onClick={() => patch({ review_state: 'ready' })}>Ready for review</button>
            )}
            {!disabled && task.review_state === 'ready' && (isReviewer || isLead) && (
              <>
                <button type="button" className="btn small primary" onClick={() => patch({ review_state: 'approved' })}>Approve</button>
                <button type="button" className="btn small" onClick={() => patch({ review_state: 'changes' })}>Ask for changes</button>
              </>
            )}
          </div>
        </div>
      </div>

      <div className="blocked-row">
        {task.blocked_reason ? (
          <div className="banner warn blocked" role="status">
            <span className="grow"><strong>Blocked:</strong> {task.blocked_reason}</span>
            {!disabled && <button type="button" className="btn small" onClick={() => patch({ blocked_reason: null })}>Unblock</button>}
          </div>
        ) : blocking ? (
          <form className="inline" onSubmit={async (e) => {
            e.preventDefault();
            if (!reason.trim()) return;
            const ok = await patch({ blocked_reason: reason });
            if (ok) { setBlocking(false); setReason(''); }
          }}>
            <label className="sr" htmlFor={`block-${task.id}`}>What is it waiting on?</label>
            <input id={`block-${task.id}`} autoFocus value={reason} maxLength={500} placeholder="What is it waiting on?"
              onChange={(e) => setReason(e.target.value)} />
            <button type="submit" className="btn small primary">Mark blocked</button>
            <button type="button" className="btn small" onClick={() => setBlocking(false)}>Cancel</button>
          </form>
        ) : (
          !disabled && <button type="button" className="btn small" onClick={() => setBlocking(true)}>Flag as blocked</button>
        )}
        {!disabled && isLead && task.assignee_id && task.assignee_id !== me && (
          <button type="button" className="btn small" disabled={nudged} onClick={async () => {
            const r = await act(() => api.post(`/api/team/tasks/${task.id}/nudge`, {}));
            if (r) setNudged(true);
          }}>
            {nudged ? 'Nudged' : `Nudge ${byId.get(task.assignee_id)?.name ?? 'them'}`}
          </button>
        )}
      </div>

      {requests && requests.length > 0 && (
        <ul className="plain-list request-history small" aria-label="Requests about this task">
          {requests.map((r) => (
            <li key={r.id}>
              <span>{r.requested_by_name ?? 'Someone'} asked: {r.summary}</span>
              <span className="muted">
                {r.status === 'open' ? ' · waiting for the lead' : ` · ${r.status}${r.decided_by_name ? ` by ${r.decided_by_name}` : ''}`}
                {' · '}{relativeTime(r.created_at)}
              </span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
