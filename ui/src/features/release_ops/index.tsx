// Release and operations (crates/core/src/features/release_ops): the update
// check's one-line note with its switch (desktop first-launch, server setup
// checklist, and Settings), the notice in the shell when a newer Teambrew is
// out, and each person's reminder and daily digest switches in Settings.
import './styles.css';
import { useEffect, useState } from 'react';
import { api } from '../../api';
import { useFetch, useStore } from '../../store';

export type UpdateStatus = {
  available: boolean;
  reason: string | null;
  channel: 'release' | 'snap' | 'store' | 'source';
  enabled: boolean;
  set_by_environment: boolean;
  running: string;
  last_checked_at: string | null;
  last_error: string | null;
  update: { version: string; notes_url: string | null; security: boolean; published_at: string | null } | null;
  what_it_does: string;
};

export type ReminderPrefs = {
  send_hour: number;
  timezone?: string | null;
  kinds: { kind: 'due_tomorrow' | 'overdue' | 'digest'; label: string; enabled: boolean }[];
  email?: { ready: boolean; address: string | null };
};

function useUpdateStatus(): [UpdateStatus | null, (s: UpdateStatus) => void] {
  const [st, setSt] = useState<UpdateStatus | null>(null);
  useEffect(() => {
    api.get<UpdateStatus>('/api/ops/update-check').then(setSt).catch(() => setSt(null));
  }, []);
  return [st, setSt];
}

/** One line on what the update check does, with its switch. Nothing where
 * the check can't run (snap, Store, builds without the release key). */
export function UpdateCheckNote({ onChange }: { onChange?: (s: UpdateStatus) => void } = {}) {
  const [st, setSt] = useUpdateStatus();
  const [error, setError] = useState<string | null>(null);
  if (!st || !st.available) return null;
  const toggle = (enabled: boolean) =>
    api
      .post<UpdateStatus>('/api/ops/update-check', { enabled })
      .then((s) => {
        setSt(s);
        setError(null);
        onChange?.(s);
      })
      .catch((e: Error) => setError(e.message));
  return (
    <p className="muted small update-check-note">
      <label>
        <input
          type="checkbox"
          checked={st.enabled}
          disabled={st.set_by_environment}
          onChange={(e) => toggle(e.target.checked)}
        />
        <span>Check for updates. {st.what_it_does}</span>
      </label>
      {st.set_by_environment && <span> Set by TEAMBREW_UPDATE_CHECK.</span>}
      {error && <span className="error"> {error}</span>}
    </p>
  );
}

/** "Teambrew 1.2.3 is out", when it is. It only tells: nothing installs. */
export function UpdateNotice() {
  const [st] = useUpdateStatus();
  const u = st?.update;
  if (!st?.enabled || !u) return null;
  return (
    <div className={u.security ? 'update-notice security' : 'update-notice'} role="status">
      <span>
        Teambrew {u.version} is out{u.security ? ' and fixes a security problem' : ''}. This is {st.running}.
      </span>
      {u.notes_url && (
        <a href={u.notes_url} target="_blank" rel="noreferrer">
          What's new
        </a>
      )}
    </div>
  );
}

/** Your own switches: due tomorrow, overdue, and the daily email digest. */
export function ReminderSwitches() {
  const { data: fetched, error: fetchError } = useFetch<ReminderPrefs>('/api/ops/reminders');
  const { refresh } = useStore();
  const [saved, setSaved] = useState<ReminderPrefs | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    setSaved(null);
  }, [fetched]);
  const prefs = saved ?? fetched;
  if (!prefs) return (error ?? fetchError) ? <p className="error small">{error ?? fetchError}</p> : null;
  const set = (kind: string, on: boolean) =>
    api
      .post<ReminderPrefs>('/api/ops/reminders', { [kind]: on })
      .then((p) => {
        setSaved(p);
        setError(null);
        refresh();
      })
      .catch((e: Error) => setError(e.message));
  const emailNote = prefs.email
    ? prefs.email.ready
      ? prefs.email.address
        ? `The daily digest is emailed to ${prefs.email.address}.`
        : 'Add an email address to your account to receive the daily digest.'
      : 'Email is not set up on this install, so reminders stay in the app (no daily digest email).'
    : null;
  return (
    <div>
      <ul className="reminder-switches">
        {prefs.kinds.map((k) => (
          <li key={k.kind}>
            <label>
              <input type="checkbox" checked={k.enabled} onChange={(e) => set(k.kind, e.target.checked)} />
              <span>{k.label}</span>
            </label>
          </li>
        ))}
      </ul>
      <p className="muted small">
        Reminders arrive at {prefs.send_hour}:00 your time{prefs.timezone ? ` (${prefs.timezone})` : ''}.
        {emailNote ? ` ${emailNote}` : ''}
      </p>
      {error && <p className="error small">{error}</p>}
    </div>
  );
}
