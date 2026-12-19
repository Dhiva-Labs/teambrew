// Small pieces the ai slice's screens share: the AI badge, copyable command
// blocks, the facts /api/ai/connect gives, and the commands built from them.
import { useState } from 'react';

/** What GET /api/ai/connect answers. program, package and data_dir are
 * for the desktop's stdio command; a server never sends its own paths. */
export type ConnectInfo = {
  kind: 'desktop' | 'server';
  program: string | null;
  package: 'deb' | 'snap' | 'dev' | 'other' | null;
  data_dir: string | null;
  mcp_url: string | null;
  public_url: string | null;
  workspace: string | null;
  version: string;
  oauth: boolean;
};

export type ConnectionView = {
  id: string;
  user_id: string;
  name: string;
  client_id: string;
  client_host: string;
  access: 'read_only' | 'read_write';
  created_at: string;
  last_used_at: string | null;
  revoked_at: string | null;
  revoked_reason: string | null;
  api_token_id: string | null;
};

export type ConnectionList = {
  connections: ConnectionView[];
  oauth: boolean;
};

export type TokenView = {
  id: string;
  name: string;
  access: 'read_only' | 'read_write';
  channel: 'stdio' | 'http';
  projects: { id: string; key: string; name: string }[] | null;
  source: string;
  created_at: string;
  last_used_at: string | null;
  expires_at: string | null;
  revoked_at: string | null;
  revoked_reason: string | null;
  stale: boolean;
};

export type TokenList = { tokens: TokenView[]; default_channel: 'stdio' | 'http'; channels: ('stdio' | 'http')[] };

/** The AI badge in History and Activity: the change came from an AI,
 * through the named token. */
export function AiBadge({ agent }: { agent: string }) {
  return (
    <span className="ai-badge" title={`Made by an AI with the token “${agent}”`}>
      AI<span className="sr">, with the token {agent}</span>
    </span>
  );
}

/** Quotes a value for a POSIX shell when it needs it. */
export function shq(s: string): string {
  return /^[A-Za-z0-9_@%+=:,./-]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`;
}

function dataDir(info: ConnectInfo): string {
  return info.data_dir ?? '<data folder>';
}

/** The Claude Code command for this computer's workspace over stdio. The
 * name comes before --env, whose values run on until the next option. */
export function stdioCommand(info: ConnectInfo, token: string): string {
  const program = info.program ?? 'crewline';
  return `claude mcp add --transport stdio crewline --env CREWLINE_TOKEN=${token} -- ${shq(program)} mcp --data-dir ${shq(dataDir(info))}`;
}

export function httpCommand(url: string): string {
  return `claude mcp add --transport http crewline ${url} --header "Authorization: Bearer $CREWLINE_TOKEN"`;
}

export function httpOAuthCommand(url: string): string {
  return `claude mcp add --transport http crewline ${url}`;
}

/** Claude Desktop's claude_desktop_config.json entry. */
export function desktopConfig(info: ConnectInfo, token: string): string {
  return JSON.stringify(
    {
      mcpServers: {
        crewline: {
          command: info.program ?? 'crewline',
          args: ['mcp', '--data-dir', dataDir(info)],
          env: { CREWLINE_TOKEN: token },
        },
      },
    },
    null,
    2,
  );
}

/** A project's shared .mcp.json: the token stays in each person's
 * environment, never in the file. */
export function mcpJson(info: ConnectInfo): string {
  const tok = '${CREWLINE_TOKEN}';
  const entry =
    info.kind === 'server'
      ? { type: 'http', url: info.mcp_url ?? 'https://<server>/mcp', headers: { Authorization: `Bearer ${tok}` } }
      : { type: 'stdio', command: info.program ?? 'crewline', args: ['mcp', '--data-dir', dataDir(info)], env: { CREWLINE_TOKEN: tok } };
  return JSON.stringify({ mcpServers: { crewline: entry } }, null, 2);
}

async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/** A command or snippet with a Copy button. */
export function CopyBlock({ text, what, wrap = true }: { text: string; what: string; wrap?: boolean }) {
  const [state, setState] = useState<'idle' | 'copied' | 'failed'>('idle');
  return (
    <div className="ai-copy">
      <pre className={wrap ? 'wrap' : ''} tabIndex={0} aria-label={what}>
        <code>{text}</code>
      </pre>
      <button
        type="button"
        className="btn small"
        aria-label={`Copy ${what}`}
        onClick={async () => {
          setState((await copyText(text)) ? 'copied' : 'failed');
          window.setTimeout(() => setState('idle'), 2000);
        }}
      >
        <svg aria-hidden="true" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <rect x="9" y="9" width="11" height="11" rx="2" />
          <path d="M5 15V6a2 2 0 0 1 2-2h9" />
        </svg>
        {state === 'copied' ? 'Copied' : state === 'failed' ? 'Select and copy' : 'Copy'}
      </button>
      <span className="sr" role="status">{state === 'copied' ? `${what} copied` : ''}</span>
    </div>
  );
}

/** Dates as people read them: 18 Dec 2026, or Today 13:52. */
export function when(iso: string | null): string {
  if (!iso) return 'Never';
  const d = new Date(iso);
  const now = new Date();
  if (d.toDateString() === now.toDateString())
    return `Today ${d.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit', hour12: false })}`;
  return d.toLocaleDateString('en-GB', { day: 'numeric', month: 'short', year: 'numeric' });
}
