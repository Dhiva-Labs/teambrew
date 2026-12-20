// "Join a team" (plan, 2.3 and L2 2.7) and the sidebar's Teams group.
// Joined teams are kept by this desktop app, beside the workspace file but
// never in it; each opens in its own window with its own session partition,
// and LAN teams pin strictly to their team CA (never trusting system roots).
import { useEffect, useRef, useState } from 'react';
import { api } from '../../api';
import { Icon, icons } from '../../components/bits';
import { TeamOfflineControl } from '../sync';
import { useFetch, useStore } from '../../store';
import {
  addTeam,
  checkTeamReachability,
  claimLanServer,
  discoverLanTeams,
  host,
  joinLanTeam,
  openTeam,
  probeLanHost,
  updateTeamAddress,
  type DiscoveredTeam,
  type LanProbe,
  type MovesStatus,
  type Team,
  type TeamReachability,
} from './movesApi';

function looksLikeLanInvite(s: string): boolean {
  const t = s.trim();
  return t.startsWith('https://') && t.includes('#') && t.includes('ca=') && t.includes('id=');
}

function looksLikeTypedLan(s: string): boolean {
  const t = s.trim().replace(/^https?:\/\//i, '').split('/')[0];
  if (!t) return false;
  const h = t.startsWith('[') ? t.slice(1, t.indexOf(']')) : t.split(':')[0];
  return (
    h.endsWith('.local') ||
    /^10\./.test(h) ||
    /^192\.168\./.test(h) ||
    /^172\.(1[6-9]|2\d|3[01])\./.test(h) ||
    /^100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])\./.test(h) ||
    /:4730\d$/.test(t)
  );
}

function looksLikeSetupString(s: string): boolean {
  const t = s.trim();
  return t.startsWith('https://') && t.includes('/setup-server#') && t.includes('token=');
}

/** "I'm setting up this server (I have the admin key)": the owner of an
 * office LAN box pastes the setup string `crewline init --lan` printed (or
 * the address, fingerprint and key apart). Crewline checks the box against
 * the pinned team CA and the key, then opens the server's own setup in the
 * team's window: owner, workspace, email, checks. */
export function ClaimServerForm({ onDone, onBack }: { onDone: () => void; onBack: () => void }) {
  const [setup, setSetup] = useState('');
  const [split, setSplit] = useState(false);
  const [address, setAddress] = useState('');
  const [fingerprint, setFingerprint] = useState('');
  const [key, setKey] = useState('');
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const { refresh } = useStore();

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const body = split
        ? { address: address.trim(), fingerprint: fingerprint.trim(), key: key.trim(), name: name.trim() || undefined }
        : { setup: setup.trim(), name: name.trim() || undefined };
      if (!split && !looksLikeSetupString(setup)) {
        throw new Error('That is not a setup string. It starts with https:// and has /setup-server#token= in it. Or enter the address, fingerprint and key apart.');
      }
      const t = await claimLanServer(body);
      refresh();
      openTeam(t.id);
      onDone();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  };

  return (
    <form onSubmit={submit} aria-label="Set up this server">
      <h2 id="h-join-team">Set up your team server</h2>
      <p className="muted small">
        You ran <code>crewline init --lan</code> on the office machine, and it printed an admin key. Paste what it
        printed here. Crewline checks that machine’s certificate, then opens its setup: your name, email and password,
        then the workspace. After that you are its owner, with Admin in the team window.
      </p>
      {!split ? (
        <label className="field">
          <span>Setup string</span>
          <textarea
            autoFocus
            required
            rows={3}
            value={setup}
            onChange={(e) => setSetup(e.target.value)}
            placeholder="https://192.168.1.20:47300/setup-server#token=…&ca=…"
            spellCheck={false}
            autoCapitalize="off"
            autoComplete="off"
          />
        </label>
      ) : (
        <>
          <label className="field">
            <span>Server address</span>
            <input autoFocus required value={address} onChange={(e) => setAddress(e.target.value)}
              placeholder="192.168.1.20:47300" spellCheck={false} autoCapitalize="off" autoComplete="off" />
          </label>
          <label className="field">
            <span>Team CA fingerprint</span>
            <input required value={fingerprint} onChange={(e) => setFingerprint(e.target.value)}
              placeholder="ABCD-EFGH-IJKL-MNOP" spellCheck={false} autoCapitalize="characters" autoComplete="off" />
          </label>
          <label className="field">
            <span>Admin key</span>
            <input required value={key} onChange={(e) => setKey(e.target.value)}
              spellCheck={false} autoCapitalize="off" autoComplete="off" />
          </label>
        </>
      )}
      <label className="field">
        <span>Name in your sidebar (optional)</span>
        <input value={name} maxLength={80} onChange={(e) => setName(e.target.value)} placeholder="Office" />
      </label>
      <p className="muted small">
        <button type="button" className="btn small" onClick={() => setSplit((v) => !v)}>
          {split ? 'Paste the setup string instead' : 'Enter the address, fingerprint and key apart'}
        </button>
      </p>
      <p className="muted small">
        The admin key works once and runs out after 7 days. Lost it, or it ran out? On the server run{' '}
        <code>crewline admin-key</code> for a new one; the old one stops working.
      </p>
      {error && <p className="error-text" role="alert">{error}</p>}
      <div className="row end">
        <button type="button" className="btn" onClick={onBack} disabled={busy}>Back</button>
        <button type="submit" className="btn primary" disabled={busy}>
          {busy ? 'Checking the server…' : 'Check and set up'}
        </button>
      </div>
    </form>
  );
}

