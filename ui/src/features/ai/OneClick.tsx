// One-click Claude (desktop): one "Connect Claude" button sets up every
// Claude app found on this computer, with plain per-app progress. The cards
// per app, the teams and the technical details come after, and only the
// details say MCP, stdio, token or JSON.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../../api';
import { openTeam } from '../moves/movesApi';
import { Icon, icons } from '../../components/bits';

export type ClientId = 'claude-desktop' | 'claude-code' | 'vscode' | 'vscode-insiders' | 'vscodium';
export type ClientState = 'not_found' | 'available' | 'connected' | 'needs_reconnect' | 'foreign' | 'problem';

export type ClientStatus = {
  id: ClientId;
  label: string;
  installed: boolean;
  state: ClientState;
  config_path: string;
  entry: { name: string; ours: boolean; command: string | null; args: string[]; why: string | null } | null;
  other_entries: string[];
  problem: string | null;
  skills: { installed: string[]; outdated: string[]; foreign: string[]; missing: string[] } | null;
  running: boolean | null;
  restart_hint: string | null;
  get_url: string;
  uses_cli: boolean;
};

export type TeamStatus = {
  id: string;
  name: string;
  origin: string;
  reachable: boolean | null;
  entry_name: string;
  clients: ClientStatus[];
};

export type ClaudeClients =
  | {
      available: true;
      os: 'linux' | 'macos' | 'windows';
      host: string;
      program: string;
      data_dir: string;
      entry_name: string;
      /** The desktop window makes team keys with its sign-in to each team. */
      team_keys: boolean;
      clients: ClientStatus[];
      teams: TeamStatus[];
    }
  | { available: false; reason: string };

type Outcome = {
  id: ClientId;
  label: string;
  entry_name: string;
  config_path: string;
  changed: boolean;
  backup: string | null;
  used_cli: boolean;
  skills: string[];
  running: boolean | null;
  restart_hint: string | null;
  notes: string[];
};

type ErrorCode = 'not_installed' | 'foreign' | 'unreadable' | 'write_failed' | 'token' | 'needs_token';
type ChangeAnswer = { ok: boolean; outcome?: Outcome; error?: { code: ErrorCode; message: string }; status: ClientStatus };

type Phase =
  | { kind: 'waiting' }
  | { kind: 'working'; undo: boolean }
  | { kind: 'done'; outcome: Outcome; undo: boolean }
  | { kind: 'error'; code: ErrorCode; message: string; undo: boolean };

/** What each app is, in a line. */
const ABOUT: Record<ClientId, string> = {
  'claude-desktop': 'The Claude app for your desktop.',
  'claude-code': 'In the terminal, and the Claude Code extensions for VS Code and JetBrains. Adds five Teambrew skills.',
  vscode: 'Agent mode in VS Code’s own chat.',
  'vscode-insiders': 'Agent mode in VS Code Insiders’ chat.',
  vscodium: 'Agent mode in VSCodium’s chat.',
};

const STATE_CHIP: Record<ClientState, { text: string; tone: 'ok' | 'risk' | 'plain' | 'muted' }> = {
  connected: { text: 'Connected', tone: 'ok' },
  available: { text: 'Not connected', tone: 'plain' },
  needs_reconnect: { text: 'Needs reconnecting', tone: 'risk' },
  foreign: { text: 'Needs your OK', tone: 'risk' },
  problem: { text: 'Can’t change it', tone: 'risk' },
  not_found: { text: 'Not on this computer', tone: 'muted' },
};

/** Messages for the main view: no file formats or protocol names. */
function plainError(code: ErrorCode, label: string): string {
  switch (code) {
    case 'foreign':
      return `${label} already has a Teambrew connection that Teambrew didn’t add.`;
    case 'unreadable':
      return `${label}’s settings file has something Teambrew can’t read, so Teambrew left it alone.`;
    case 'write_failed':
      return `Teambrew couldn’t save ${label}’s settings.`;
    case 'not_installed':
      return `${label} isn’t on this computer any more.`;
    case 'token':
      return `Teambrew couldn’t give ${label} access to this workspace.`;
    case 'needs_token':
      return 'Paste the key from the team first.';
  }
}

