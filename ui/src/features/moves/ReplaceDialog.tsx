// "Open a backup or exported workspace" (first launch, plan 9.1) and
// "Replace with a backup or a new workspace…" (the chooser, 2.6 and D1).
// The current workspace is kept as a backup archive first; a file written
// by "Move to a server" opens only after the fork warning.
import { useEffect, useRef, useState } from 'react';
import { api } from '../../api';
import { navigate } from '../../router';
import { useStore } from '../../store';
import { kb, uploadFile, when, type Archive, type Picked } from './movesApi';

const KIND: Record<Archive['kind'], string> = {
  backup: 'Daily backup',
  move: 'Written by Move to a server',
  replaced: 'Workspace kept when it was replaced',
};

export function ReplaceDialog({ open, onClose, mode, hasWorkspace, locked }: {
  open: boolean;
  onClose: () => void;
  /** "open" on first launch; "replace" from the chooser. */
  mode: 'open' | 'replace';
  hasWorkspace: boolean;
  locked: boolean;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  const [archives, setArchives] = useState<Archive[] | null>(null);
  const [picked, setPicked] = useState<Picked | null>(null);
  const [fresh, setFresh] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [fork, setFork] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { refresh } = useStore();

  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) {
      setPicked(null);
      setFresh(false);
      setConfirm(false);
      setFork(false);
      setError(null);
      setBusy(false);
      setArchives(null);
      api.get<Archive[]>('/api/moves/backups').then(setArchives).catch((e) => setError(String(e.message ?? e)));
      d.showModal();
    }
    if (!open && d.open) d.close();
  }, [open]);

  const run = async (f: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await f();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  const pickArchive = (name: string) =>
    run(async () => {
      setFresh(false);
      setPicked(await api.post<Picked>('/api/moves/pick', { name }));
    });
  const pickFile = (file: File | undefined) => {
    if (!file) return;
    run(async () => {
      setFresh(false);
      setPicked(await uploadFile(file));
    });
  };
  const needsConfirm = hasWorkspace && !locked;
  const ready = (picked || fresh) && (!needsConfirm || confirm) && (!picked?.moved || fork);
  const go = () =>
    run(async () => {
      await api.post('/api/moves/replace', { token: picked?.token, confirm, fork });
      onClose();
      navigate('/', true);
      refresh();
    });

  const title = mode === 'open' ? 'Open a backup or exported workspace' : 'Replace with a backup or a new workspace';
  return (
    <dialog ref={ref} className="dialog moves-dialog wide" onClose={onClose} aria-labelledby="h-replace">
      <div className="moves-dialog-body">
        <h2 id="h-replace">{title}</h2>
        <p className="muted small">
          {mode === 'open'
            ? 'Open one of this computer’s backups, or a workspace file carried here from another computer.'
            : 'A backup, an exported file or a new workspace becomes this computer’s own workspace.'}
          {hasWorkspace && (locked
            ? ' This workspace is locked after a move, so it is kept as a backup archive without asking.'
            : ' The workspace here now is kept as a backup archive first.')}
        </p>

        <section aria-labelledby="h-kept-here">
          <h3 id="h-kept-here">Kept on this computer</h3>
          {archives === null && !error && <p className="muted small">Looking for backups…</p>}
          {archives && archives.length === 0 && <p className="muted small">No backups or exported files yet.</p>}
          {archives && archives.length > 0 && (
            <ul className="mv-archive-list">
              {archives.map((a) => (
                <li key={a.name}>
                  <button type="button" className={`mv-archive${picked?.file_name === a.name ? ' on' : ''}`}
                    aria-pressed={picked?.file_name === a.name} onClick={() => pickArchive(a.name)} disabled={busy}>
                    <span className="mv-archive-when">{when(a.taken_at)}</span>
                    <span className="muted small">{KIND[a.kind]} · {kb(a.bytes)}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>

        <section aria-labelledby="h-from-file">
          <h3 id="h-from-file">A file from another computer</h3>
          <div className="row">
            <button type="button" className="btn" onClick={() => fileRef.current?.click()} disabled={busy}>
              Choose a file…
            </button>
            <span className="muted small">A backup (.tar), a Move to a server file, or a workspace database (.db).</span>
          </div>
          <input ref={fileRef} type="file" accept=".tar,.db,application/x-tar" className="sr" tabIndex={-1}
            aria-label="Workspace file" onChange={(e) => pickFile(e.target.files?.[0])} />
        </section>

        {mode === 'replace' && (
          <section aria-labelledby="h-new-ws">
            <h3 id="h-new-ws">A new workspace</h3>
            <label className="mv-check">
              <input type="radio" name="replace-new" checked={fresh} onChange={() => { setPicked(null); setFresh(true); }} />
              Start again with a new, empty workspace on this computer
            </label>
          </section>
        )}

        {picked && (
          <div className="mv-picked" role="status">
            <strong>{picked.workspace_name ?? 'A workspace'}</strong>
            <span className="muted small">
              {picked.written_at ? `Written ${when(picked.written_at)}` : picked.file_name} · {picked.events} changes in its history
            </span>
          </div>
        )}
        {picked?.fork_warning && (
          <div className="fork-warning" role="alert">
            <p>{picked.fork_warning}</p>
            <label className="mv-check">
              <input type="checkbox" checked={fork} onChange={(e) => setFork(e.target.checked)} />
              Open it here as a separate copy
            </label>
          </div>
        )}
        {(picked || fresh) && needsConfirm && (
          <label className="mv-check">
            <input type="checkbox" checked={confirm} onChange={(e) => setConfirm(e.target.checked)} />
            Keep the workspace on this computer as a backup archive, and replace it
          </label>
        )}
        {error && <p className="error-text" role="alert">{error}</p>}
        <div className="row end">
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn primary" disabled={!ready || busy} onClick={go}>
            {fresh ? 'Start the new workspace' : 'Open it'}
          </button>
        </div>
      </div>
    </dialog>
  );
}
