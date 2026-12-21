// "Where this workspace lives" (plan, 2.6): where it is kept, and the
// chooser "Change…" with each route's consequences first; the Move screen
// (2.4); "Unlock and keep editing here" with the fork warning; and the
// banner a locked workspace shows everywhere.
import { useEffect, useRef, useState } from 'react';
import { api } from '../../api';
import { HostedChooserRoutes, ShareOnNetworkForm, type LanStatus } from '../lan';
import { LinkServerForm, MoveAndSyncForm } from '../sync';
import { linkProps } from '../../router';
import { useFetch, useStore } from '../../store';
import { ReplaceDialog } from './ReplaceDialog';
import { JoinTeamDialog, TeamList } from './Teams';
import { addTeam, host, kb, openTeam, when, type ExportReport, type MovesStatus } from './movesApi';

function Route({ title, children, action, later }: {
  title: string;
  children: React.ReactNode;
  action?: React.ReactNode;
  later?: boolean;
}) {
  const id = `route-${title.toLowerCase().replace(/[^a-z]+/g, '-')}`;
  return (
    <section className={`mv-route${later ? ' later' : ''}`} aria-labelledby={id}>
      <div className="mv-route-head">
        <h3 id={id}>{title}</h3>
        {later && <span className="chip-later">Comes later</span>}
      </div>
      <ul className="mv-consequences">{children}</ul>
      {action && <div className="row">{action}</div>}
    </section>
  );
}

function UnlockDialog({ open, onClose, movedTo }: { open: boolean; onClose: () => void; movedTo: string | null }) {
  const ref = useRef<HTMLDialogElement>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const { refresh } = useStore();
  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) {
      setError(null);
      setBusy(false);
      d.showModal();
    }
    if (!open && d.open) d.close();
  }, [open]);
  const go = async () => {
    setBusy(true);
    try {
      await api.post('/api/moves/unlock', { confirm: true });
      onClose();
      refresh();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setBusy(false);
    }
  };
  const to = host(movedTo);
  return (
    <dialog ref={ref} className="dialog moves-dialog" onClose={onClose} aria-labelledby="h-unlock">
      <div className="moves-dialog-body">
        <h2 id="h-unlock">Unlock and keep editing here?</h2>
        <div className="fork-warning" role="alert">
          <p>
            This copy becomes a separate fork. Its changes never reach {to}, and changes made on {to} never come back here.
          </p>
        </div>
        <p className="muted small">
          Do this only if the move did not work: the server refused the file, or it was never set up. If the workspace is
          running on {to}, work there instead.
        </p>
        {error && <p className="error-text" role="alert">{error}</p>}
        <div className="row end">
          <button type="button" className="btn" onClick={onClose} autoFocus>Cancel</button>
          <button type="button" className="btn danger" onClick={go} disabled={busy}>Unlock and keep editing here</button>
        </div>
      </div>
    </dialog>
  );
}

