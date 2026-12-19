// S1 offline copies UI:
// - OfflineCopyBanner: shown inside a read-only offline copy window (/api/sync/view/status)
// - OfflineDevicesPanel & OfflinePolicyPanel: on /admin (My account + Offline copies tab)
// - TeamOfflineControl: per-team Off / Read-only switch, sign-in, Open offline copy, Export lost
// - MoveAndSyncForm & LinkServerForm: on /where (desktop chooser)
import { useCallback, useEffect, useState } from 'react';
import { api } from '../../api';
import { server, errorText, ago, when } from '../server/client';
import type { Team } from '../moves/movesApi';
import { useStore } from '../../store';

export interface ViewStatus {
  team: string;
  team_id: string;
  instance_id: string;
  level: string | null;
  reachable: boolean;
  as_of: string | null;
  state: string;
  serving: boolean;
  message: string | null;
  pending: number;
  held: number;
  failed: number;
  locked: boolean;
  kept_on: string;
}

export interface LocalCopyStatus {
  team_id: string;
  team: string;
  instance_id: string | null;
  choice: 'off' | 'read_only' | 'read_edit';
  level: string | null;
  state: string;
  reachable: boolean;
  as_of: string | null;
  message: string | null;
  why_not: string | null;
  lost: { count: number; latest_at: string | null } | null;
  archives: { file: string; archived_at: string; reason: string }[];
  token_storage: 'keyring' | 'file' | 'session';
}

export interface DeviceRow {
  id: string;
  user: { id: string; name: string };
  name: string;
  created_at: string;
  last_seen_at: string;
  app_version: string;
  sync_protocol: number;
  offline_level: string;
  revoked_at: string | null;
  revoked_reason: string | null;
}

interface Policy {
  offline_copies: 'read_edit' | 'read_only' | 'off';
  offline_max_days: number | null;
}

function fmtAsOf(iso: string | null): string {
  if (!iso) return 'not yet synced';
  try {
    return new Date(iso).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
  } catch {
    return iso;
  }
}

/** Top banner shown only inside an offline copy view window (also binds Ctrl+Z undo in read_edit copies). */
export function OfflineCopyBanner() {
  const [status, setStatus] = useState<ViewStatus | null>(null);
  const { refresh } = useStore();

  useEffect(() => {
    let alive = true;
    fetch('/api/sync/view/status', { credentials: 'same-origin' })
      .then((r) => (r.ok ? r.json() : null))
      .then((data: ViewStatus | null) => {
        if (alive && data && data.instance_id) setStatus(data);
      })
      .catch(() => undefined);
    return () => {
      alive = false;
    };
  }, []);

  useEffect(() => {
    if (!status || status.level !== 'read_edit' || status.locked) return;
    const onKey = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.shiftKey || e.key.toLowerCase() !== 'z') return;
      const el = document.activeElement;
      if (el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || (el as HTMLElement).isContentEditable)) return;
      e.preventDefault();
      fetch('/api/sync/view/undo', { method: 'POST', credentials: 'same-origin' })
        .then((r) => {
          if (r.ok) refresh();
        })
        .catch(() => undefined);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [status, refresh]);

  if (!status) return null;

  return (
    <div className={status.locked ? 'banner error' : 'banner warn'} role="status" aria-label="Offline copy status">
      <span className="grow">
        {status.locked
          ? `This offline copy of ${status.team} is locked until you connect.`
          : `Offline copy of ${status.team} as of ${fmtAsOf(status.as_of)}`}
        {!status.locked && status.level === 'read_only' && ' · Read-only'}
        {status.message ? ` — ${status.message}` : ''}
      </span>
    </div>
  );
}

