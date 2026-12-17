import { useState } from 'react';
import { api } from '../api';
import { useStore } from '../store';

/** First launch on this computer: your name and a workspace name. */
export function Setup() {
  const { refresh } = useStore();
  const [name, setName] = useState('');
  const [ws, setWs] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const tz = Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      await api.post('/api/setup', { your_name: name, workspace_name: ws, timezone: tz });
      refresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  };
  return (
    <div className="center-page">
      <form className="panel setup" onSubmit={submit}>
        <h1>Welcome to Crewline</h1>
        <p className="muted">
          This workspace is kept on this computer. Nothing leaves it, and there is no account to make.
        </p>
        <label className="field">
          <span>Your name</span>
          <input autoFocus required value={name} onChange={(e) => setName(e.target.value)} maxLength={80} />
        </label>
        <label className="field">
          <span>Workspace name</span>
          <input required value={ws} onChange={(e) => setWs(e.target.value)} maxLength={80} placeholder="Northwind Studio" />
        </label>
        <p className="muted small">
          Timezone: <span className="mono">{tz}</span>, from this computer. Working days: Monday to Friday.
        </p>
        {error && <p className="error-text" role="alert">{error}</p>}
        <button type="submit" className="btn primary big" disabled={busy}>
          Create workspace
        </button>
      </form>
    </div>
  );
}