function MoveScreen({ status, onDone, onCancel }: {
  status: MovesStatus;
  onDone: (r: ExportReport) => void;
  onCancel: () => void;
}) {
  const [version, setVersion] = useState(false);
  const [empty, setEmpty] = useState(false);
  const [address, setAddress] = useState('');
  const people = status.people_without_email ?? [];
  const [emails, setEmails] = useState<Record<string, string>>({});
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const { refresh } = useStore();
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const r = await api.post<ExportReport>('/api/moves/export', {
        moved_to: address || undefined,
        people: people.map((p) => ({ id: p.id, email: emails[p.id] ?? '' })),
      });
      refresh();
      onDone(r);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  };
  return (
    <form className="panel form move-screen" onSubmit={submit} aria-labelledby="h-move">
      <h2 id="h-move">Move to a server</h2>
      <p className="muted">
        The whole workspace, with every project, person and its full history, moves to a fresh Teambrew server. You become
        the server’s owner, and set your email and password there.
      </p>
      <fieldset className="field">
        <legend>Before you write the file</legend>
        <label className="mv-check">
          <input type="checkbox" required checked={version} onChange={(e) => setVersion(e.target.checked)} />
          The server runs Teambrew {status.version} or newer.
        </label>
        <label className="mv-check">
          <input type="checkbox" required checked={empty} onChange={(e) => setEmpty(e.target.checked)} />
          The server has no workspace yet: it is a fresh install, still at its setup page.
        </label>
      </fieldset>
      <label className="field">
        <span>The server’s address (optional)</span>
        <input value={address} onChange={(e) => setAddress(e.target.value)} placeholder="plan.example.com"
          spellCheck={false} autoCapitalize="off" aria-describedby="addr-hint" />
        <span className="muted small mv-hint" id="addr-hint">
          Leave it blank if the server is not set up yet. This computer names it in the notice it shows after the move.
        </span>
      </label>
      {people.length > 0 && (
        <fieldset className="field">
          <legend>People without an email</legend>
          <p className="muted small">
            Add an email so the server can invite each of them to their existing tasks. Anyone left blank gets an invite
            link you copy and send yourself. Invites are never sent until you choose to.
          </p>
          <div className="email-grid">
            {people.map((p) => (
              <label key={p.id} className="field">
                <span>{p.name}</span>
                <input type="email" value={emails[p.id] ?? ''} placeholder="name@example.com"
                  onChange={(e) => setEmails({ ...emails, [p.id]: e.target.value })} aria-label={`Email for ${p.name}`} />
              </label>
            ))}
          </div>
        </fieldset>
      )}
      <div className="what-next">
        <h3>What happens</h3>
        <ol>
          <li>Teambrew writes one workspace file. Sessions and tokens are left out.</li>
          <li>This copy locks read-only at once, so two copies never drift apart. Reading stays available.</li>
          <li>On the server’s setup page, choose “Import a desktop workspace”, or run <code>teambrew import &lt;file&gt;</code> there.</li>
          <li>Claude reconnects at the server: writes here are refused from now on.</li>
        </ol>
      </div>
      {error && <p className="error-text" role="alert">{error}</p>}
      <div className="row end">
        <button type="button" className="btn" onClick={onCancel}>Cancel</button>
        <button type="submit" className="btn primary" disabled={busy || !version || !empty}>Write the file and lock this copy</button>
      </div>
    </form>
  );
}

function Written({ r }: { r: ExportReport }) {
  return (
    <section className="panel form mv-written" aria-labelledby="h-written" aria-live="polite">
      <h2 id="h-written">The workspace file is ready</h2>
      <dl className="facts">
        <dt>File</dt><dd className="mono">{r.path}</dd>
        <dt>Size</dt><dd>{kb(r.bytes)}, {r.events} changes of history</dd>
      </dl>
      <div className="row">
        <a className="btn primary" href={`/api/moves/exports/${encodeURIComponent(r.file_name)}`} download={r.file_name}>
          Save a copy…
        </a>
      </div>
      <p className="muted small">
        Carry it to the server and import it there. This copy stays read-only. If the import fails, come back here and
        choose “Unlock and keep editing here”.
      </p>
    </section>
  );
}