export function JoinTeamDialog({ open, onClose, kind = 'any', initial = '' }: {
  open: boolean;
  onClose: () => void;
  /** Which first-launch card it came from, for the hint. */
  kind?: 'any' | 'network' | 'server' | 'claim';
  initial?: string;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const [address, setAddress] = useState('');
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [discovering, setDiscovering] = useState(false);
  const [discovered, setDiscovered] = useState<DiscoveredTeam[] | null>(null);
  const [probed, setProbed] = useState<LanProbe | null>(null);
  const [claiming, setClaiming] = useState(false);
  const { refresh } = useStore();

  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) {
      setAddress(initial);
      setName('');
      setError(null);
      setBusy(false);
      setDiscovered(null);
      setProbed(null);
      setClaiming(kind === 'claim');
      d.showModal();
    }
    if (!open && d.open) d.close();
  }, [open, initial, kind]);

  const scanNetwork = async () => {
    setDiscovering(true);
    setError(null);
    try {
      const found = await discoverLanTeams();
      setDiscovered(found);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setDiscovering(false);
    }
  };

  const probeAddress = async (target: string, suggestedName?: string | null) => {
    setBusy(true);
    setError(null);
    setProbed(null);
    try {
      const p = await probeLanHost(target);
      setAddress(target);
      if (suggestedName && !name) setName(suggestedName);
      setProbed(p);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const confirmProbed = async () => {
    if (!probed) return;
    setBusy(true);
    setError(null);
    try {
      const t = await joinLanTeam({
        address: probed.origin,
        ca_pin: probed.ca_pin,
        confirmed: true,
        name: name.trim() || undefined,
      });
      refresh();
      openTeam(t.id);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (probed) {
      await confirmProbed();
      return;
    }
    if (looksLikeSetupString(address)) {
      setClaiming(true);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      if (looksLikeLanInvite(address)) {
        const t = await joinLanTeam({ invite_link: address.trim(), name: name.trim() || undefined });
        refresh();
        openTeam(t.id);
        onClose();
        return;
      }
      if (kind === 'network' || looksLikeTypedLan(address)) {
        const p = await probeLanHost(address.trim());
        setProbed(p);
        setBusy(false);
        return;
      }
      const t = await addTeam(address, name);
      refresh();
      openTeam(t.id);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  };

  return (
    <dialog ref={ref} className="dialog moves-dialog" onClose={onClose} aria-labelledby="h-join-team">
      {claiming ? (
        <ClaimServerForm onDone={onClose} onBack={() => setClaiming(false)} />
      ) : (
      <form onSubmit={submit}>
        <h2 id="h-join-team">Join a team</h2>
        <p className="muted small">
          {kind === 'network'
            ? 'Paste the invite link or QR text from your teammate, find teams on this network, or type the host address.'
            : 'Paste your invite link, find a team on this network, or type the team server’s address. You sign in there with your own email and password.'}
        </p>

        {!probed ? (
          <>
            <label className="field">
              <span>Invite link or address</span>
              <input
                autoFocus
                required
                value={address}
                onChange={(e) => setAddress(e.target.value)}
                placeholder={kind === 'network' ? '192.168.1.5:47300 or invite link' : 'plan.example.com'}
                spellCheck={false}
                autoCapitalize="off"
                autoComplete="off"
              />
            </label>
            <label className="field">
              <span>Name in your sidebar (optional)</span>
              <input value={name} maxLength={80} onChange={(e) => setName(e.target.value)} placeholder="Acme agency" />
            </label>

            <div className="row wrap">
              <button type="button" className="btn small" disabled={discovering || busy} onClick={scanNetwork}>
                {discovering ? 'Searching local network…' : 'Find teams on this network'}
              </button>
              <button type="button" className="btn small" disabled={busy} onClick={() => setClaiming(true)}>
                I’m setting up this server (I have the admin key)
              </button>
            </div>

            {discovered !== null && (
              <div className="field">
                {discovered.length === 0 ? (
                  <p className="muted small">No teams advertised on this network right now. Paste an invite link or type the host address instead.</p>
                ) : (
                  <ul className="team-list" aria-label="Teams found on this network">
                    {discovered.map((d) => (
                      <li key={`${d.short_id}-${d.address}`}>
                        <span className="grow">
                          <span className="team-name">{d.name || d.host}</span>
                          <span className="muted small mono">{d.address} · CA {d.ca_hex16}…</span>
                        </span>
                        <button type="button" className="btn small" disabled={busy} onClick={() => probeAddress(d.address, d.name)}>
                          Check fingerprint
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            )}

            <p className="muted small">
              The team opens in its own window, with its own sign-in, apart from the workspace on this computer. Local
              network teams pin strictly to the team CA fingerprint and never trust system roots.
            </p>
          </>
        ) : (
          <div className="field">
            <p className="muted small">
              Compare this certificate fingerprint with the host’s <strong>Sharing</strong> panel (or{' '}
              <code>crewline tls show-ca</code>). Only continue if every character matches.
            </p>
            <dl className="facts">
              <dt>Host</dt><dd className="mono">{probed.origin}</dd>
              <dt>Team CA fingerprint</dt><dd className="mono">{probed.ca_fingerprint}</dd>
            </dl>
          </div>
        )}

        {error && <p className="error-text" role="alert">{error}</p>}
        <div className="row end">
          {probed ? (
            <>
              <button type="button" className="btn" onClick={() => setProbed(null)} disabled={busy}>Back</button>
              <button type="submit" className="btn primary" disabled={busy}>
                {busy ? 'Joining…' : 'Fingerprint matches — join and open'}
              </button>
            </>
          ) : (
            <>
              <button type="button" className="btn" onClick={onClose}>Cancel</button>
              <button type="submit" className="btn primary" disabled={busy}>
                {busy ? 'Checking…' : 'Join and open'}
              </button>
            </>
          )}
        </div>
      </form>
      )}
    </dialog>
  );
}

function ReachNewAddressDialog({ team, onClose }: { team: Team | null; onClose: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  const [address, setAddress] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { refresh } = useStore();

  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (team && !d.open) {
      setAddress(host(team.origin));
      setError(null);
      setBusy(false);
      d.showModal();
    }
    if (!team && d.open) d.close();
  }, [team]);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!team) return;
    setBusy(true);
    setError(null);
    try {
      await updateTeamAddress(team.id, address.trim());
      refresh();
      openTeam(team.id);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  };

  return (
    <dialog ref={ref} className="dialog moves-dialog" onClose={onClose} aria-labelledby="h-reach-new">
      <form onSubmit={submit}>
        <h2 id="h-reach-new">Reach {team?.name} at a new address…</h2>
        <p className="muted small">
          Type the team host’s new IP address or hostname. Crewline verifies the same pinned team certificate before
          connecting.
        </p>
        <label className="field">
          <span>New address</span>
          <input
            autoFocus
            required
            value={address}
            onChange={(e) => setAddress(e.target.value)}
            placeholder="192.168.1.25:47300"
            spellCheck={false}
            autoCapitalize="off"
          />
        </label>
        {error && <p className="error-text" role="alert">{error}</p>}
        <div className="row end">
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="submit" className="btn primary" disabled={busy}>
            {busy ? 'Checking…' : 'Update address and open'}
          </button>
        </div>
      </form>
    </dialog>
  );
}

/** The joined teams, with Open, Reach at a new address, and Remove: on /where and first launch. */
export function TeamList({ removable = false }: { removable?: boolean }) {
  const { data: teams, error } = useFetch<Team[]>('/api/moves/teams');
  const { refresh, setError } = useStore();
  const [relocating, setRelocating] = useState<Team | null>(null);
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
    <>
      <ul className="team-list" aria-label="Teams you have joined">
        {teams.map((t) => (
          <li key={t.id} style={{ flexWrap: 'wrap' }}>
            <span className="grow">
              <span className="team-name">{t.name}</span>
              <span className="muted small">
                {t.reachable === false ? `Can't reach ${t.name} · ` : ''}
                Kept on: <span className="mono">{host(t.origin)}</span>
              </span>
            </span>
            <button type="button" className="btn small" onClick={() => openTeam(t.id)}>Open {t.name}</button>
            <button type="button" className="btn small" onClick={() => setRelocating(t)}>
              Reach {t.name} at a new address…
            </button>
            {removable && (
              <button type="button" className="btn small" onClick={() => remove(t)} aria-label={`Remove ${t.name} from this list`}>
                Remove
              </button>
            )}
            {removable && (
              <div style={{ flexBasis: '100%', marginTop: 6 }}>
                <TeamOfflineControl team={t} />
              </div>
            )}
          </li>
        ))}
      </ul>
      <ReachNewAddressDialog team={relocating} onClose={() => setRelocating(null)} />
    </>
  );
}

/** The sidebar's Teams group (plan, D1 & L2): joined teams (with "Can't reach"
 * when a host is closed), and "Join a team". Desktop only. */
export function TeamsGroup() {
  const { data: status } = useFetch<MovesStatus>('/api/moves/status');
  const desktop = status?.desktop === true;
  const { data: teams } = useFetch<Team[]>(desktop ? '/api/moves/teams' : null);
  const [reach, setReach] = useState<Record<string, TeamReachability>>({});
  const [joining, setJoining] = useState(false);

  useEffect(() => {
    if (!desktop || !teams || teams.length === 0) return;
    let alive = true;
    const poll = () => {
      checkTeamReachability()
        .then((rows) => {
          if (!alive) return;
          const map: Record<string, TeamReachability> = {};
          for (const r of rows) map[r.id] = r;
          setReach(map);
        })
        .catch(() => undefined);
    };
    poll();
    const timer = window.setInterval(poll, 30_000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [desktop, teams]);

  if (!desktop) return null;
  return (
    <div className="group" role="group" aria-labelledby="h-teams">
      <div className="group-title" id="h-teams">Teams</div>
      {(teams ?? []).map((t) => {
        const st = reach[t.id];
        const unreachable = st ? !st.reachable : t.reachable === false;
        return (
          <button
            key={t.id}
            type="button"
            className="nav-item nav-button team-item"
            onClick={() => openTeam(t.id)}
            title={unreachable ? `Can't reach ${t.name} right now` : `Open ${t.name} in its own window`}
          >
            <span className="team-lines">
              <span>{t.name}</span>
              <span className="small muted">
                {unreachable ? "Can't reach" : `Kept on: ${host(t.origin)}`}
              </span>
            </span>
          </button>
        );
      })}
      <button type="button" className="nav-item nav-button" onClick={() => setJoining(true)}>
        <Icon d={icons.plus} />
        Join a team
      </button>
      <JoinTeamDialog open={joining} onClose={() => setJoining(false)} />
    </div>
  );
}