/** Devices table for My account (own devices) or Admin (all devices). */
export function OfflineDevicesPanel({ admin }: { admin: boolean }) {
  const [devices, setDevices] = useState<DeviceRow[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);

  const load = useCallback(() => {
    const path = admin ? '/api/sync/v1/devices?scope=all' : '/api/sync/v1/devices';
    server
      .get<{ devices: DeviceRow[] }>(path)
      .then((r) => {
        setDevices(r.devices);
        setError(null);
      })
      .catch((e) => setError(errorText(e)));
  }, [admin]);

  useEffect(load, [load]);

  const revoke = async (d: DeviceRow) => {
    if (!confirm(`Revoke offline copy on "${d.name}"? That device will delete its local copy on next contact.`)) {
      return;
    }
    setBusyId(d.id);
    setError(null);
    try {
      await server.post(`/api/sync/v1/devices/${encodeURIComponent(d.id)}/revoke`, {});
      load();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusyId(null);
    }
  };

  if (error) return <p className="error-text" role="alert">{error}</p>;
  if (!devices) return <p className="muted">Loading…</p>;
  if (devices.length === 0) return <p className="muted">No devices have offline copies.</p>;

  return (
    <div className="table-wrap">
      <table className="srv-table">
        <thead>
          <tr>
            {admin && <th>Person</th>}
            <th>Device</th>
            <th>Level</th>
            <th>Signed in</th>
            <th>Last seen</th>
            <th>Status</th>
            <th><span className="sr">Actions</span></th>
          </tr>
        </thead>
        <tbody>
          {devices.map((d) => (
            <tr key={d.id} className={d.revoked_at ? 'srv-disabled' : ''}>
              {admin && <td>{d.user.name}</td>}
              <td>{d.name}</td>
              <td>{d.offline_level === 'read_edit' ? 'Read and edit' : 'Read-only'}</td>
              <td>{when(d.created_at)}</td>
              <td>{ago(d.last_seen_at)}</td>
              <td>{d.revoked_at ? `Revoked (${d.revoked_reason ?? 'revoked'})` : 'Active'}</td>
              <td>
                {!d.revoked_at && (
                  <button
                    type="button"
                    className="btn small danger"
                    disabled={busyId === d.id}
                    onClick={() => revoke(d)}
                  >
                    Revoke
                  </button>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** Admin workspace offline-copies policy + one-time import link generator. */
export function OfflinePolicyPanel() {
  const [policy, setPolicy] = useState<Policy | null>(null);
  const [mode, setMode] = useState<'read_edit' | 'read_only' | 'off'>('read_edit');
  const [maxDays, setMaxDays] = useState('');
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [importLink, setImportLink] = useState<string | null>(null);

  const load = useCallback(() => {
    server
      .get<Policy>('/api/sync/v1/policy')
      .then((p) => {
        setPolicy(p);
        setMode(p.offline_copies);
        setMaxDays(p.offline_max_days != null ? String(p.offline_max_days) : '');
      })
      .catch((e) => setMsg({ ok: false, text: errorText(e) }));
  }, []);

  useEffect(load, [load]);

  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setMsg(null);
    try {
      const parsedDays = maxDays.trim() === '' ? null : Number(maxDays.trim());
      if (parsedDays !== null && (!Number.isInteger(parsedDays) || parsedDays < 1 || parsedDays > 365)) {
        setMsg({ ok: false, text: 'Courtesy lock days must be a whole number from 1 to 365, or blank.' });
        setBusy(false);
        return;
      }
      await server.put('/api/sync/v1/policy', {
        offline_copies: mode,
        offline_max_days: parsedDays,
      });
      load();
      setMsg({ ok: true, text: 'Offline-copies policy saved.' });
    } catch (err) {
      setMsg({ ok: false, text: errorText(err) });
    } finally {
      setBusy(false);
    }
  };

  const makeImportLink = async () => {
    setBusy(true);
    setMsg(null);
    try {
      const r = await server.post<{ link: string }>('/api/sync/v1/import-link', {});
      setImportLink(r.link);
    } catch (err) {
      setMsg({ ok: false, text: errorText(err) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <section className="panel form" aria-labelledby="h-offline-policy">
        <h2 id="h-offline-policy">Offline-copies policy</h2>
        {!policy ? (
          <p className="muted">Loading…</p>
        ) : (
          <form className="srv-form" onSubmit={save}>
            <label className="field">
              <span>Allow teammates to keep offline copies</span>
              <select
                aria-label="Offline copies policy"
                value={mode}
                onChange={(e) => setMode(e.target.value as Policy['offline_copies'])}
              >
                <option value="read_edit">Read and edit (when supported)</option>
                <option value="read_only">Read-only</option>
                <option value="off">Off (no offline copies)</option>
              </select>
            </label>
            <label className="field">
              <span>Lock offline copy after days without contact (optional)</span>
              <input
                type="number"
                min={1}
                max={365}
                placeholder="No lock"
                value={maxDays}
                onChange={(e) => setMaxDays(e.target.value)}
              />
            </label>
            {msg && (
              <p className={msg.ok ? 'srv-note ok' : 'error-text'} role={msg.ok ? 'status' : 'alert'}>
                {msg.text}
              </p>
            )}
            <div className="row wrap">
              <button type="submit" className="btn primary" disabled={busy}>
                Save policy
              </button>
              <button type="button" className="btn" disabled={busy} onClick={makeImportLink}>
                Create one-time import link
              </button>
            </div>
            {importLink && (
              <div className="srv-link" role="status">
                <p className="small">One-time import link (valid for 10 minutes):</p>
                <input readOnly value={importLink} aria-label="One-time import link" className="mono" onFocus={(e) => e.target.select()} />
              </div>
            )}
          </form>
        )}
      </section>
      <section className="panel form" aria-labelledby="h-offline-devices">
        <h2 id="h-offline-devices">Devices with offline copies</h2>
        <OfflineDevicesPanel admin={true} />
      </section>
    </>
  );
}

/** Per-team offline copy switch & controls on /where. */
export function TeamOfflineControl({ team }: { team: Team }) {
  const [st, setSt] = useState<LocalCopyStatus | null>(null);
  const [signingIn, setSigningIn] = useState(false);
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [code, setCode] = useState('');
  const [deviceName, setDeviceName] = useState('');
  const [choice, setChoice] = useState<'read_only' | 'read_edit'>('read_edit');
  const [storage, setStorage] = useState<'keyring' | 'file' | 'session'>('keyring');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => {
    api
      .get<LocalCopyStatus>(`/api/sync/local/teams/${encodeURIComponent(team.id)}/status`)
      .then(setSt)
      .catch(() => undefined);
  }, [team.id]);

  useEffect(load, [load]);

  const enable = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await api.post(`/api/sync/local/teams/${encodeURIComponent(team.id)}/enable`, {
        email: email.trim(),
        password,
        code: code.trim() || undefined,
        device_name: deviceName.trim() || undefined,
        choice,
        token_storage: storage,
      });
      setSigningIn(false);
      setPassword('');
      setCode('');
      load();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const turnOff = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.post(`/api/sync/local/teams/${encodeURIComponent(team.id)}/off`, {});
      load();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const openCopy = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.post(`/api/sync/local/teams/${encodeURIComponent(team.id)}/view`, {});
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  if (!st) return null;

  const active = st.choice !== 'off';
  const hasLost = (st.archives && st.archives.length > 0) || Boolean(st.lost && st.lost.count > 0);

  return (
    <div className="sync-team-ctl">
      <div className="row wrap">
        <span className="muted small">
          Offline copy:{' '}
          <strong>{active ? (st.level === 'read_edit' ? 'Read and edit' : 'Read-only') : 'Off'}</strong>
          {active && st.as_of && ` · as of ${fmtAsOf(st.as_of)}`}
          {st.why_not && ` · ${st.why_not}`}
        </span>
        {!active && !signingIn && (
          <button type="button" className="btn small" onClick={() => setSigningIn(true)}>
            Keep offline copy…
          </button>
        )}
        {active && (
          <>
            <button type="button" className="btn small" disabled={busy} onClick={openCopy}>
              Open offline copy
            </button>
            <button type="button" className="btn small" disabled={busy} onClick={turnOff}>
              Turn off
            </button>
          </>
        )}
        {hasLost && (
          <a
            className="btn small"
            href={`/api/sync/local/teams/${encodeURIComponent(team.id)}/export-lost`}
            download="crewline-what-server-lost.json"
          >
            Export what the server lost
          </a>
        )}
      </div>
      {error && <p className="error-text small" role="alert">{error}</p>}
      {signingIn && (
        <form className="panel form" onSubmit={enable} aria-label={`Enable offline copy for ${team.name}`}>
          <div className="grid">
            <label className="field">
              <span>Email</span>
              <input type="email" required value={email} onChange={(e) => setEmail(e.target.value)} />
            </label>
            <label className="field">
              <span>Password</span>
              <input type="password" required value={password} onChange={(e) => setPassword(e.target.value)} />
            </label>
            <label className="field">
              <span>2FA code (if enabled)</span>
              <input inputMode="numeric" value={code} onChange={(e) => setCode(e.target.value)} placeholder="Optional" />
            </label>
            <label className="field">
              <span>Device name</span>
              <input value={deviceName} onChange={(e) => setDeviceName(e.target.value)} placeholder="This computer" />
            </label>
            <label className="field">
              <span>Offline mode</span>
              <select value={choice} onChange={(e) => setChoice(e.target.value as 'read_only' | 'read_edit')}>
                <option value="read_edit">Read and edit</option>
                <option value="read_only">Read-only</option>
              </select>
            </label>
            <label className="field">
              <span>Device token storage</span>
              <select value={storage} onChange={(e) => setStorage(e.target.value as typeof storage)}>
                <option value="keyring">OS keyring</option>
                <option value="file">Private file (0600)</option>
                <option value="session">This session only</option>
              </select>
            </label>
          </div>
          <div className="row end">
            <button type="button" className="btn small" onClick={() => setSigningIn(false)}>Cancel</button>
            <button type="submit" className="btn small primary" disabled={busy}>
              {busy ? 'Syncing…' : 'Enable offline copy'}
            </button>
          </div>
        </form>
      )}
    </div>
  );
}

/** "Move and keep a synced copy" form on /where. */
export function MoveAndSyncForm({ onCancel, onDone }: { onCancel: () => void; onDone: () => void }) {
  const [link, setLink] = useState('');
  const [name, setName] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { refresh } = useStore();

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await api.post('/api/sync/local/move-and-sync', {
        import_link: link.trim(),
        name: name.trim() || undefined,
      });
      refresh();
      onDone();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  };

  return (
    <form className="panel form" onSubmit={submit} aria-labelledby="h-move-sync">
      <h2 id="h-move-sync">Move and keep a synced copy</h2>
      <p className="muted small">
        Paste the one-time import link from your team server. Crewline uploads this workspace, locks this local file
        read-only, and adds the server to your Teams list so you can keep a synced offline copy.
      </p>
      <label className="field">
        <span>One-time import link</span>
        <input
          required
          autoFocus
          value={link}
          onChange={(e) => setLink(e.target.value)}
          placeholder="https://plan.example.com/setup-import#token=..."
          spellCheck={false}
        />
      </label>
      <label className="field">
        <span>Team name in your sidebar (optional)</span>
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder="Acme team" />
      </label>
      {error && <p className="error-text" role="alert">{error}</p>}
      <div className="row end">
        <button type="button" className="btn" onClick={onCancel}>Cancel</button>
        <button type="submit" className="btn primary" disabled={busy}>
          {busy ? 'Uploading…' : 'Upload and lock this copy'}
        </button>
      </div>
    </form>
  );
}

/** "Link this computer to the server" form on /where (for locked desktop copies). */
export function LinkServerForm({
  defaultAddress,
  onCancel,
  onDone,
}: {
  defaultAddress: string;
  onCancel: () => void;
  onDone: () => void;
}) {
  const [address, setAddress] = useState(defaultAddress);
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [code, setCode] = useState('');
  const [storage, setStorage] = useState<'keyring' | 'file' | 'session'>('keyring');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { refresh } = useStore();

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await api.post('/api/sync/local/link-server', {
        address: address.trim(),
        email: email.trim(),
        password,
        code: code.trim() || undefined,
        token_storage: storage,
      });
      refresh();
      onDone();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  };

  return (
    <form className="panel form" onSubmit={submit} aria-labelledby="h-link-srv">
      <h2 id="h-link-srv">Link this computer to the server</h2>
      <p className="muted small">
        Sign in to your team server to add it to this computer and start a read-only offline copy.
      </p>
      <div className="grid">
        <label className="field">
          <span>Server address</span>
          <input required value={address} onChange={(e) => setAddress(e.target.value)} placeholder="plan.example.com" />
        </label>
        <label className="field">
          <span>Email</span>
          <input type="email" required value={email} onChange={(e) => setEmail(e.target.value)} />
        </label>
        <label className="field">
          <span>Password</span>
          <input type="password" required value={password} onChange={(e) => setPassword(e.target.value)} />
        </label>
        <label className="field">
          <span>2FA code (if enabled)</span>
          <input inputMode="numeric" value={code} onChange={(e) => setCode(e.target.value)} placeholder="Optional" />
        </label>
        <label className="field">
          <span>Device token storage</span>
          <select value={storage} onChange={(e) => setStorage(e.target.value as typeof storage)}>
            <option value="keyring">OS keyring</option>
            <option value="file">Private file (0600)</option>
            <option value="session">This session only</option>
          </select>
        </label>
      </div>
      {error && <p className="error-text" role="alert">{error}</p>}
      <div className="row end">
        <button type="button" className="btn" onClick={onCancel}>Cancel</button>
        <button type="submit" className="btn primary" disabled={busy}>
          {busy ? 'Linking…' : 'Link and start offline copy'}
        </button>
      </div>
    </form>
  );
}