export function WherePage() {
  const { data: status, error } = useFetch<MovesStatus>('/api/moves/status');
  const { data: lanStatus } = useFetch<LanStatus>('/api/lan/status');
  const setChanging = (_: boolean) => undefined;
  const [moving, setMoving] = useState(false);
  const [sharingForm, setSharingForm] = useState(false);
  const [moveSyncForm, setMoveSyncForm] = useState(false);
  const [linkServerForm, setLinkServerForm] = useState(false);
  const [written, setWritten] = useState<ExportReport | null>(null);
  const [unlocking, setUnlocking] = useState(false);
  const [replacing, setReplacing] = useState(false);
  const [joining, setJoining] = useState(false);
  if (error) return <div className="view"><p className="error-text">{error}</p></div>;
  if (!status) return <div className="view"><p className="muted">Loading…</p></div>;
  const locked = status.locked === true;
  const hosted = lanStatus?.hosted === true;
  const to = host(status.lock?.moved_to);

  const place = locked ? `Moved to ${to}` : hosted ? 'This computer, shared on your network' : status.desktop ? 'This computer' : location.host;
  const meaning = locked
    ? 'The workspace now lives on the server. Reading, History and exports still work here.'
    : hosted
      ? 'This computer hosts the team on your local network while Teambrew is open.'
      : status.desktop
        ? 'Nothing leaves this computer. Browsers, phones and teammates cannot reach it.'
        : 'This team server is the workspace’s home. Its admin moves it with the server’s own backup and restore.';
  const formOpen = moving || sharingForm || moveSyncForm || linkServerForm;

  return (
    <div className="view where-view">
      <header className="page-header"><h1>Where this workspace lives</h1>
        <p className="muted">Where the workspace file is kept, who can reach it, and how to move it.</p>
      </header>
      <section className={`panel where-hero${locked ? ' locked' : hosted ? ' shared' : ''}`} aria-labelledby="h-kept">
        <div className="where-hero-main">
          <span className="where-hero-icon" aria-hidden="true">
            <svg width="26" height="26" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
              {status.desktop && !locked
                ? <><rect x="3" y="4" width="18" height="12" rx="2" /><path d="M8 20h8M12 16v4" />{hosted && <path d="M17 9a5 5 0 0 0-10 0" />}</>
                : <><rect x="4" y="3" width="16" height="7" rx="1.5" /><rect x="4" y="14" width="16" height="7" rx="1.5" /><path d="M8 6.5h.01M8 17.5h.01" /></>}
            </svg>
          </span>
          <div className="grow">
            <h2 id="h-kept" className="kicker">Kept on</h2>
            <p className="where-place">{place}</p>
            <p className="muted small where-meaning">{meaning}</p>
          </div>
          {hosted && <a className="btn" {...linkProps('/settings/sharing')}>Sharing settings</a>}
        </div>
        <dl className="facts where-facts">
          <dt>Status</dt>
          <dd>
            {locked ? <>Moved to <span className="mono">{to}</span>. This copy is read-only.</>
              : hosted ? <>This computer (shared on your network)</>
                : status.desktop ? 'This computer' : <span className="mono">{location.host}</span>}
          </dd>
          <dt>Workspace</dt><dd>{status.workspace_name}</dd>
          {locked && status.lock?.locked_at && (<><dt>Locked</dt><dd>{when(status.lock.locked_at)}</dd></>)}
          {status.data_dir && (<><dt>Data folder</dt><dd className="mono">{status.data_dir}</dd></>)}
          <dt>Version</dt><dd className="mono">Teambrew {status.version}</dd>
        </dl>
      </section>

      {written && <Written r={written} />}

      {status.desktop && moving && !locked && (
        <MoveScreen status={status} onCancel={() => setMoving(false)} onDone={(r) => { setWritten(r); setMoving(false); setChanging(false); }} />
      )}

      {status.desktop && sharingForm && !locked && !hosted && (
        <ShareOnNetworkForm onCancel={() => setSharingForm(false)} onDone={() => { setSharingForm(false); setChanging(false); }} />
      )}

      {status.desktop && moveSyncForm && !locked && !hosted && (
        <MoveAndSyncForm onCancel={() => setMoveSyncForm(false)} onDone={() => { setMoveSyncForm(false); setChanging(false); }} />
      )}

      {status.desktop && linkServerForm && locked && (
        <LinkServerForm defaultAddress={status.lock?.moved_to ?? ''} onCancel={() => setLinkServerForm(false)} onDone={() => { setLinkServerForm(false); setChanging(false); }} />
      )}

      {status.desktop && !formOpen && (
        <section className="mv-chooser" aria-labelledby="h-change">
          <div className="section-head">
            <h2 id="h-change">Change where this workspace lives</h2>
            <p className="muted small">Only the options open from here are listed, each with what it changes first.</p>
          </div>
          <div className="mv-routes">
          {hosted && lanStatus ? (
            <HostedChooserRoutes status={lanStatus} onChanged={() => setChanging(false)} />
          ) : locked ? (
            <>
              <Route title="Unlock and keep editing here" action={<button type="button" className="btn" onClick={() => setUnlocking(true)}>Unlock and keep editing here…</button>}>
                <li>For when the move did not work: the server refused the file, or was never set up.</li>
                <li>This copy becomes a separate fork. Its changes never reach {to}.</li>
                <li>Claude can write here again.</li>
              </Route>
              <Route title="Replace with a backup or a new workspace" action={<button type="button" className="btn" onClick={() => setReplacing(true)}>Replace…</button>}>
                <li>This locked copy is kept as a backup archive, without asking.</li>
                <li>A backup, an exported file or a new workspace opens as this computer’s own.</li>
              </Route>
              <Route title="Link this computer to the server" action={<button type="button" className="btn primary" onClick={() => setLinkServerForm(true)}>Link this computer…</button>}>
                <li>Sign in to {to}, and keep a read-only offline copy on this computer.</li>
              </Route>
            </>
          ) : (
            <>
              <Route title="Move to a server" action={<button type="button" className="btn primary" onClick={() => { setMoving(true); setWritten(null); }}>Move to a server…</button>}>
                <li>The workspace moves, with every project, person and change in its history, to a fresh server you or your admin set up.</li>
                <li>This copy locks read-only when the file is written, so two copies never drift apart.</li>
                <li>People without sign-in become invites on the server; nobody loses their tasks.</li>
                <li>Claude reconnects at the server; writes to this copy are refused.</li>
              </Route>
              <Route title="Replace with a backup or a new workspace" action={<button type="button" className="btn" onClick={() => setReplacing(true)}>Replace…</button>}>
                <li>After you confirm, this workspace is kept as a backup archive.</li>
                <li>Then a backup, an exported file or a new workspace opens as this computer’s own.</li>
              </Route>
              <Route title="Share on my network" action={<button type="button" className="btn" onClick={() => setSharingForm(true)}>Share on my network…</button>}>
                <li>This computer hosts the team while Teambrew is open. Teammates sign in; you set an email and password.</li>
                <li>Your current local file is kept as a backup archive, and your stdio tokens keep working here.</li>
              </Route>
              <Route title="Move and keep a synced copy" action={<button type="button" className="btn" onClick={() => setMoveSyncForm(true)}>Move and keep a synced copy…</button>}>
                <li>Uploads straight to the server, and keeps a read-only copy here.</li>
              </Route>
            </>
          )}
          </div>
        </section>
      )}

      {status.desktop && (
        <section className="panel form" aria-labelledby="h-teams-joined">
          <div className="row">
            <h2 id="h-teams-joined" className="grow">Teams</h2>
            <button type="button" className="btn small" onClick={() => setJoining(true)}>Join a team…</button>
          </div>
          <p className="muted small">
            Teams you join are connections, not workspaces of this computer. Each opens in its own window with its own
            sign-in. The list is kept by this app, not in the workspace.
          </p>
          <TeamList removable />
        </section>
      )}

      <section className="panel form" aria-labelledby="h-where-projects">
        <h2 id="h-where-projects">Joining a workspace that already has data</h2>
        <p className="muted small">
          To move chosen projects into a desktop or team server that already holds other projects, export a project
          bundle and import it as one undoable batch.
        </p>
        <div className="row">
          <a className="btn" {...linkProps('/settings/backups')}>Export or import projects…</a>
        </div>
      </section>

      <UnlockDialog open={unlocking} onClose={() => setUnlocking(false)} movedTo={status.lock?.moved_to ?? null} />
      <ReplaceDialog open={replacing} onClose={() => setReplacing(false)} mode="replace" hasWorkspace={status.state === 'ready'} locked={locked} />
      <JoinTeamDialog open={joining} onClose={() => setJoining(false)} />
    </div>
  );
}

/** The banner every page shows while the workspace is locked after a move. */
export function MovedBanner() {
  const { data: status } = useFetch<MovesStatus>('/api/moves/status');
  const [joining, setJoining] = useState(false);
  const { setError } = useStore();
  if (!status?.locked) return null;
  const movedTo = status.lock?.moved_to ?? null;
  const openServer = async () => {
    if (!movedTo) return;
    try {
      const t = await addTeam(movedTo);
      openTeam(t.id);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };
  return (
    <div className="banner moved" role="status" aria-label="Moved to a server">
      <span className="grow">
        <strong>Moved to a server.</strong> This copy is read-only: the workspace now lives on{' '}
        <span className="mono">{host(movedTo)}</span>.
      </span>
      {status.desktop && (movedTo ? (
        <button type="button" className="btn small" onClick={openServer}>Open the team at {host(movedTo)}</button>
      ) : (
        <button type="button" className="btn small" onClick={() => setJoining(true)}>Join your team server</button>
      ))}
      <a className="btn small" {...linkProps('/where')}>Where it lives</a>
      <JoinTeamDialog open={joining} kind="server" onClose={() => setJoining(false)} />
    </div>
  );
}
