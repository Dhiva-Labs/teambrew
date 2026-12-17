// The Connect Claude screen (plan 11.2 to 11.4; design: gen_ConnectClaude.py):
// the reach table, the exact commands with absolute paths, the .mcp.json
// rule, the Team and Enterprise note, and the personal tokens.
import { useFetch } from '../../store';
import { ApiTokensPanel } from './Tokens';
import { REACH, REACH_COLUMNS, type Cell } from './reach';
import { CopyBlock, desktopConfig, httpCommand, mcpJson, stdioCommand, type ConnectInfo } from './shared';

const CHIP: Record<Cell['status'], string> = {
  yes: 'Yes',
  notyet: 'Not verified yet',
  no: 'No',
  notused: 'Not used',
};

function ReachTable({ here }: { here: number }) {
  return (
    <section className="panel form" aria-labelledby="h-reach">
      <div className="ai-head row-wrap">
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
        <strong>Claude Desktop</strong>
        <span className="muted small">
          Add this to <span className="mono">claude_desktop_config.json</span> (Settings, Developer, Edit config), then
          restart Claude Desktop.
        </span>
        <CopyBlock text={desktopConfig(info, '…')} what="the Claude Desktop config" wrap={false} />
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
          <span className="ai-channel mono">http</span>
        </div>
        <p className="muted">
          Each person uses their own <span className="mono">http</span> token, so every change is logged under their name
          with the AI badge.
        </p>
      </div>
      {info.mcp_url ? (
        <CopyBlock text={httpCommand(info.mcp_url)} what="the Claude Code HTTP command" />
      ) : (
        <p className="error-text">This server's public address is not set, so the /mcp address is unknown.</p>
      )}
      <p className="muted small">
        Set <span className="mono">CREWLINE_TOKEN</span> to your token in the shell first, or put the token in place of{' '}
        <span className="mono">$CREWLINE_TOKEN</span>.
      </p>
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
      <CopyBlock text={mcpJson(info)} what="the .mcp.json entry" wrap={false} />
    </section>
  );
}

function ConnectorsPanel({ info }: { info: ConnectInfo }) {
  return (
    <section className="panel form" aria-labelledby="h-web">
      <div className="ai-head">
        <h2 id="h-web">claude.ai and custom connectors</h2>
        {info.kind === 'desktop' ? (
          <p className="muted">
            A workspace kept on this computer has no claude.ai connector: connectors connect from Anthropic's servers, so
            they need a server on public HTTPS.
          </p>
        ) : (
          <p className="muted">
            Add a custom connector with the address <span className="mono">{info.mcp_url ?? 'https://<server>/mcp'}</span>.
            Not verified yet: it needs this server on public HTTPS (port 443).
          </p>
        )}
      </div>
      <ul className="ai-points">
        <li>
          On personal plans, each person adds their own connector with the request-header option: header{' '}
          <span className="mono">Authorization</span>, value <span className="mono">Bearer &lt;token&gt;</span>. A
          connector's header cannot be edited after it is added, which is why tokens do not expire by default.
        </li>
        <li>
          On Claude Team and Enterprise, only an org Owner adds a connector, and its header is shared by everyone, so every
          AI change would be logged as one person. Signing in with OAuth, which gives each person their own identity, comes
          in a later version.
        </li>
      </ul>
      {info.kind === 'server' && (
        <div className="ai-step">
          <h3>After a change of address</h3>
          <p className="muted">
            Every Claude connection to the old address must be added again: the Claude Code command always, and claude.ai
            connectors where they existed.
          </p>
        </div>
      )}
    </section>
  );
}

export function ConnectClaudePage() {
  const { data: info, error } = useFetch<ConnectInfo>('/api/ai/connect');
  const here = info?.kind === 'server' ? 2 : 0;
  return (
    <div className="view ai-view">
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
              {info.kind === 'desktop' ? <StdioPanel info={info} /> : <HttpPanel info={info} />}
              <ConnectorsPanel info={info} />
            </div>
            <div className="ai-stack">
              <SharedConfig info={info} />
            </div>
          </div>
          <ApiTokensPanel info={info} />
        </>
      )}
    </div>
  );
}
