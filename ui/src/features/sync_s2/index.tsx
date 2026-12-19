// Offline edits (S2; docs/dev/SYNC.md, 12.5 and 12.9): the "Changes to
// review" panel, the header badge and the pending badge. Served by a copy
// view's listener under /api/sync/view/. Exported for the integration wave,
// which mounts <ChangesToReview /> at /review in the copy view, puts
// <SyncHeader /> in the shell's top bar and <PendingBadge /> on task rows.
import { useCallback, useEffect, useState } from 'react';
import './styles.css';

export type HoldItem = {
  entity: string;
  key: string | null;
  field: string;
  base: unknown;
  mine: unknown;
  theirs: unknown;
  by: { id: string; name: string } | null;
  at: string | null;
};

export type Move = { task_id: string; key: string | null; planned_start: [string | null, string | null]; planned_end: [string | null, string | null] };
export type Preview = { preview_hash: string; moves: Move[]; count: number };

export type Hold = {
  id: string;
  group_id: string;
  kind: 'field' | 'push_changed' | 'deleted_target';
  created_at: string;
  device: { id: string; name: string };
  cmd: string;
  client_at: string | null;
  project_id: string | null;
  reason: string;
  items: HoldItem[];
  preview: Preview | null;
  actions: string[];
  resolved_at: string | null;
  resolution: string | null;
};

export type Failed = { client_op_id: string; cmd: string; summary: string; reason: string; given_up: boolean; failed_at: string };

export type Review = {
  team: string;
  reachable: boolean;
  needs_decision: Hold[];
  couldnt_apply: Failed[];
  pending: number;
  badge: number;
};

const LABELS: Record<string, string> = {
  apply_mine: 'Apply mine',
  keep_theirs: 'Keep theirs',
  open_task: 'Open task',
  discard: 'Discard',
  restore_and_apply: 'Restore and apply',
  apply_all: 'Apply all',
  apply_without_conflicts: 'Apply the ones without conflicts',
};

