// The Connect Claude screen (plan 11.2 to 11.4; docs/OAUTH.md):
// the reach table, one-click Claude Desktop extension (.mcpb), exact
// commands with absolute paths, OAuth custom connector steps and active
// OAuth connections with Disconnect, the .mcp.json rule, and personal tokens.
import { useState } from 'react';
import { api } from '../../api';
import { PageBack } from '../../components/bits';
import { useAct, useFetch } from '../../store';
import { ApiTokensPanel } from './Tokens';
import { REACH, REACH_COLUMNS, type Cell } from './reach';
import {
  CopyBlock,
  desktopConfig,
  httpCommand,
  httpOAuthCommand,
  mcpJson,
  stdioCommand,
  when,
  type ConnectInfo,
  type ConnectionList,
  type ConnectionView,
  type TokenView,
} from './shared';

const CHIP: Record<Cell['status'], string> = {
  yes: 'Yes',
  notyet: 'Not verified yet',
  no: 'No',
  notused: 'Not used',
};

const ACCESS = { read_only: 'Read-only', read_write: 'Read-write' } as const;

function ReachTable({ here }: { here: number }) {
  return (
    <section className="panel form" aria-labelledby="h-reach">
      <div className="ai-head">
        <h2 id="h-reach">Which Claude can reach which install</h2>
        <p className="muted">A cell shows Yes only once that route has been verified with that Claude app.</p>
      </div>
      <div className="table-wrap">
        <table className="ai-reach">
          <thead>
            <tr>
              <th scope="col">Claude app</th>
              {REACH_COLUMNS.map((c, i) => (
                <th key={c} scope="col" className={i === here ? 'here' : ''}>
                  {i === here && <span className="ai-here">This workspace</span>}
                  <span>{c}</span>
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {REACH.map((row) => (
              <tr key={row.app}>
                <th scope="row">{row.app}</th>
                {row.cells.map((c, i) => (
                  <td key={i} className={i === here ? 'here' : ''} data-status={c.status}>
                    <span className={`chip ai-reach-${c.status}`}>{CHIP[c.status]}</span>
                    {c.note && <span className="ai-note">{c.note}</span>}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <p className="muted">
        <strong className="ink">Why the No cells:</strong> custom connectors connect from Anthropic's servers, so they can
        only reach a public HTTPS address on port 443.
      </p>
    </section>
  );
}

type MadeExtension = { token: TokenView; secret: string; downloaded: boolean };

function InstallDesktopExtension() {
  const act = useAct();
  const [access, setAccess] = useState<'read_write' | 'read_only'>('read_write');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [made, setMade] = useState<MadeExtension | null>(null);

  const install = async () => {
    setBusy(true);
    setError(null);
    const label = access === 'read_write' ? 'Claude Desktop' : 'Claude Desktop (read-only)';
    const created = await act(() =>
      api.post<{ token: TokenView; secret: string }>('/api/ai/tokens', {
        name: label,
        access,
        channel: 'stdio',
        projects: null,
        expires_in_days: null,
      }),
    );
    if (!created) {
      setBusy(false);
      return;
    }
    let downloaded = false;
    try {
      const res = await fetch('/api/ai/claude-desktop.mcpb', { credentials: 'same-origin' });
      if (!res.ok) throw new Error(`Could not download the extension (${res.status}).`);
      const blob = await res.blob();
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = 'crewline-claude-desktop.mcpb';
      document.body.appendChild(a);
      a.click();
      a.remove();
      window.setTimeout(() => URL.revokeObjectURL(url), 5000);
      downloaded = true;
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Could not download the .mcpb bundle.');
    }
    setMade({ token: created.token, secret: created.secret, downloaded });
    setBusy(false);
  };

  return (
    <div className="ai-install-box">
      <div className="row-wrap">
        <strong>Claude Desktop extension</strong>
        <span className="ai-channel mono">.mcpb</span>
      </div>
      <p className="muted small">
        Downloads a Claude Desktop extension wrapping this computer's <span className="mono">crewline mcp</span> binary
        and creates a fresh <span className="mono">stdio</span> token. The token is never placed in the{' '}
        <span className="mono">.mcpb</span> file: paste it into Claude Desktop's install dialog, where Claude stores it
        in your OS keychain.
      </p>
      <div className="ai-install-row">
        <label className="check">
          <input type="radio" name="mcpb-access" checked={access === 'read_write'} onChange={() => setAccess('read_write')} />
          Read-write
        </label>
        <label className="check">
          <input type="radio" name="mcpb-access" checked={access === 'read_only'} onChange={() => setAccess('read_only')} />
          Read-only
        </label>
        <button type="button" className="btn primary" disabled={busy} onClick={install}>
          {busy ? 'Preparing extension…' : 'Install in Claude Desktop'}
        </button>
      </div>
      <p className="muted small">
        Built for Linux x86_64. macOS and Windows bundles are not built yet.
      </p>
      {error && <p className="error-text" role="alert">{error}</p>}
      {made && (
        <div className="ai-once" role="status" aria-live="polite">
          <h3>Paste this token into Claude Desktop</h3>
          <p className="muted small">
            {made.downloaded
              ? 'crewline-claude-desktop.mcpb has been downloaded (with no token inside). Open it in Claude Desktop and paste this token into the Crewline API token field — this is the only time it is shown.'
              : 'Your new stdio token is ready (shown once). Download or open the .mcpb bundle in Claude Desktop and paste this token into the Crewline API token field.'}
          </p>
          <CopyBlock text={made.secret} what="the Claude Desktop stdio token" />
          <div className="row">
            <button type="button" className="btn primary" onClick={() => setMade(null)}>I have copied it</button>
          </div>
        </div>
      )}
    </div>
  );
}

function StdioPanel({ info }: { info: ConnectInfo }) {
  const where =
    info.package === 'deb'
      ? 'For the .deb you installed'
      : info.package === 'snap'
        ? 'For the snap (not verified yet: snap confinement may stop Claude from starting it)'
        : info.package === 'dev'
          ? 'For this development build'
          : 'For this copy of Crewline';
  return (
    <section className="panel form" aria-labelledby="h-stdio">
      <div className="ai-head">
        <div className="row-wrap">
          <h2 id="h-stdio">Your Claude on this computer</h2>
          <span className="ai-channel mono">stdio</span>
        </div>
        <p className="muted">
          Claude starts <span className="mono">crewline mcp</span>, which opens this workspace directly. It works with
          the app open or closed, and the app shows Claude's changes in History with the AI badge.
        </p>
      </div>
      <InstallDesktopExtension />
      <div className="ai-step">
        <div className="row-wrap">
          <strong>Claude Code</strong>
          <span className="muted small">
            {where}, at <span className="mono">{info.program}</span>
          </span>
        </div>
        <CopyBlock text={stdioCommand(info, '…')} what="the Claude Code stdio command" />
      </div>
      <div className="ai-step">
        <strong>Claude Desktop (manual config)</strong>
        <span className="muted small">
          Or add this to <span className="mono">claude_desktop_config.json</span> (Settings, Developer, Edit config), then
          restart Claude Desktop.
        </span>
        <CopyBlock text={desktopConfig(info, '…')} what="the Claude Desktop config" />
      </div>
      <ul className="ai-points">
        <li>
          Replace <span className="mono">…</span> with a <span className="mono">stdio</span> token from Personal tokens,
          below. <span className="mono">crewline mcp</span> reads it from the <span className="mono">CREWLINE_TOKEN</span>{' '}
          environment variable. A new token shows both commands with it filled in.
        </li>
        <li>
          A <span className="mono">stdio</span> token works only through <span className="mono">crewline mcp</span> on
          this computer, never over the network.
        </li>
        <li>
          The <span className="mono">stdio</span> channel is not a barrier against other programs run by the same OS
          user: they can read the token from Claude's settings, as they can read the workspace itself.
        </li>
        <li>After Crewline updates, restart Claude so it starts the new <span className="mono">crewline mcp</span>.</li>
      </ul>
    </section>
  );
}

function HttpPanel({ info }: { info: ConnectInfo }) {
  return (
    <section className="panel form" aria-labelledby="h-http">
      <div className="ai-head">
        <div className="row-wrap">
          <h2 id="h-http">Claude Code over HTTPS</h2>
          <span className="ai-channel mono">{info.oauth ? 'oauth / http' : 'http'}</span>
        </div>
        {info.oauth ? (
          <p className="muted">
            Sign in with your Crewline account (no token to paste). Personal <span className="mono">http</span> tokens
            also keep working for scripts and other MCP clients.
          </p>
        ) : (
          <p className="muted">
            Each person uses their own <span className="mono">http</span> token, so every change is logged under their name
            with the AI badge.
          </p>
        )}
      </div>
      {info.mcp_url ? (
        info.oauth ? (
          <>
            <div className="ai-step">
              <strong>With OAuth sign-in</strong>
              <CopyBlock text={httpOAuthCommand(info.mcp_url)} what="the Claude Code OAuth command" />
              <p className="muted small">
                Then run <span className="mono">/mcp</span> in Claude Code, pick <span className="mono">crewline</span>,
                and sign in in your browser.
              </p>
            </div>
            <div className="ai-step">
              <strong>Or with a personal HTTP token</strong>
              <CopyBlock text={httpCommand(info.mcp_url)} what="the Claude Code HTTP token command" />
              <p className="muted small">
                Set <span className="mono">CREWLINE_TOKEN</span> to your token in the shell first, or put the token in
                place of <span className="mono">$CREWLINE_TOKEN</span>.
              </p>
            </div>
          </>
        ) : (
          <>
            <CopyBlock text={httpCommand(info.mcp_url)} what="the Claude Code HTTP command" />
            <p className="muted small">
              Set <span className="mono">CREWLINE_TOKEN</span> to your token in the shell first, or put the token in place
              of <span className="mono">$CREWLINE_TOKEN</span>.
            </p>
          </>
        )
      ) : (
        <p className="error-text">This server's public address is not set, so the /mcp address is unknown.</p>
      )}
    </section>
  );
}

function SharedConfig({ info }: { info: ConnectInfo }) {
  return (
    <section className="panel form" aria-labelledby="h-mcpjson">
      <h2 id="h-mcpjson">A project's shared .mcp.json</h2>
      <p className="muted">
        In a shared <span className="mono">.mcp.json</span>, write <span className="mono">{'${CREWLINE_TOKEN}'}</span> and
        never commit a literal token. Each person sets the variable to their own token.
      </p>
      <CopyBlock text={mcpJson(info)} what="the .mcp.json entry" />
    </section>
  );
}

function ConnectorsPanel({ info }: { info: ConnectInfo }) {
  const mcpUrl = info.mcp_url ?? 'https://<server>/mcp';
  return (
    <section className="panel form" aria-labelledby="h-web">
      <div className="ai-head">
        <div className="row-wrap">
          <h2 id="h-web">claude.ai and Claude Desktop custom connectors</h2>
          {info.oauth && <span className="ai-channel mono">OAuth 2.1</span>}
        </div>
        {info.kind === 'desktop' ? (
          <p className="muted">
            A workspace kept on this computer has no claude.ai connector: connectors connect from Anthropic's servers, so
            they need a team server on public HTTPS.
          </p>
        ) : info.oauth ? (
          <p className="muted">
            Paste this server's <span className="mono">/mcp</span> address into claude.ai or Claude Desktop and sign in as
            yourself — no token to copy or paste.
          </p>
        ) : (
          <p className="muted">
            OAuth sign-in is only enabled on a team server with a public <span className="mono">https://</span> address
            (port 443). Put this server behind public HTTPS to connect claude.ai with OAuth.
          </p>
        )}
      </div>
      {info.kind === 'server' && (
        <>
          <div className="ai-step">
            <strong>Connector URL to paste</strong>
            <CopyBlock text={mcpUrl} what="the Crewline /mcp connector URL" />
            <span className="muted small">Write it exactly as shown: no trailing slash, and the same host this server uses.</span>
          </div>
          <div className="ai-step">
            <h3>In claude.ai and Claude Desktop</h3>
            <ol className="ai-steps">
              <li>
                Open <strong>Settings → Connectors → Add custom connector</strong> (in claude.ai or Claude Desktop;
                Claude Desktop shares your claude.ai connectors).
              </li>
              <li>
                Paste <span className="mono">{mcpUrl}</span> as the remote MCP server URL. Leave the OAuth Client ID and
                Client Secret fields empty.
              </li>
              <li>Click <strong>Add</strong>, then choose <strong>Connect</strong>.</li>
            </ol>
          </div>
          <div className="ai-step">
            <h3>What sign-in looks like</h3>
            <p className="muted">
              Your browser opens Crewline's sign-in page (including two-factor if you have it enabled), then a consent
              page showing the app name, its host, your name and this workspace. Leave <em>Also let it make changes</em>{' '}
              ticked for full access or untick it for read-only, then choose <strong>Allow</strong>. Every change Claude
              makes is logged under your name with the AI badge.
            </p>
          </div>
        </>
      )}
      <ul className="ai-points">
        <li>
          <strong className="ink">Claude Team and Enterprise:</strong> an org Owner adds the custom connector once using{' '}
          <span className="mono">{mcpUrl}</span> with OAuth (no shared header). Each member then connects it and signs in
          as themselves, so every AI change is logged under the right person, and disconnecting or disabling one member
          cuts off only that member.
        </li>
        {info.kind === 'server' && (
          <li>
            <strong className="ink">Personal tokens still work:</strong> MCP clients that do not support OAuth can still
            pass a personal <span className="mono">http</span> token in the{' '}
            <span className="mono">Authorization: Bearer &lt;token&gt;</span> header.
          </li>
        )}
      </ul>
      {info.kind === 'server' && (
        <div className="ai-step">
          <h3>After a change of address</h3>
          <p className="muted">
            OAuth tokens are bound to this server's <span className="mono">/mcp</span> address. After the server moves,
            every Claude connection must be added again at the new address.
          </p>
        </div>
      )}
    </section>
  );
}

function ConnectionRow({ c }: { c: ConnectionView }) {
  const act = useAct();
  const [asking, setAsking] = useState(false);
  return (
    <tr data-connection={c.name}>
      <th scope="row">{c.name}</th>
      <td>{ACCESS[c.access] ?? c.access}</td>
      <td><span className="mono">{c.client_host}</span></td>
      <td><span className="mono">{when(c.created_at)}</span></td>
      <td><span className="mono">{when(c.last_used_at)}</span></td>
      <td className="ai-actions">
        {asking ? (
          <div className="ai-confirm" role="group" aria-label={`Disconnect ${c.name}?`}>
            <span className="small">Claude using it stops at once.</span>
            <button
              type="button"
              className="btn small danger"
              autoFocus
              onClick={() => act(() => api.post(`/api/ai/connections/${c.id}/disconnect`))}
            >
              Disconnect
            </button>
            <button type="button" className="btn small" onClick={() => setAsking(false)}>Cancel</button>
          </div>
        ) : (
          <button
            type="button"
            className="btn small danger"
            aria-label={`Disconnect ${c.name}`}
            onClick={() => setAsking(true)}
          >
            Disconnect
          </button>
        )}
      </td>
    </tr>
  );
}

function OAuthConnectionsPanel() {
  const { data, error } = useFetch<ConnectionList>('/api/ai/connections');
  const live = data?.connections.filter((c) => !c.revoked_at) ?? [];
  const ended = data?.connections.filter((c) => c.revoked_at) ?? [];
  if (!data && !error) return null;
  if (data && !data.oauth && data.connections.length === 0) return null;
  return (
    <section className="panel form ai-tokens" aria-labelledby="h-oauth-connections">
      <div className="ai-head">
        <div className="row-wrap">
          <h2 id="h-oauth-connections">Connected Claude apps (OAuth)</h2>
          <span className="ai-channel mono">OAuth</span>
        </div>
        <p className="muted">
          Apps you have signed in to with your Crewline account. Disconnecting one cuts it off at once without affecting
          other members.
        </p>
      </div>
      {error && <p className="error-text">{error}</p>}
      {data && live.length === 0 && (
        <p className="muted ai-empty">No apps connected with OAuth yet. Add the connector URL above to connect Claude.</p>
      )}
      {live.length > 0 && (
        <div className="table-wrap">
          <table className="ai-table">
            <thead>
              <tr>
                <th scope="col">App</th>
                <th scope="col">Access</th>
                <th scope="col">Client host</th>
                <th scope="col">Connected</th>
                <th scope="col">Last used</th>
                <th scope="col"><span className="sr">Actions</span></th>
              </tr>
            </thead>
            <tbody>
              {live.map((c) => <ConnectionRow key={c.id} c={c} />)}
            </tbody>
          </table>
        </div>
      )}
      {ended.length > 0 && (
        <details className="ai-revoked">
          <summary>Disconnected apps ({ended.length})</summary>
          <ul>
            {ended.map((c) => (
              <li key={c.id}>
                <span>{c.name}</span>{' '}
                <span className="muted small">
                  disconnected {when(c.revoked_at)}{c.revoked_reason ? `, ${c.revoked_reason}` : ''}
                </span>
              </li>
            ))}
          </ul>
        </details>
      )}
    </section>
  );
}

export function ConnectClaudePage() {
  const { data: info, error } = useFetch<ConnectInfo>('/api/ai/connect');
  const here = info?.kind === 'server' ? 2 : 0;
  return (
    <div className="view ai-view">
      <PageBack to="/settings" label="Back to Settings" />
      <header className="page-header">
        <h1>Connect Claude</h1>
        {info && (
          <p className="muted">
            {info.workspace} · {info.kind === 'server' ? `Team server${info.public_url ? ` at ${info.public_url}` : ''}` : 'Kept on: this computer'}
          </p>
        )}
      </header>
      {error && <p className="error-text">{error}</p>}
      {!info && !error && <p className="muted">Loading…</p>}
      {info && (
        <>
          <ReachTable here={here} />
          <div className="ai-columns">
            <div className="ai-stack">
              {info.kind === 'desktop' ? <StdioPanel info={info} /> : <ConnectorsPanel info={info} />}
              {info.kind === 'desktop' ? <ConnectorsPanel info={info} /> : <HttpPanel info={info} />}
            </div>
            <div className="ai-stack">
              <SharedConfig info={info} />
            </div>
          </div>
          {info.kind === 'server' && <OAuthConnectionsPanel />}
          <ApiTokensPanel info={info} />
        </>
      )}
    </div>
  );
}
