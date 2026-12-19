// Personal API tokens: the list with last use and revoke, and the form that
// makes one (shown once, kept only as a hash). Plan, sections 10 and 11.6.
import { useState } from 'react';
import { api } from '../../api';
import { useAct, useFetch, useStore } from '../../store';
import { AiBadge, CopyBlock, desktopConfig, stdioCommand, when, type ConnectInfo, type TokenList, type TokenView } from './shared';

const ACCESS = { read_only: 'Read-only', read_write: 'Read-write' } as const;

function Projects({ t }: { t: TokenView }) {
  if (!t.projects) return <span>All projects</span>;
  return <span className="mono">{t.projects.map((p) => p.key).join(', ')}</span>;
}

function TokenRow({ t }: { t: TokenView }) {
  const act = useAct();
  const [asking, setAsking] = useState(false);
  return (
    <tr data-token={t.name}>
      <th scope="row">
        {t.name}
        {t.source === 'oauth' && <span className="chip ai-oauth-tag">OAuth</span>}
      </th>
      <td>{ACCESS[t.access]}</td>
      <td><Projects t={t} /></td>
      <td><span className="ai-channel mono">{t.channel}</span></td>
      <td>
        <div className="ai-last">
          <span className="mono">{when(t.last_used_at)}</span>
          {t.stale && <span className="chip ai-stale">Not used for 90 days</span>}
          {t.expires_at && <span className="muted small">Expires {when(t.expires_at)}</span>}
        </div>
      </td>
      <td className="ai-actions">
        {asking ? (
          <div className="ai-confirm" role="group" aria-label={`Revoke ${t.name}?`}>
            <span className="small">Claude using it stops at once.</span>
            <button type="button" className="btn small danger" autoFocus
              onClick={() => act(() => api.post(`/api/ai/tokens/${t.id}/revoke`))}>
              Revoke
            </button>
            <button type="button" className="btn small" onClick={() => setAsking(false)}>Cancel</button>
          </div>
        ) : (
          <button type="button" className="btn small danger" aria-label={`Revoke ${t.name}`} onClick={() => setAsking(true)}>
            Revoke
          </button>
        )}
      </td>
    </tr>
  );
}

type Made = { token: TokenView; secret: string };

function ShownOnce({ made, info, onDone }: { made: Made; info: ConnectInfo | null; onDone: () => void }) {
  return (
    <div className="ai-once" role="status" aria-live="polite">
      <h3>Copy “{made.token.name}” now</h3>
      <p className="muted small">
        This is the only time the token is shown. Crewline keeps only a hash of it, so it cannot show it again.
      </p>
      <CopyBlock text={made.secret} what="the new token" />
      {info && made.token.channel === 'stdio' && (
        <>
          <p className="small"><strong>Claude Code</strong>, with this token filled in:</p>
          <CopyBlock text={stdioCommand(info, made.secret)} what="the Claude Code command with the token" />
          <p className="small"><strong>Claude Desktop</strong>: add this to <span className="mono">claude_desktop_config.json</span>, then restart Claude Desktop.</p>
          <CopyBlock text={desktopConfig(info, made.secret)} what="the Claude Desktop config with the token" />
        </>
      )}
      {made.token.channel === 'http' && info?.kind === 'server' && (
        <p className="small">
          Use it as the header <span className="mono">Authorization: Bearer &lt;token&gt;</span>, or set{' '}
          <span className="mono">CREWLINE_TOKEN</span> for the command above.
        </p>
      )}
      {made.token.channel === 'http' && info?.kind !== 'server' && (
        <p className="small">
          Nothing on this computer takes an <span className="mono">http</span> token:{' '}
          <span className="mono">crewline mcp</span> refuses it, and the desktop app has no{' '}
          <span className="mono">/mcp</span>. It works over HTTP once this workspace is shared on your network or moved
          to a team server, as the header <span className="mono">Authorization: Bearer &lt;token&gt;</span>.
        </p>
      )}
      <div className="row">
        <button type="button" className="btn primary" onClick={onDone}>I have copied it</button>
      </div>
    </div>
  );
}