function restartLine(o: Outcome, undo: boolean): string {
  if (!o.changed) return undo ? 'Nothing to remove.' : 'Already set up.';
  const open = o.running ? ` ${o.label} is open now, so restart it.` : '';
  if (undo) return `Removed.${open}`;
  switch (o.id) {
    case 'claude-desktop':
      return o.running ? 'Done. Quit and reopen Claude Desktop to start using Teambrew.' : 'Done. Open Claude Desktop to start using Teambrew.';
    case 'claude-code':
      return 'Done. Start a new Claude Code session to use Teambrew.';
    default:
      return o.running ? `Done. Reload the ${o.label} window to use Teambrew.` : `Done. Open ${o.label} to use Teambrew.`;
  }
}

function useClaudeClients() {
  const [data, setData] = useState<ClaudeClients | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const load = useCallback(async () => {
    setLoading(true);
    try {
      setData(await api.get<ClaudeClients>('/api/ai/claude/clients'));
      setError(null);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  }, []);
  useEffect(() => {
    void load();
  }, [load]);
  return { data, error, loading, load, setData };
}

async function change(client: ClientId, undo: boolean, extra: { team?: string; token?: string; replace?: boolean } = {}): Promise<ChangeAnswer> {
  return api.post<ChangeAnswer>(`/api/ai/claude/${undo ? 'disconnect' : 'connect'}`, { client, ...extra });
}

function StatusDot({ phase, state }: { phase?: Phase; state: ClientState }) {
  if (phase?.kind === 'working' || phase?.kind === 'waiting')
    return <span className="cc-dot cc-spin" aria-hidden="true" />;
  const tone =
    phase?.kind === 'error' ? (phase.code === 'needs_token' ? 'warn' : 'bad') : phase?.kind === 'done' || state === 'connected' ? 'ok' : state === 'not_found' ? 'off' : state === 'available' ? 'idle' : 'warn';
  return (
    <span className={`cc-dot cc-d-${tone}`} aria-hidden="true">
      {tone === 'ok' && <Icon d={icons.check} size={12} />}
    </span>
  );
}

function Details({ s, data, outcome, error }: { s: ClientStatus; data: Extract<ClaudeClients, { available: true }>; outcome?: Outcome; error?: string }) {
  return (
    <details className="cc-details">
      <summary>Details</summary>
      <dl>
        <dt>Settings file</dt>
        <dd className="mono">{s.config_path}</dd>
        <dt>Server entry</dt>
        <dd className="mono">{s.entry?.name ?? data.entry_name} (MCP over stdio)</dd>
        <dt>Runs</dt>
        <dd className="mono">{data.program} mcp --data-dir {data.data_dir}</dd>
        <dt>Access</dt>
        <dd>Its own read-write stdio token, “{s.label} on {data.host}”, kept in the settings file. Disconnecting revokes it.</dd>
        {s.skills && (
          <>
            <dt>Skills</dt>
            <dd>
              {s.skills.installed.length > 0 ? `Installed: ${s.skills.installed.map((n) => `teambrew-${n}`).join(', ')}` : 'Not installed yet'}
              {s.skills.foreign.length > 0 && `. Your own folders kept: ${s.skills.foreign.map((n) => `teambrew-${n}`).join(', ')}`}
            </dd>
          </>
        )}
        {s.entry?.why && (
          <>
            <dt>Why reconnect</dt>
            <dd>{s.entry.why}</dd>
          </>
        )}
        {s.entry && !s.entry.ours && (
          <>
            <dt>Existing entry</dt>
            <dd className="mono">{[s.entry.command, ...s.entry.args].filter(Boolean).join(' ') || '(no command)'}</dd>
          </>
        )}
        {s.problem && (
          <>
            <dt>Problem</dt>
            <dd>{s.problem}</dd>
          </>
        )}
        {error && (
          <>
            <dt>What went wrong</dt>
            <dd>{error}</dd>
          </>
        )}
        {outcome?.backup && (
          <>
            <dt>Backup</dt>
            <dd className="mono">{outcome.backup}</dd>
          </>
        )}
        {outcome?.notes.map((n, i) => (
          <dd key={i} className="cc-note">{n}</dd>
        ))}
        {s.uses_cli && <dd className="cc-note">Set up with Claude Code’s own <span className="mono">claude mcp</span> command.</dd>}
      </dl>
    </details>
  );
}

/** One app: its status, and Connect, Reconnect or Disconnect. */
function ClientCard({
  s,
  phase,
  data,
  onRun,
}: {
  s: ClientStatus;
  phase?: Phase;
  data: Extract<ClaudeClients, { available: true }>;
  onRun: (id: ClientId, undo: boolean, replace?: boolean) => void;
}) {
  const busy = phase?.kind === 'working' || phase?.kind === 'waiting';
  const chip = STATE_CHIP[s.state];
  const [asking, setAsking] = useState(false);
  return (
    <article className="cc-card" data-client={s.id} data-state={s.state} aria-labelledby={`cc-${s.id}`}>
      <div className="cc-card-head">
        <StatusDot phase={phase} state={s.state} />
        <h3 id={`cc-${s.id}`}>{s.label}</h3>
        <span className={`chip cc-chip cc-chip-${chip.tone}`}>{chip.text}</span>
      </div>
      <p className="muted small">{ABOUT[s.id]}</p>
      {s.state === 'foreign' && (
        <p className="small cc-warn">It already has a “{s.entry?.name}” connection that Teambrew didn’t add. Replace it with Teambrew’s, or leave it as it is.</p>
      )}
      {s.state === 'needs_reconnect' && <p className="small cc-warn">{s.entry?.why ?? 'Its connection is out of date.'}</p>}
      {s.state === 'problem' && <p className="small cc-warn">Teambrew can’t read its settings file, so it leaves it alone. See Details.</p>}
      {phase?.kind === 'done' && <p className="small cc-ok" role="status">{restartLine(phase.outcome, phase.undo)}</p>}
      {phase?.kind === 'error' && (
        <p className="small error-text" role="alert">
          {plainError(phase.code, s.label)}
          {(phase.code === 'write_failed' || phase.code === 'unreadable') && ' Details says why; Other ways to connect, below, shows what to add by hand.'}
        </p>
      )}
      <div className="cc-actions">
        {s.state === 'connected' && !asking && (
          <button type="button" className="btn small" disabled={busy} onClick={() => setAsking(true)} aria-label={`Disconnect ${s.label}`}>
            Disconnect
          </button>
        )}
        {s.state === 'connected' && asking && (
          <span className="cc-confirm" role="group" aria-label={`Disconnect ${s.label}?`}>
            <span className="small">Claude in {s.label} stops reaching Teambrew.</span>
            <button type="button" className="btn small danger" autoFocus onClick={() => { setAsking(false); onRun(s.id, true); }}>
              Disconnect
            </button>
            <button type="button" className="btn small" onClick={() => setAsking(false)}>Cancel</button>
          </span>
        )}
        {(s.state === 'available' || s.state === 'needs_reconnect') && (
          <button type="button" className="btn small primary" disabled={busy} onClick={() => onRun(s.id, false)}>
            {busy ? 'Connecting…' : phase?.kind === 'error' && !phase.undo ? 'Retry' : s.state === 'available' ? 'Connect' : 'Reconnect'}
          </button>
        )}
        {s.state === 'foreign' && (
          <button type="button" className="btn small" disabled={busy} onClick={() => onRun(s.id, false, true)}>
            Replace it
          </button>
        )}
        {phase?.kind === 'error' && phase.undo && s.state !== 'foreign' && (
          <button type="button" className="btn small" onClick={() => onRun(s.id, true)}>Retry</button>
        )}
        {s.state === 'needs_reconnect' && (
          <button type="button" className="btn small" disabled={busy} onClick={() => onRun(s.id, true)}>Disconnect</button>
        )}
      </div>
      {s.state !== 'not_found' && <Details s={s} data={data} outcome={phase?.kind === 'done' ? phase.outcome : undefined} error={phase?.kind === 'error' ? phase.message : undefined} />}
    </article>
  );
}

/** A joined team: the same entries, run through Teambrew's bridge. The
 * window makes a key for each app on the team with its sign-in there; a
 * pasted key is the fallback. */
type TeamResult = { label: string; ok: boolean; text: string };

function TeamCard({
  team,
  data,
  onChanged,
  signIn,
}: {
  team: TeamStatus;
  data: Extract<ClaudeClients, { available: true }>;
  onChanged: () => void;
  /** Connect Claude found that the team isn't signed in. */
  signIn?: boolean;
}) {
  const found = team.clients.filter((c) => c.installed);
  const connected = found.filter((c) => c.state === 'connected');
  const [mode, setMode] = useState<'idle' | 'signin' | 'paste'>(signIn ? 'signin' : 'idle');
  useEffect(() => {
    if (signIn) setMode('signin');
  }, [signIn]);
  const [key, setKey] = useState('');
  const [busy, setBusy] = useState(false);
  const [results, setResults] = useState<TeamResult[]>([]);
  const run = async (undo: boolean, pasted?: string) => {
    setBusy(true);
    const out: TeamResult[] = [];
    const list = undo ? connected : found.filter((c) => c.state !== 'foreign' && c.state !== 'problem' && (pasted || c.state !== 'connected'));
    let needSignIn = false;
    for (const c of list) {
      try {
        const r = await change(c.id, undo, { team: team.id, token: pasted });
        if (!r.ok && r.error?.code === 'needs_token') {
          if (pasted) out.push({ label: c.label, ok: false, text: 'That key doesn’t look right. Copy it again from the team.' });
          else needSignIn = true;
          break;
        }
        out.push({ label: c.label, ok: r.ok, text: r.ok ? (undo ? 'Removed, and its key revoked on the team.' : 'Done.') : plainError(r.error!.code, c.label) });
      } catch (e) {
        out.push({ label: c.label, ok: false, text: e instanceof Error ? e.message : String(e) });
      }
    }
    setResults(out);
    setBusy(false);
    if (needSignIn) setMode('signin');
    else if (out.every((r) => r.ok)) {
      setMode('idle');
      setKey('');
    }
    onChanged();
  };
  const connectLabel = connected.length ? 'Reconnect' : 'Connect';
  return (
    <article className="cc-card cc-team" data-team={team.id} aria-labelledby={`cc-team-${team.id}`}>
      <div className="cc-card-head">
        <span className={`cc-dot ${connected.length ? 'cc-d-ok' : 'cc-d-idle'}`} aria-hidden="true">{connected.length > 0 && <Icon d={icons.check} size={12} />}</span>
        <h3 id={`cc-team-${team.id}`} className="cc-ellipsis" title={team.name}>{team.name}</h3>
        <span className={`chip cc-chip cc-chip-${connected.length ? 'ok' : 'plain'}`}>
          {connected.length === 0
            ? 'Not connected'
            : connected.length === found.length
              ? found.length === 1 ? 'Connected' : `Connected in all ${found.length}`
              : `Connected in ${connected.length} of ${found.length}`}
        </span>
      </div>
      <p className="muted small cc-ellipsis" title={team.origin}>{team.origin.replace(/^https?:\/\//, '')}</p>
      {team.reachable === false && (
        <p className="small cc-warn">Teambrew can’t reach this team right now. Connect it once it’s back; until then Claude reads your offline copy.</p>
      )}
      {found.length === 0 && <p className="small muted">Install a Claude app first, then connect this team to it.</p>}
      {results.length > 0 && (
        <ul className="cc-results" role="status">
          {results.map((r) => (
            <li key={r.label} className={r.ok ? 'cc-ok' : 'error-text'}>
              <strong>{r.label}:</strong> {r.text}
            </li>
          ))}
        </ul>
      )}
      {mode === 'signin' && (
        <div className="cc-signin" role="status">
          <p className="small cc-warn">Sign in to {team.name} first, then connect again. Teambrew makes a key for each app with your sign-in there.</p>
          <div className="cc-actions">
            <button type="button" className="btn small primary" onClick={() => openTeam(team.id)}>Open {found.length ? 'the team' : team.name} to sign in</button>
            <button type="button" className="btn small" disabled={busy} onClick={() => void run(false)}>{busy ? 'Connecting…' : 'Connect again'}</button>
            <button type="button" className="btn small" onClick={() => setMode('paste')}>Paste a key instead</button>
          </div>
        </div>
      )}
      {mode === 'paste' && (
        <form className="cc-key" onSubmit={(e) => { e.preventDefault(); void run(false, key.trim()); }}>
          <label className="field">
            <span>Key from the team</span>
            <input type="password" autoComplete="off" spellCheck={false} value={key} onChange={(e) => setKey(e.target.value)} placeholder="crw_…" autoFocus />
          </label>
          <p className="muted small">
            Open {team.name} in Teambrew, go to Settings → Claude → Advanced, and make a new key for Claude, choosing http. Copy it and paste it here. It lets Claude act as you on the team.
          </p>
          <div className="cc-actions">
            <button type="submit" className="btn small primary" disabled={busy || !key.trim()}>
              {busy ? 'Connecting…' : `Connect ${found.length === 1 ? found[0].label : `${found.length} apps`}`}
            </button>
            <button type="button" className="btn small" onClick={() => setMode(data.team_keys ? 'signin' : 'idle')}>Cancel</button>
          </div>
        </form>
      )}
      {mode === 'idle' && (
        <div className="cc-actions">
          {found.length > 0 && (
            <button
              type="button"
              className="btn small primary"
              disabled={busy}
              onClick={() => (data.team_keys ? void run(false) : setMode('paste'))}
            >
              {busy ? 'Connecting…' : connectLabel}
            </button>
          )}
          {connected.length > 0 && (
            <button type="button" className="btn small" disabled={busy} onClick={() => void run(true)}>Disconnect</button>
          )}
        </div>
      )}
      <details className="cc-details">
        <summary>Details</summary>
        <dl>
          <dt>Server entry</dt>
          <dd className="mono">{team.entry_name}</dd>
          <dt>Runs</dt>
          <dd className="mono">{data.program} mcp --data-dir {data.data_dir} --team {team.id}</dd>
          <dt>How</dt>
          <dd>
            Teambrew’s bridge forwards to the team’s /mcp over its pinned certificate, and reads the offline copy when the
            team can’t be reached. Each app gets its own http token on the team, made with your sign-in there; Disconnect
            revokes it.
          </dd>
        </dl>
      </details>
    </article>
  );
}

/** The whole one-click area on the desktop. */
export function OneClickClaude({ onStatus }: { onStatus?: (d: ClaudeClients | null) => void }) {
  const { data, error, loading, load, setData } = useClaudeClients();
  const [phases, setPhases] = useState<Partial<Record<ClientId, Phase>>>({});
  /** Team rows of the progress list: `${team}:${client}`. */
  const [teamPhases, setTeamPhases] = useState<Record<string, Phase>>({});
  const [needSignIn, setNeedSignIn] = useState<Set<string>>(new Set());
  const [running, setRunning] = useState(false);
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    return () => void (live.current = false);
  }, []);
  useEffect(() => onStatus?.(data), [data, onStatus]);

  const update = (s: ClientStatus) =>
    setData((d) => (d && d.available ? { ...d, clients: d.clients.map((c) => (c.id === s.id ? s : c)) } : d));

  const runOne = useCallback(
    async (id: ClientId, undo: boolean, replace = false) => {
      setPhases((p) => ({ ...p, [id]: { kind: 'working', undo } }));
      try {
        const r = await change(id, undo, { replace });
        if (!live.current) return;
        update(r.status);
        setPhases((p) => ({
          ...p,
          [id]: r.ok ? { kind: 'done', outcome: r.outcome!, undo } : { kind: 'error', code: r.error!.code, message: r.error!.message, undo },
        }));
      } catch (e) {
        if (!live.current) return;
        setPhases((p) => ({ ...p, [id]: { kind: 'error', code: 'write_failed', message: e instanceof Error ? e.message : String(e), undo } }));
      }
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );

  const ready = data && data.available ? data : null;
  const found = useMemo(() => ready?.clients.filter((c) => c.installed) ?? [], [ready]);
  const missing = ready?.clients.filter((c) => !c.installed) ?? [];
  const todo = found.filter((c) => c.state === 'available' || c.state === 'needs_reconnect');
  const connected = found.filter((c) => c.state === 'connected');
  const blocked = found.filter((c) => c.state === 'foreign' || c.state === 'problem');
  // Teams join the one click when the window can make their keys.
  const teamTodo = ready?.team_keys
    ? ready.teams.flatMap((t) =>
        t.clients.filter((c) => c.installed && (c.state === 'available' || c.state === 'needs_reconnect')).map((c) => ({ team: t, c })),
      )
    : [];
  const teamsTodo = [...new Set(teamTodo.map((x) => x.team.id))].length;

  const connectAll = async () => {
    setRunning(true);
    const ids = todo.map((c) => c.id);
    setPhases((p) => ({ ...p, ...Object.fromEntries(ids.map((id) => [id, { kind: 'waiting' } as Phase])) }));
    setTeamPhases(Object.fromEntries(teamTodo.map(({ team, c }) => [`${team.id}:${c.id}`, { kind: 'waiting' } as Phase])));
    for (const id of ids) await runOne(id, false);
    const signIn = new Set<string>();
    for (const { team, c } of teamTodo) {
      const k = `${team.id}:${c.id}`;
      if (signIn.has(team.id)) {
        setTeamPhases((p) => ({ ...p, [k]: { kind: 'error', code: 'needs_token', message: '', undo: false } }));
        continue;
      }
      setTeamPhases((p) => ({ ...p, [k]: { kind: 'working', undo: false } }));
      try {
        const r = await change(c.id, false, { team: team.id });
        if (!r.ok && r.error?.code === 'needs_token') signIn.add(team.id);
        setTeamPhases((p) => ({
          ...p,
          [k]: r.ok ? { kind: 'done', outcome: r.outcome!, undo: false } : { kind: 'error', code: r.error!.code, message: r.error!.message, undo: false },
        }));
      } catch (e) {
        setTeamPhases((p) => ({ ...p, [k]: { kind: 'error', code: 'write_failed', message: e instanceof Error ? e.message : String(e), undo: false } }));
      }
    }
    setNeedSignIn(signIn);
    setRunning(false);
    if (teamTodo.length) void load();
  };

  if (loading && !data) {
    return (
      <section className="panel form cc-hero" aria-labelledby="h-oneclick" aria-busy="true">
        <h2 id="h-oneclick">Use Claude with Teambrew</h2>
        <p className="muted"><span className="cc-dot cc-spin" aria-hidden="true" /> Checking which Claude apps are on this computer…</p>
      </section>
    );
  }
  if (error || !ready) {
    return (
      <section className="panel form cc-hero" aria-labelledby="h-oneclick">
        <h2 id="h-oneclick">Use Claude with Teambrew</h2>
        <p className="error-text" role="alert">Teambrew couldn’t check for Claude apps{error ? `: ${error}` : '.'}</p>
        <div className="cc-actions">
          <button type="button" className="btn" onClick={() => void load()}>Try again</button>
        </div>
      </section>
    );
  }

  const shown = found.length ? found : [];
  const n = found.length;
  const allLocalDone = todo.length === 0 && blocked.length === 0;
  const headline =
    n === 0
      ? 'No Claude apps found on this computer'
      : allLocalDone
        ? n === 1
          ? `Connected to ${found[0].label}`
          : n === 2
            ? `Connected to ${found[0].label} and ${found[1].label}`
            : `Connected to all ${n} of your Claude apps`
        : connected.length === 0
          ? n === 1 ? `Found ${found[0].label}` : `Found ${n} Claude apps`
          : `Connected to ${connected.length} of ${n} Claude apps`;
  const what = 'to plan, report and reschedule in this workspace. Every change Claude makes shows in History and can be undone.';
  const teamLine = teamsTodo > 0 ? ` ${teamsTodo === 1 ? 'Your team connects' : `Your ${teamsTodo} teams connect`} too.` : '';
  const body =
    n === 0
      ? 'Install Claude Desktop, Claude Code or VS Code, then check again. Teambrew sets them up for you in one click.'
      : todo.length > 0
        ? connected.length === 0
          ? `One click sets up ${todo.length === 1 ? todo[0].label : todo.length === 2 ? 'both' : `all ${todo.length}`} ${what}${teamLine}`
          : `${todo.length === 1 ? `${todo[0].label} isn’t` : `${todo.length} more aren’t`} connected yet. One click sets ${todo.length === 1 ? 'it' : 'them'} up.${teamLine}`
        : blocked.length > 0
          ? blocked.every((c) => c.state === 'problem')
            ? `Teambrew can’t change ${listNames(blocked.map((c) => c.label))} by itself: see below.`
            : `${blocked.length === 1 ? 'One app needs' : `${blocked.length} apps need`} your OK before Teambrew changes ${blocked.length === 1 ? 'it' : 'them'}: see below.`
          : teamsTodo > 0
            ? `${teamsTodo === 1 ? 'A team you’ve joined isn’t' : `${teamsTodo} teams you’ve joined aren’t`} connected yet.`
            : 'Ask Claude about your work in plain words, for example “What’s slipping this week?”';
  const button =
    todo.length > 0
      ? connected.length === 0
        ? 'Connect Claude'
        : todo.length === 1
          ? `Connect ${todo[0].label}`
          : `Connect the other ${todo.length}`
      : teamsTodo > 0
        ? teamsTodo === 1
          ? `Connect ${teamTodo[0].team.name.length > 28 ? 'your team' : teamTodo[0].team.name}`
          : `Connect your ${teamsTodo} teams`
        : null;
  const teamRows = Object.entries(teamPhases);

  return (
    <>
      <section className="panel form cc-hero" aria-labelledby="h-oneclick" data-testid="one-click">
        <div className="cc-hero-head">
          <div className="cc-hero-text">
            <h2 id="h-oneclick">{headline}</h2>
            <p className="muted">{body}</p>
          </div>
          <div className="cc-hero-actions">
            {button && (
              <button type="button" className="btn primary big" disabled={running} onClick={() => void connectAll()}>
                {running ? 'Connecting…' : button}
              </button>
            )}
            <button type="button" className="btn" disabled={running || loading} onClick={() => { setPhases({}); void load(); }}>
              {loading ? 'Checking…' : 'Check again'}
            </button>
          </div>
        </div>
        {found.length === 0 && (
          <ul className="cc-get">
            {missing.filter((c) => c.id !== 'vscode-insiders' && c.id !== 'vscodium').map((c) => (
              <li key={c.id}>
                <a href={c.get_url} target="_blank" rel="noreferrer">Get {c.label}</a>
                <span className="muted small"> — {ABOUT[c.id]}</span>
              </li>
            ))}
          </ul>
        )}
        {(Object.keys(phases).length > 0 || teamRows.length > 0) && (
          <ol className="cc-progress" aria-label="Progress">
            {shown
              .filter((c) => phases[c.id])
              .map((c) => {
                const ph = phases[c.id]!;
                return (
                  <li key={c.id} data-client={c.id}>
                    <StatusDot phase={ph} state={c.state} />
                    <strong>{c.label}</strong>
                    <span className={ph.kind === 'error' && ph.code !== 'needs_token' ? 'error-text' : 'muted'}>
                      {ph.kind === 'waiting'
                        ? 'Checking…'
                        : ph.kind === 'working'
                          ? ph.undo ? 'Disconnecting…' : 'Connecting…'
                          : ph.kind === 'done'
                            ? restartLine(ph.outcome, ph.undo)
                            : plainError(ph.code, c.label)}
                    </span>
                    {ph.kind === 'error' && ph.code !== 'foreign' && (
                      <button type="button" className="btn small" onClick={() => void runOne(c.id, ph.undo)}>Retry</button>
                    )}
                  </li>
                );
              })}
            {teamRows.map(([k, ph]) => {
              const [tid, cid] = k.split(':');
              const t = ready.teams.find((x) => x.id === tid);
              const c = t?.clients.find((x) => x.id === cid);
              if (!t || !c) return null;
              return (
                <li key={k} data-team={tid} data-client={cid}>
                  <StatusDot phase={ph} state={c.state} />
                  <strong className="cc-ellipsis" title={`${c.label} · ${t.name}`}>{c.label} · {t.name}</strong>
                  <span className={ph.kind === 'error' ? 'error-text' : 'muted'}>
                    {ph.kind === 'waiting'
                      ? 'Checking…'
                      : ph.kind === 'working'
                        ? 'Connecting…'
                        : ph.kind === 'done'
                          ? 'Done.'
                          : ph.code === 'needs_token'
                            ? `Sign in to ${t.name.length > 32 ? 'the team' : t.name} first: see below.`
                            : plainError(ph.code, c.label)}
                  </span>
                </li>
              );
            })}
          </ol>
        )}
      </section>

      {found.length > 0 && (
        <section className="cc-section" aria-labelledby="h-apps">
          <h2 id="h-apps" className="cc-section-title">Claude apps on this computer</h2>
          <div className="cc-grid">
            {found.map((s) => (
              <ClientCard key={s.id} s={s} phase={phases[s.id]} data={ready} onRun={(id, undo, replace) => void runOne(id, undo, replace)} />
            ))}
          </div>
          {missing.length > 0 && (
            <p className="muted small cc-missing">
              Not on this computer: {missing.map((c, i) => (
                <span key={c.id}>
                  {i > 0 && ', '}
                  <a href={c.get_url} target="_blank" rel="noreferrer">{c.label}</a>
                </span>
              ))}.
            </p>
          )}
        </section>
      )}

      {ready.teams.length > 0 && (
        <section className="cc-section" aria-labelledby="h-teams">
          <h2 id="h-teams" className="cc-section-title">Teams you’ve joined</h2>
          <div className="cc-grid">
            {ready.teams.map((t) => <TeamCard key={t.id} team={t} data={ready} signIn={needSignIn.has(t.id)} onChanged={() => void load()} />)}
          </div>
        </section>
      )}
    </>
  );
}

function listNames(names: string[]): string {
  if (names.length <= 1) return names[0] ?? '';
  return `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}`;
}