async function call<T>(method: string, path: string, body?: unknown): Promise<{ status: number; data: T }> {
  const res = await fetch(path, {
    method,
    headers: { Accept: 'application/json', ...(body === undefined ? {} : { 'Content-Type': 'application/json' }) },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = (await res.json().catch(() => null)) as T;
  return { status: res.status, data };
}

/** The review data, refreshed every 10 s and after each action. */
export function useReview(): { review: Review | null; reload: () => void } {
  const [review, setReview] = useState<Review | null>(null);
  const reload = useCallback(() => {
    call<Review>('GET', '/api/sync/view/review').then((r) => {
      if (r.status === 200) setReview(r.data);
    });
  }, []);
  useEffect(() => {
    reload();
    const t = window.setInterval(reload, 10_000);
    return () => window.clearInterval(t);
  }, [reload]);
  return { review, reload };
}

function show(v: unknown): string {
  if (v === null || v === undefined) return 'none';
  return typeof v === 'string' ? v : JSON.stringify(v);
}

function HoldCard({ hold, online, onDone }: { hold: Hold; online: boolean; onDone: () => void }) {
  const [confirm, setConfirm] = useState<{ resolution: string; preview: Preview } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const resolve = async (resolution: string, hash?: string) => {
    setError(null);
    const r = await call<{ code?: string; error?: string; preview?: Preview; preview_hash?: string }>(
      'POST',
      `/api/sync/view/holds/${hold.id}/resolve`,
      { resolution, confirm: hash ?? null },
    );
    if (r.status === 409 && r.data?.code === 'needs_confirmation' && r.data.preview) {
      setConfirm({ resolution, preview: r.data.preview });
      return;
    }
    if (r.status !== 200) {
      setError(r.data?.error ?? 'That did not work.');
      return;
    }
    setConfirm(null);
    onDone();
  };
  return (
    <li className="review-card" data-hold={hold.id}>
      <p className="review-reason">{hold.reason}</p>
      <p className="muted small">
        {hold.device.name}
        {hold.client_at ? `, edited offline at ${new Date(hold.client_at).toLocaleString()}` : ''}
      </p>
      {hold.items.length > 0 && (
        <table className="review-items">
          <thead>
            <tr><th>Task</th><th>Field</th><th>Before</th><th>Mine</th><th>Theirs</th></tr>
          </thead>
          <tbody>
            {hold.items.map((i) => (
              <tr key={`${i.entity}-${i.field}`}>
                <td>{i.key ?? 'a task'}</td>
                <td>{i.field}</td>
                <td>{show(i.base)}</td>
                <td>{show(i.mine)}</td>
                <td>{show(i.theirs)}{i.by ? ` (${i.by.name})` : ''}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {confirm && (
        <div>
          <p className="small">This moves {confirm.preview.count} tasks:</p>
          <ul className="review-preview">
            {confirm.preview.moves.map((m) => (
              <li key={m.task_id}>{m.key ?? 'a new task'}: {show(m.planned_start[0])} to {show(m.planned_start[1])}</li>
            ))}
          </ul>
          <button type="button" className="btn primary" onClick={() => resolve(confirm.resolution, confirm.preview.preview_hash)}>
            Confirm
          </button>
        </div>
      )}
      <div className="review-actions">
        {hold.actions.filter((a) => a !== 'open_task').map((a) => (
          <button key={a} type="button" className="btn small" disabled={!online} onClick={() => resolve(a)}>
            {LABELS[a] ?? a}
          </button>
        ))}
        {!online && <span className="muted small">Needs a connection</span>}
        {error && <span className="error-text small">{error}</span>}
      </div>
    </li>
  );
}

async function exportPending() {
  const r = await call<{ json: unknown; text: string }>('GET', '/api/sync/view/export-pending');
  if (r.status !== 200) return;
  const blob = new Blob([JSON.stringify(r.data.json, null, 2)], { type: 'application/json' });
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = `crewline-pending-${new Date().toISOString().replace(/[:.]/g, '')}.json`;
  a.click();
  URL.revokeObjectURL(a.href);
}

/** "Changes to review": what needs your decision, and what couldn't be applied. */
export function ChangesToReview() {
  const { review, reload } = useReview();
  if (!review) return <p className="pad muted">Loading changes to review…</p>;
  const dismiss = async (op: string) => {
    await call('POST', `/api/sync/view/failed/${op}/dismiss`);
    reload();
  };
  return (
    <div className="review">
      <section>
        <h2>Needs your decision</h2>
        {review.needs_decision.length === 0 ? (
          <p className="muted small">Nothing is waiting for you.</p>
        ) : (
          <ul className="review-list">
            {review.needs_decision.map((h) => (
              <HoldCard key={h.group_id} hold={h} online={review.reachable} onDone={reload} />
            ))}
          </ul>
        )}
      </section>
      <section>
        <h2>Couldn't be applied</h2>
        {review.couldnt_apply.length === 0 ? (
          <p className="muted small">Nothing failed.</p>
        ) : (
          <ul className="review-list">
            {review.couldnt_apply.map((f) => (
              <li key={f.client_op_id} className="review-card">
                <p className="review-reason">{f.summary}</p>
                <p className="muted small">{f.reason}</p>
                <div className="review-actions">
                  <button type="button" className="btn small" onClick={() => dismiss(f.client_op_id)}>Dismiss</button>
                </div>
              </li>
            ))}
          </ul>
        )}
      </section>
      <div className="review-actions">
        <button type="button" className="btn" onClick={exportPending}>Export pending changes</button>
        {review.pending > 0 && <span className="muted small">{review.pending} waiting to send to {review.team}</span>}
      </div>
    </div>
  );
}

/** The header badge: held plus failed. */
export function SyncHeader() {
  const { review } = useReview();
  if (!review || review.badge === 0) return null;
  return (
    <a className="sync-badge" href="/review" title="Changes to review">
      Changes to review <span className="count">{review.badge}</span>
    </a>
  );
}

let pendingCache: { at: number; entities: Set<string> } | null = null;

async function pendingEntities(): Promise<Set<string>> {
  if (pendingCache && Date.now() - pendingCache.at < 2000) return pendingCache.entities;
  const r = await call<{ entities: string[] }>('GET', '/api/sync/view/pending');
  const entities = new Set(r.status === 200 ? r.data.entities : []);
  pendingCache = { at: Date.now(), entities };
  return entities;
}

/** "pending" on a row a command not yet confirmed touched. */
export function PendingBadge({ taskId, provisionalKey }: { taskId: string; provisionalKey?: string | null }) {
  const [pending, setPending] = useState(false);
  useEffect(() => {
    let live = true;
    pendingEntities().then((s) => {
      if (live) setPending(s.has(`task:${taskId}`));
    });
    return () => {
      live = false;
    };
  }, [taskId]);
  if (!pending && !provisionalKey) return null;
  return (
    <span className="pending-badge" title="Not confirmed by the team yet">
      {provisionalKey ? `${provisionalKey} · pending` : 'pending'}
    </span>
  );
}