/** Personal tokens: list, revoke, and make new ones. */
export function ApiTokensPanel({ info = null }: { info?: ConnectInfo | null }) {
  const { projects } = useStore();
  const act = useAct();
  const { data, error } = useFetch<TokenList>('/api/ai/tokens');
  const [name, setName] = useState('');
  const [access, setAccess] = useState<'read_only' | 'read_write'>('read_only');
  const [channel, setChannel] = useState<'stdio' | 'http' | null>(null);
  const [limit, setLimit] = useState<string[]>([]);
  const [expires, setExpires] = useState('');
  const [made, setMade] = useState<Made | null>(null);
  const [busy, setBusy] = useState(false);
  const chosenChannel = channel ?? data?.default_channel ?? 'stdio';
  const live = data?.tokens.filter((t) => !t.revoked_at) ?? [];
  const revoked = data?.tokens.filter((t) => t.revoked_at) ?? [];

  const create = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    const r = await act(() =>
      api.post<Made>('/api/ai/tokens', {
        name,
        access,
        channel: chosenChannel,
        projects: limit.length ? limit : null,
        expires_in_days: expires ? Number(expires) : null,
      }),
    );
    setBusy(false);
    if (r) {
      setMade(r);
      setName('');
      setLimit([]);
    }
  };

  return (
    <section className="panel form ai-tokens" aria-labelledby="h-tokens">
      <div className="ai-head">
        <h2 id="h-tokens">Personal tokens</h2>
        <p className="muted">
          Each token gives Claude its name in the log, the <AiBadge agent="example" /> badge, a scope and revoke.
          Revoking it cuts the AI off at once.
        </p>
      </div>
      {error && <p className="error-text">{error}</p>}
      {made && <ShownOnce made={made} info={info} onDone={() => setMade(null)} />}
      {data && live.length === 0 && !made && (
        <p className="muted ai-empty">No tokens yet. Make one below, then use it in the command above.</p>
      )}
      {live.length > 0 && (
        <div className="table-wrap">
          <table className="ai-table">
            <thead>
              <tr>
                <th scope="col">Name</th>
                <th scope="col">Access</th>
                <th scope="col">Projects</th>
                <th scope="col">Channel</th>
                <th scope="col">Last used</th>
                <th scope="col"><span className="sr">Actions</span></th>
              </tr>
            </thead>
            <tbody>
              {live.map((t) => <TokenRow key={t.id} t={t} />)}
            </tbody>
          </table>
        </div>
      )}
      {revoked.length > 0 && (
        <details className="ai-revoked">
          <summary>Revoked tokens ({revoked.length})</summary>
          <ul>
            {revoked.map((t) => (
              <li key={t.id}>
                <span>{t.name}</span> <span className="muted small">revoked {when(t.revoked_at)}{t.revoked_reason ? `, ${t.revoked_reason}` : ''}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
      <form className="ai-new" onSubmit={create} aria-labelledby="h-new-token">
        <h3 id="h-new-token">New token</h3>
        <div className="grid">
          <div className="ai-col">
            <label className="field">
              <span>Name</span>
              <input required maxLength={80} value={name} placeholder="Claude on laptop" onChange={(e) => setName(e.target.value)} />
            </label>
            <label className="field">
              <span>Expires</span>
              <select value={expires} onChange={(e) => setExpires(e.target.value)}>
                <option value="">Never</option>
                <option value="30">In 30 days</option>
                <option value="90">In 90 days</option>
                <option value="365">In a year</option>
              </select>
            </label>
          </div>
          <fieldset className="field">
            <legend>Access</legend>
            {(['read_only', 'read_write'] as const).map((a) => (
              <label key={a} className="check">
                <input type="radio" name="tok-access" checked={access === a} onChange={() => setAccess(a)} />
                {ACCESS[a]}
              </label>
            ))}
            <span className="muted small">Never more than your own rights.</span>
          </fieldset>
          {data && data.channels.length > 1 ? (
            <fieldset className="field">
              <legend>Channel</legend>
              <label className="check ai-radio">
                <input type="radio" name="tok-channel" checked={chosenChannel === 'stdio'} onChange={() => setChannel('stdio')} />
                <span>stdio<span className="muted small"> Only through <span className="mono">crewline mcp</span> on this computer</span></span>
              </label>
              <label className="check ai-radio">
                <input type="radio" name="tok-channel" checked={chosenChannel === 'http'} onChange={() => setChannel('http')} />
                <span>
                  http
                  <span className="muted small">
                    {' '}Only over HTTP: the REST API and <span className="mono">/mcp</span>. Nothing on this computer
                    takes one yet: it is for sharing this workspace on your network or moving it to a team server
                  </span>
                </span>
              </label>
            </fieldset>
          ) : (
            <div className="field">
              <span>Channel</span>
              <span className="mono">{chosenChannel}</span>
              <span className="muted small">A team server's tokens work only over HTTP.</span>
            </div>
          )}
          <fieldset className="field">
            <legend>Projects</legend>
            {projects.length === 0 && <span className="muted small">No projects yet: the token will see all of them.</span>}
            {projects.length > 0 && (
              <>
                <label className="check">
                  <input type="checkbox" checked={limit.length === 0} onChange={() => setLimit([])} />
                  All projects
                </label>
                <div className="ai-projects">
                  {projects.map((p) => (
                    <label key={p.id} className="check">
                      <input
                        type="checkbox"
                        checked={limit.includes(p.id)}
                        onChange={(e) => setLimit(e.target.checked ? [...limit, p.id] : limit.filter((x) => x !== p.id))}
                      />
                      <span className="mono">{p.key}</span> {p.name}
                    </label>
                  ))}
                </div>
              </>
            )}
          </fieldset>
        </div>
        <div className="ai-submit">
          <button type="submit" className="btn big primary" disabled={busy || !name.trim()}>Create token</button>
          <p className="muted small">
            The token is shown once, then kept only as a hash. Tokens do not expire by default, because a connector's
            header cannot be edited later. Last use is shown, with a reminder after 90 days unused.
          </p>
        </div>
      </form>
    </section>
  );
}
