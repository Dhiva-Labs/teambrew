// Which Claude can reach which install (plan 11.2). A cell says "yes" only
// once that route has been verified with that Claude app; change a cell here
// (and in docs/MCP.md) when its check passes. What was checked, and when, is
// in docs/MCP.md under "Reach".

export type Cell = { status: 'yes' | 'notyet' | 'no' | 'notused'; note?: string };
export type ReachRow = { app: string; cells: [Cell, Cell, Cell] };

export const REACH_COLUMNS = [
  'Just this computer',
  'My network (desktop host or LAN box)',
  'Server on public HTTPS (port 443)',
] as const;

export const REACH: ReachRow[] = [
  {
    app: 'Claude Code',
    cells: [
      {
        status: 'notyet',
        note: '.deb: through stdio (teambrew mcp), or the teambrew plugin with skills (marketplace not public yet; not verified with Claude Code). Tested with a scripted MCP client, not yet with Claude Code itself. Snap and Store: not verified yet.',
      },
      {
        status: 'notyet',
        note: "A desktop host's own Claude: stdio, as on the left. Teammates: with a token header and the team's CA, once sharing on your network is built.",
      },
      {
        status: 'notyet',
        note: 'OAuth sign-in (`claude mcp add --transport http teambrew https://<server>/mcp`, then `/mcp`) or a personal token header. Tested in-process; not yet verified against a public server.',
      },
    ],
  },
  {
    app: 'Claude Desktop, local servers',
    cells: [
      {
        status: 'notyet',
        note: 'One-click extension (.mcpb) for Linux x86_64; macOS and Windows builds are not built yet. Not verified in Claude Desktop yet.',
      },
      { status: 'notyet', note: "A desktop host's own: as on the left. Everyone else: only through the bridge (last row)." },
      { status: 'notyet', note: 'Through a custom connector: needs a public server to verify.' },
    ],
  },
  {
    app: 'claude.ai web and mobile, and Desktop custom connectors',
    cells: [
      { status: 'no' },
      { status: 'no', note: 'A LAN box with a public tunnel moves to the server column; a desktop host cannot.' },
      {
        status: 'notyet',
        note: 'Sign in with OAuth on every plan (Free, Pro, Max, Team and Enterprise), with each member logged as themselves. Needs a public server to verify.',
      },
    ],
  },
  {
    app: 'Claude Code or Claude Desktop through the teambrew mcp --team bridge',
    cells: [
      { status: 'notused', note: 'No team.' },
      { status: 'notyet', note: "Online, forwards to the host's /mcp (checked against a loopback team server, not yet a LAN box with its own certificate); offline, reads the offline copy. Connect Claude sets it up for each team." },
      { status: 'notyet', note: 'As for my network.' },
    ],
  },
];
