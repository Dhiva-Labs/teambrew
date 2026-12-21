// Google Drive (docs/GOOGLE.md): the card in Settings, the "Saved in Google
// Drive" list, and the "Save to Google Drive" buttons on the Reports page.
import { useEffect, useRef, useState } from 'react';
import { api } from '../../api';
import { ConnectionCard, type ConnectionState, type MenuItem } from '../../components/ConnectionCard';
import { useAct, useFetch, useStore } from '../../store';
import { type DriveBackup, type DriveStatus, type FlowStatus, type SavedFile, when } from './types';

/** A Google consent started at `startPath`, polled until "Connect <address>?". */
export function useConsent(startPath: string, onDone: () => void) {
  const { setError } = useStore();
  const [flow, setFlow] = useState<{ id: string; url: string } | null>(null);
  const [fs, setFs] = useState<FlowStatus | null>(null);
  const timer = useRef<number | null>(null);
  // "Try again" asks for the same thing as the first try.
  const last = useRef<unknown>({});
  const stop = () => {
    if (timer.current) window.clearInterval(timer.current);
    timer.current = null;
  };
  useEffect(() => stop, []);
  const start = async (body: unknown = last.current) => {
    last.current = body;
    try {
      const r = await api.post<{ flow_id: string; auth_url: string }>(startPath, body);
      setError(null);
      setFlow({ id: r.flow_id, url: r.auth_url });
      setFs({ state: 'waiting' });
      // The system browser: Google refuses embedded browsers.
      window.open(r.auth_url, '_blank', 'noopener,noreferrer');
      stop();
      timer.current = window.setInterval(async () => {
        try {
          const s = await api.get<FlowStatus>(`/api/calendar/google/connect/${r.flow_id}`);
          if (s.state === 'confirm') {
            // Google's own consent screen already showed the account, so
            // finish at once. Google asks which account each time (select_account);
            // Disconnect, then Connect, switches to another one.
            stop();
            await api.post(`/api/calendar/google/connect/${r.flow_id}/confirm`);
            setError(null);
            setFlow(null);
            setFs(null);
            onDone();
            return;
          }
          setFs(s);
          if (s.state !== 'waiting') stop();
        } catch (e) {
          stop();
          setFs({ state: 'failed', message: e instanceof Error ? e.message : String(e) });
        }
      }, 1200);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };
  const cancel = async () => {
    stop();
    if (flow) await api.del(`/api/calendar/google/connect/${flow.id}`).catch(() => undefined);
    setFlow(null);
    setFs(null);
  };
  const confirm = async () => {
    if (!flow) return;
    try {
      await api.post(`/api/calendar/google/connect/${flow.id}/confirm`);
      setError(null);
      setFlow(null);
      setFs(null);
      onDone();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };
  return { flow, fs, start, cancel, confirm };
}

/** The waiting and "Connect <address>?" steps of a consent; null when idle. */
export function ConsentSteps({ c, what }: { c: ReturnType<typeof useConsent>; what: string }) {
  if (c.flow && c.fs?.state === 'confirm')
    return (
      <div className="cal-confirm" role="alertdialog" aria-labelledby="h-consent-confirm">
        <h3 id="h-consent-confirm">Connect {c.fs.email}?</h3>
        <p className="muted cal-text">
          Google answered for <strong>{c.fs.email}</strong>, for {what}. If that is the wrong Google account, choose
          Cancel and sign in to the right one in your browser first.
        </p>
        <div className="row">
          <button type="button" className="btn primary" onClick={c.confirm}>Connect {c.fs.email}</button>
          <button type="button" className="btn" onClick={c.cancel}>Cancel</button>
        </div>
      </div>
    );
  if (c.flow)
    return (
      <div className="cal-waiting" role="status">
        {c.fs?.state === 'failed' ? (
          <>
            <p className="error-text">{c.fs.message}</p>
            <div className="row">
              <button type="button" className="btn primary" onClick={() => c.start()}>Try again</button>
              <button type="button" className="btn" onClick={c.cancel}>Cancel</button>
            </div>
          </>
        ) : (
          <>
            <p>Waiting for Google. Choose Allow on Google's page in your browser, then come back here.</p>
            <div className="row">
              <a className="btn" href={c.flow.url} target="_blank" rel="noreferrer">Open Google's page again</a>
              <button type="button" className="btn" onClick={c.cancel}>Cancel</button>
            </div>
          </>
        )}
      </div>
    );
  return null;
}

function CopyLink({ url }: { url: string }) {
  const [done, setDone] = useState(false);
  return (
    <button
      type="button"
      className="btn small"
      onClick={async () => {
        try {
          await navigator.clipboard.writeText(url);
          setDone(true);
          setTimeout(() => setDone(false), 1500);
        } catch {
          setDone(false);
        }
      }}
    >
      {done ? 'Copied' : 'Copy link'}
    </button>
  );
}

function size(n: number | null) {
  if (n == null) return '';
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(0)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

const KIND: Record<SavedFile['kind'], string> = { backup: 'Backup', report: 'Report', export: 'Export' };

/** "Saved in Google Drive": Open in Drive, Copy link, and Refresh. */
export function SavedFiles({ files, kinds, heading = 'Saved in Google Drive' }: {
  files: SavedFile[];
  kinds?: SavedFile['kind'][];
  heading?: string;
}) {
  const act = useAct();
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const shown = files.filter((f) => !kinds || kinds.includes(f.kind));
  return (
    <div className="cal-block drive-files">
      <div className="cal-head">
        <h3>{heading}</h3>
        <button
          type="button"
          className="btn small"
          disabled={busy || shown.length === 0}
          onClick={async () => {
            setBusy(true);
            const r = await act(() => api.post<{ marked: number }>('/api/calendar/drive/files/refresh'));
            setBusy(false);
            if (r) setNote(r.marked ? `${r.marked} file${r.marked === 1 ? ' is' : 's are'} no longer in Google Drive.` : 'Every file is still in Google Drive.');
          }}
        >
          {busy ? 'Checking…' : 'Refresh'}
        </button>
        {note && <span className="small muted" role="status">{note}</span>}
      </div>
      {shown.length === 0 ? (
        <p className="muted small cal-empty">Nothing saved yet.</p>
      ) : (
        <ul className="plain-list cal-links" aria-label={heading}>
          {shown.map((f) => (
            <li key={f.id} className={f.deleted ? 'drive-gone' : undefined}>
              <span className="grow">
                <strong>{f.name}</strong>
                <span className="muted small cal-meta">
                  {KIND[f.kind]}, {when(f.created_at)}{f.size != null ? `, ${size(f.size)}` : ''}, in {f.google_email}'s Drive
                  {f.deleted ? '. Deleted or in the trash in Google Drive' : ''}
                </span>
              </span>
              {!f.deleted && f.web_view_link && (
                <>
                  <a className="btn small" href={f.web_view_link} target="_blank" rel="noreferrer">Open in Drive</a>
                  <CopyLink url={f.web_view_link} />
                </>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

/** "Save to Google Drive" for the Reports page; hidden when Drive is not connected. */
export function SaveToDrive({ body, label = 'Save to Google Drive', disabled }: {
  body: Record<string, unknown>;
  label?: string;
  disabled?: boolean;
}) {
  const { data } = useFetch<DriveStatus>('/api/calendar/drive');
  const act = useAct();
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState<SavedFile | null>(null);
  if (!data?.connected) return null;
  return (
    <span className="drive-save">
      <button
        type="button"
        className="btn small"
        disabled={disabled || busy || !!data.writable}
        title={data.writable ?? undefined}
        onClick={async () => {
          setBusy(true);
          const r = await act(() => api.post<SavedFile>('/api/calendar/drive/save', body));
          setBusy(false);
          if (r) setSaved(r);
        }}
      >
        {busy ? 'Saving…' : label}
      </button>
      {saved && (
        <span className="small muted" role="status">
          Saved {saved.name}.{' '}
          {saved.web_view_link && <a href={saved.web_view_link} target="_blank" rel="noreferrer">Open in Drive</a>}
        </span>
      )}
    </span>
  );
}

/** The files saved from the Reports page, when Drive is connected. */
export function ReportsSavedFiles() {
  const { data } = useFetch<DriveStatus>('/api/calendar/drive');
  if (!data?.connected) return null;
  return <SavedFiles files={data.files} kinds={['report', 'export']} />;
}

async function postDownload(path: string, body: unknown) {
  const res = await fetch(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Accept: '*/*', 'X-Client-Op-Id': crypto.randomUUID() },
    body: JSON.stringify(body),
  });
  if (!res.ok) {
    let msg = `Download failed (${res.status})`;
    try {
      msg = (await res.json()).error ?? msg;
    } catch {
      // not JSON
    }
    throw new Error(msg);
  }
  const blob = await res.blob();
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = 'crewline-backup-key.json';
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

function BackupKey() {
  const { setError, refresh } = useStore();
  const [pass, setPass] = useState('');
  const [done, setDone] = useState(false);
  return (
    <details className="cal-details">
      <summary>Export backup key</summary>
      <div className="cal-block">
        <p className="muted small cal-text">
          The backups in Google Drive are encrypted with a key kept on this {`computer`}. To restore one on another computer,
          you need this key file. Keep it somewhere safe and apart from your Google account: anyone with it (and its
          passphrase) can read the backups.
        </p>
        <label className="field cal-select">
          <span>Passphrase (optional, at least 8 characters)</span>
          <input type="password" autoComplete="new-password" value={pass} onChange={(e) => setPass(e.target.value)} />
        </label>
        <div className="row">
          <button
            type="button"
            className="btn"
            disabled={pass.length > 0 && pass.length < 8}
            onClick={async () => {
              try {
                await postDownload('/api/calendar/drive/backup-key', { passphrase: pass || null });
                setError(null);
                setDone(true);
                setPass('');
                refresh();
              } catch (e) {
                setError(e instanceof Error ? e.message : String(e));
              }
            }}
          >
            Download backup key
          </button>
          {done && <span className="small muted" role="status">Saved crewline-backup-key.json.</span>}
        </div>
      </div>
    </details>
  );
}

type Picked = { token: string; file_name: string; workspace_name: string | null; written_at: string | null; events: number };

function RestoreFromDrive({ mode }: { mode: DriveStatus['mode'] }) {
  const { setError } = useStore();
  const [list, setList] = useState<DriveBackup[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [keyFile, setKeyFile] = useState('');
  const [keyName, setKeyName] = useState('');
  const [pass, setPass] = useState('');
  const [picked, setPicked] = useState<Picked | null>(null);
  const [server, setServer] = useState<{ saved_as: string; summary: string; command: string } | null>(null);
  const load = async () => {
    setBusy('list');
    try {
      setList((await api.get<{ backups: DriveBackup[] }>('/api/calendar/drive/backups')).backups);
      setError(null);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };
  const fetchOne = async (id: string) => {
    setBusy(id);
    try {
      const r = await api.post<{ picked?: Picked; saved_as?: string; summary?: string; command?: string }>(
        '/api/calendar/drive/backups/restore',
        { file_id: id, key_file: keyFile || null, passphrase: pass || null },
      );
      setError(null);
      if (r.picked) setPicked(r.picked);
      else if (r.saved_as) setServer({ saved_as: r.saved_as, summary: r.summary ?? '', command: r.command ?? '' });
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(null);
    }
  };
  if (picked)
    return (
      <div className="cal-confirm" role="alertdialog" aria-labelledby="h-drive-restore">
        <h3 id="h-drive-restore">Replace this workspace with the backup?</h3>
        <p className="muted cal-text">
          {picked.file_name}: {picked.workspace_name ?? 'a workspace'}, written {when(picked.written_at)}, {picked.events}{' '}
          logged changes. It passed Teambrew's checks. The workspace here is kept as a backup archive first, then the
          backup opens. Google connections in it need Reconnect: backups never carry Google's tokens.
        </p>
        <div className="row">
          <button
            type="button"
            className="btn danger"
            onClick={async () => {
              try {
                await api.post('/api/moves/replace', { token: picked.token, confirm: true });
                location.assign('/');
              } catch (e) {
                setError(e instanceof Error ? e.message : String(e));
              }
            }}
          >
            Replace this workspace
          </button>
          <button type="button" className="btn" onClick={() => setPicked(null)}>Cancel</button>
        </div>
      </div>
    );
  if (server)
    return (
      <div className="cal-done" role="status">
        <p>The backup passed Teambrew's checks and is saved on the server as <code className="mono">{server.saved_as}</code>. {server.summary}</p>
        <p className="small">Stop the server, then restore it with:</p>
        <code className="mono cal-url">{server.command}</code>
        <div className="row"><button type="button" className="btn small" onClick={() => setServer(null)}>OK</button></div>
      </div>
    );
  return (
    <details className="cal-details" onToggle={(e) => { if ((e.target as HTMLDetailsElement).open && !list) void load(); }}>
      <summary>Restore from Drive</summary>
      <div className="cal-block">
        {mode === 'server' && (
          <p className="muted small cal-text">On a team server Teambrew checks the backup and keeps it in the data folder; the restore itself runs with the server stopped.</p>
        )}
        {busy === 'list' && <p className="muted small">Loading…</p>}
        {list && list.length === 0 && <p className="muted small cal-empty">No backups of this workspace in Google Drive yet.</p>}
        {list && list.length > 0 && (
          <ul className="plain-list cal-links" aria-label="Backups in Google Drive">
            {list.map((b) => (
              <li key={b.id}>
                <span className="grow">
                  <strong>{b.name}</strong>
                  <span className="muted small cal-meta">{when(b.created_time)}{b.size != null ? `, ${size(b.size)}` : ''}</span>
                </span>
                <button type="button" className="btn small" disabled={!!busy} onClick={() => fetchOne(b.id)}>
                  {busy === b.id ? 'Checking…' : 'Restore…'}
                </button>
              </li>
            ))}
          </ul>
        )}
        <details className="cal-details">
          <summary>A backup made on another computer?</summary>
          <div className="grid">
            <label className="field">
              <span>Its backup key file</span>
              <input
                type="file"
                accept=".json,application/json"
                onChange={async (e) => {
                  const f = e.target.files?.[0];
                  setKeyName(f?.name ?? '');
                  setKeyFile(f ? await f.text() : '');
                }}
              />
            </label>
            <label className="field">
              <span>Its passphrase, if it has one</span>
              <input type="password" autoComplete="off" value={pass} onChange={(e) => setPass(e.target.value)} />
            </label>
          </div>
          {keyName && <p className="small muted cal-text">Key file: {keyName}</p>}
        </details>
      </div>
    </details>
  );
}

function Backups({ status }: { status: DriveStatus }) {
  const act = useAct();
  const b = status.backup!;
  const [keep, setKeep] = useState(String(b.keep));
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const others = b.on && !b.mine;
  return (
    <div className="cal-block" aria-labelledby="h-drive-backups">
      <h3 id="h-drive-backups">Backups</h3>
      <label className="check">
        <input
          type="checkbox"
          checked={b.on}
          disabled={others || !!status.writable}
          onChange={(e) => act(() => api.post('/api/calendar/drive/backup', { on: e.target.checked, keep: Number(keep) || b.keep }))}
        />
        Also keep backups in Google Drive
      </label>
      <p className="muted small cal-text">
        {others
          ? `Backups go to ${b.by ?? 'another person'}'s Google Drive (${b.google_email ?? ''}). Only they can change it here.`
          : 'After each daily backup, Teambrew puts an encrypted copy in Teambrew › Backups in your Drive. It never uploads the secrets file or any Google token.'}
      </p>
      {b.on && (
        <>
          <div className="row cal-wrap">
            <label className="field drive-keep">
              <span>Keep the last</span>
              <input type="number" min={1} max={365} value={keep} disabled={others} onChange={(e) => setKeep(e.target.value)} />
            </label>
            <button
              type="button"
              className="btn small cal-end"
              disabled={others || Number(keep) === b.keep || !(Number(keep) >= 1 && Number(keep) <= 365)}
              onClick={() => act(() => api.post('/api/calendar/drive/backup', { on: true, keep: Number(keep) }))}
            >
              Save
            </button>
            <button
              type="button"
              className="btn cal-end"
              disabled={busy || others || !!status.writable}
              onClick={async () => {
                setBusy(true);
                const r = await act(() => api.post<{ note: string }>('/api/calendar/drive/backup/now'));
                setBusy(false);
                if (r) setNote(r.note);
              }}
            >
              {busy ? 'Backing up…' : 'Back up to Drive now'}
            </button>
          </div>
          {note && <p className="small muted" role="status">{note}</p>}
          <dl className="facts">
            <dt>Last backup in Drive</dt><dd>{b.last_success_at ? `${when(b.last_success_at)} (${b.last_uploaded ?? ''})` : 'None yet'}</dd>
            {b.last_error && (<><dt>Problem</dt><dd className="error-text">{b.last_error} ({when(b.last_error_at)})</dd></>)}
            <dt>Backup key</dt><dd>{b.key_exported_at ? `Exported ${when(b.key_exported_at)}` : 'Not exported yet'}</dd>
          </dl>
        </>
      )}
      <BackupKey />
      <RestoreFromDrive mode={status.mode} />
    </div>
  );
}

const DRIVE_ICON = (
  <>
    <path d="M8.5 3h7l6 10.5-3.5 6h-12L2.5 13.5z" />
    <path d="M8.5 3l6 10.5h7M2.5 13.5h12l-3.5 6" />
  </>
);

/** Google Drive, in Settings -> Connections. */
export function DriveCard() {
  const act = useAct();
  const { refresh, setError } = useStore();
  const { data: status, error } = useFetch<DriveStatus>('/api/calendar/drive');
  const c = useConsent('/api/calendar/drive/connect', refresh);
  const [asking, setAsking] = useState(false);
  const [done, setDone] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const connected = !!status?.connected && status.link?.status !== 'reconnect';
  const shown = open || asking || !!done || !!c.flow;

  let state: ConnectionState = 'loading';
  let note: React.ReactNode = null;
  let primary: React.ReactNode = null;
  const menu: MenuItem[] = [];
  if (error) {
    state = 'attention';
    note = <span className="error-text">{error}</span>;
  } else if (status && !status.client) {
    state = 'unavailable';
    note = "Google connection isn't available in this build of Teambrew.";
  } else if (status && !connected) {
    state = status.connected ? 'attention' : 'off';
    if (status.connected) note = "Google no longer accepts Teambrew's access. Reconnect to carry on with the same folder.";
    else if (status.writable) note = status.writable;
    else if (status.link?.calendar_on) note = `Uses the same Google account as Google Calendar (${status.link.google_email}).`;
    primary = (
      <button type="button" className="btn primary" disabled={!!status.writable || !!c.flow} onClick={() => c.start()}>
        {status.connected ? 'Reconnect Google' : 'Connect Google Drive'}
      </button>
    );
  } else if (status) {
    state = status.last_error ? 'attention' : 'on';
    if (status.writable) note = status.writable;
    if (status.folder_url)
      primary = (
        <a className="btn" href={status.folder_url} target="_blank" rel="noreferrer" aria-label="Open the Teambrew folder in Drive">
          Open folder
        </a>
      );
    menu.push({ label: 'Disconnect Google Drive', danger: true, onSelect: () => setAsking(true) });
  }

  return (
    <ConnectionCard id="drive" title="Google Drive" icon={DRIVE_ICON}
      purpose="Encrypted backups and saved reports in a Teambrew folder. Teambrew sees only the files it makes."
      state={state} account={connected ? <>Connected as <strong>{status?.link?.google_email}</strong></> : undefined}
      note={note} primary={primary} menu={menu} open={shown} onToggle={() => setOpen(!shown)}>
      {done ? (
        <div role="status" className="cal-done">
          <p>{done}</p>
          <button type="button" className="btn small" onClick={() => { setDone(null); refresh(); }}>OK</button>
        </div>
      ) : c.flow ? (
        <ConsentSteps c={c} what="Google Drive" />
      ) : status && connected ? (
        <div className="cal-connected">
          <dl className="facts">
            <dt>Folder</dt>
            <dd>{status.folder_url ? <a href={status.folder_url} target="_blank" rel="noreferrer">Open the Teambrew folder in Drive</a> : 'Made at the first save'}</dd>
            {status.last_error && (<><dt>Problem</dt><dd className="error-text">{status.last_error}</dd></>)}
          </dl>
          <label className="check">
            <input
              type="checkbox"
              checked={status.weekly_report}
              onChange={(e) => act(() => api.post('/api/calendar/drive/weekly', { on: e.target.checked }))}
            />
            Save the weekly Done report to Drive every Monday
          </label>
          {status.can_back_up && status.backup && <Backups status={status} />}
          <SavedFiles files={status.files} />
          {asking && (
            <div className="cal-confirm" role="alertdialog" aria-labelledby="h-drive-disconnect">
              <h3 id="h-drive-disconnect">Disconnect Google Drive?</h3>
              <p className="muted cal-text">
                Teambrew stops saving to Google Drive. The files it saved stay in your Drive.
                {status.backup?.mine && status.backup.on ? ' Backups to Drive stop too.' : ''}
              </p>
              <div className="row">
                <button
                  type="button"
                  className="btn danger"
                  onClick={async () => {
                    try {
                      const r = await api.post<{ message: string }>('/api/calendar/drive/disconnect');
                      setError(null);
                      setAsking(false);
                      setDone(r.message);
                    } catch (e) {
                      setError(e instanceof Error ? e.message : String(e));
                    }
                  }}
                >
                  Disconnect
                </button>
                <button type="button" className="btn" onClick={() => setAsking(false)}>Keep it connected</button>
              </div>
            </div>
          )}
        </div>
      ) : (
        <p className="muted small cal-text">
          Teambrew makes a folder "Teambrew – …" in your Google Drive for backups and reports, and sees only the files it
          makes there, never your other files.
        </p>
      )}
    </ConnectionCard>
  );
}

/** Settings -> Backups & data: backups in Google Drive, when Drive is connected. */
export function DriveBackupsBlock({ onConnect }: { onConnect: () => void }) {
  const { data: status } = useFetch<DriveStatus>('/api/calendar/drive');
  if (!status) return <p className="muted small">Loading…</p>;
  if (status.connected && status.link?.status !== 'reconnect' && status.can_back_up && status.backup)
    return <Backups status={status} />;
  return (
    <div className="row wrap">
      <p className="muted small grow">
        {!status.client
          ? "Google connection isn't available in this build of Teambrew."
          : status.connected && !status.can_back_up
            ? 'Only owners and admins can keep workspace backups in Google Drive.'
            : 'Connect Google Drive to keep an encrypted copy of each daily backup there.'}
      </p>
      {status.client && !status.connected && <button type="button" className="btn small" onClick={onConnect}>Go to Google Drive</button>}
    </div>
  );
}
