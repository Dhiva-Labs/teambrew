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
  /** A LAN team server with its own private CA. */
  has_team_ca?: boolean;
  lan_mcp_url?: string | null;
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

export function dataDir(info: ConnectInfo): string {
  return info.data_dir ?? '<data folder>';
}

/** The Claude Code command for this computer's workspace over stdio. The
 * name comes before --env, whose values run on until the next option. */
export function stdioCommand(info: ConnectInfo, token: string): string {
  const program = info.program ?? 'teambrew';
  return `claude mcp add --transport stdio teambrew --env TEAMBREW_TOKEN=${token} -- ${shq(program)} mcp --data-dir ${shq(dataDir(info))}`;
}

/** The Dhiva Labs plugin marketplace for Claude Code, and the plugin in it. */
export const PLUGIN_MARKETPLACE = 'Dhiva-Labs/claude-plugins';
export const PLUGIN_ADD_MARKETPLACE = `claude plugin marketplace add ${PLUGIN_MARKETPLACE}`;
export const PLUGIN_INSTALL = 'claude plugin install teambrew@dhiva-labs';

/** The skills the teambrew plugin adds, with what to type for each. */
export const PLUGIN_SKILLS: { name: string; what: string; example: string }[] = [
  { name: 'plan-a-project', what: 'Turns a brief or checklist into a project with tasks, dates, assignees and dependencies, after you approve the plan.', example: 'Plan the office move in Teambrew from this list: …' },
  { name: 'weekly-status-report', what: 'Writes a status report from the Done report: what was delivered, what is late and what is next.', example: 'Write this week’s status for WEB' },
  { name: 'reschedule', what: 'Moves tasks or a whole project, pushing what depends on them, after showing the preview.', example: 'Slip everything in WEB after 2027-03-01 by a week' },
  { name: 'whats-slipping', what: 'Finds overdue and at-risk tasks and says why each one is slipping.', example: 'What is slipping in OPS?' },
  { name: 'triage-my-work', what: 'Sorts your own tasks into overdue, this week, coming up and unscheduled.', example: 'Triage my work for this week' },
];

export function httpCommand(url: string): string {
  return `claude mcp add --transport http teambrew ${url} --header "Authorization: Bearer $TEAMBREW_TOKEN"`;
}

export function httpOAuthCommand(url: string): string {
  return `claude mcp add --transport http teambrew ${url}`;
}

/** Claude Desktop's claude_desktop_config.json entry. */
export function desktopConfig(info: ConnectInfo, token: string): string {
  return JSON.stringify(
    {
      mcpServers: {
        teambrew: {
          command: info.program ?? 'teambrew',
          args: ['mcp', '--data-dir', dataDir(info)],
          env: { TEAMBREW_TOKEN: token },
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
  const tok = '${TEAMBREW_TOKEN}';
  const entry =
    info.kind === 'server'
      ? { type: 'http', url: info.mcp_url ?? 'https://<server>/mcp', headers: { Authorization: `Bearer ${tok}` } }
      : { type: 'stdio', command: info.program ?? 'teambrew', args: ['mcp', '--data-dir', dataDir(info)], env: { TEAMBREW_TOKEN: tok } };
  return JSON.stringify({ mcpServers: { teambrew: entry } }, null, 2);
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
