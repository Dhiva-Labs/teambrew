import { useState } from 'react';
import { api, type AppState } from '../api';
import { useStore } from '../store';

function when(iso: string) {
  return new Date(iso).toLocaleString('en-GB', { day: 'numeric', month: 'short', year: 'numeric', hour: '2-digit', minute: '2-digit' });
}

/** The workspace is from a newer Crewline: offer the matching snapshot. */
export function Recovery({ app }: { app: AppState }) {
  const { refresh } = useStore();
  const r = app.recovery!;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const offer = r.offers[0];
  const restore = async (file: string) => {
    setBusy(true);
    try {
      await api.post('/api/recovery/restore', { snapshot: file });
      refresh();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setBusy(false);
    }
  };
  return (
    <div className="center-page">
      <div className="panel setup">
        <h1>This workspace is from a newer Crewline</h1>
        <p>
          It was saved by a newer version of Crewline (schema {r.file_schema}). This version understands schema{' '}
          {r.program_schema}, so it has not opened or changed the file.
        </p>
        {offer ? (
          <>
            <p>
              You can restore the snapshot taken before that upgrade, from <strong>{when(offer.taken_at)}</strong>.
              Changes made after it are lost. The newer file is kept in the snapshots folder, so installing the newer
              Crewline again can still open it.
            </p>
            <button type="button" className="btn primary big" disabled={busy} onClick={() => restore(offer.path.split('/').pop()!)}>
              Restore the snapshot from {when(offer.taken_at)}
            </button>
          </>
        ) : (
          <p>
            No snapshot from before that upgrade is on this computer. Install the newer Crewline again, or restore a
            backup with <code>crewline restore</code>.
          </p>
        )}
        {error && <p className="error-text" role="alert">{error}</p>}
        <p className="muted small">
          Data folder: <span className="mono">{app.data_dir}</span>
        </p>
      </div>
    </div>
  );
}
