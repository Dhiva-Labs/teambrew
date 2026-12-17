// "Join a team" (plan, 2.3) and the sidebar's Teams group. Joined teams are
// kept by this desktop app, beside the workspace file but never in it; each
// opens in its own window with its own sign-in.
import { useEffect, useRef, useState } from 'react';
import { api } from '../../api';
import { Icon, icons } from '../../components/bits';
import { useFetch, useStore } from '../../store';
import { addTeam, host, openTeam, type MovesStatus, type Team } from './movesApi';

export function JoinTeamDialog({ open, onClose, kind = 'any', initial = '' }: {
  open: boolean;
  onClose: () => void;
  /** Which first-launch card it came from, for the hint. */
  kind?: 'any' | 'network' | 'server';
  initial?: string;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const [address, setAddress] = useState('');
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const { refresh } = useStore();
  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) {
      setAddress(initial);
      setName('');
      setError(null);
      setBusy(false);
      d.showModal();
    }
    if (!open && d.open) d.close();
  }, [open, initial]);
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const t = await addTeam(address, name);
      refresh();
      openTeam(t.id);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <dialog ref={ref} className="dialog moves-dialog" onClose={onClose} aria-labelledby="h-join-team">
      <form onSubmit={submit}>
        <h2 id="h-join-team">Join a team</h2>
        <p className="muted small">
          {kind === 'network'
            ? 'Paste the invite link from your teammate, or type the address of the computer or box that shares the team.'
            : 'Paste your invite link, or type the team server’s address. You sign in there with your own email and password.'}
        </p>
        <label className="field">
          <span>Invite link or address</span>
          <input autoFocus required value={address} onChange={(e) => setAddress(e.target.value)}
            placeholder="plan.example.com" spellCheck={false} autoCapitalize="off" autoComplete="off" />
        </label>
        <label className="field">
          <span>Name in your sidebar (optional)</span>
          <input value={name} maxLength={80} onChange={(e) => setName(e.target.value)} placeholder="Acme agency" />
        </label>
        <p className="muted small">
          The team opens in its own window, with its own sign-in, apart from the workspace on this computer. Addresses
          use https://. Joining a team on your local network, with its certificate check, comes in a later version.
        </p>
        {error && <p className="error-text" role="alert">{error}</p>}
        <div className="row end">
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="submit" className="btn primary" disabled={busy}>Join and open</button>
        </div>
      </form>
    </dialog>
  );
}

/** The joined teams, with Open and Remove: on the /where page and first launch. */
export function TeamList({ removable = false }: { removable?: boolean }) {
  const { data: teams, error } = useFetch<Team[]>('/api/moves/teams');
  const { refresh, setError } = useStore();
  if (error) return <p className="error-text">{error}</p>;
  if (!teams || teams.length === 0) return null;
  const remove = async (t: Team) => {
    try {
      await api.del(`/api/moves/teams/${encodeURIComponent(t.id)}`);
      refresh();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };
  return (
    <ul className="team-list" aria-label="Teams you have joined">
      {teams.map((t) => (
        <li key={t.id}>
          <span className="grow">
            <span className="team-name">{t.name}</span>
            <span className="muted small">Kept on: <span className="mono">{host(t.origin)}</span></span>
          </span>
          <button type="button" className="btn small" onClick={() => openTeam(t.id)}>Open {t.name}</button>
          {removable && (
            <button type="button" className="btn small" onClick={() => remove(t)} aria-label={`Remove ${t.name} from this list`}>
              Remove
            </button>
          )}
        </li>
      ))}
    </ul>
  );
}

/** The sidebar's Teams group (plan, D1): joined teams, and "Join a team". Desktop only. */
export function TeamsGroup() {
  const { data: status } = useFetch<MovesStatus>('/api/moves/status');
  const desktop = status?.desktop === true;
  const { data: teams } = useFetch<Team[]>(desktop ? '/api/moves/teams' : null);
  const [joining, setJoining] = useState(false);
  if (!desktop) return null;
  return (
    <div className="group" role="group" aria-labelledby="h-teams">
      <div className="group-title" id="h-teams">Teams</div>
      {(teams ?? []).map((t) => (
        <button key={t.id} type="button" className="nav-item nav-button team-item" onClick={() => openTeam(t.id)}
          title={`Open ${t.name} in its own window`}>
          <span className="team-lines">
            <span>{t.name}</span>
            <span className="small muted">Kept on: {host(t.origin)}</span>
          </span>
        </button>
      ))}
      <button type="button" className="nav-item nav-button" onClick={() => setJoining(true)}>
        <Icon d={icons.plus} />
        Join a team
      </button>
      <JoinTeamDialog open={joining} onClose={() => setJoining(false)} />
    </div>
  );
}
