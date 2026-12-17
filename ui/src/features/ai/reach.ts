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
        note: '.deb: through stdio (crewline mcp). Tested with a scripted MCP client, not yet with Claude Code itself. Snap and Store: not verified yet.',
      },
      {
        status: 'notyet',
        note: "A desktop host's own Claude: stdio, as on the left. Teammates: with a token header and the team's CA, once sharing on your network is built.",
      },
      { status: 'notyet', note: 'With a token header. Built and tested with a scripted client; not yet tried against a real server.' },
    ],
  },
  {
    app: 'Claude Desktop, local servers',
    cells: [
      {
        status: 'notyet',
        note: "Claude Desktop's Linux beta, the snap and the Windows Store build: not verified yet. macOS: no Crewline build in v1.",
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
      { status: 'notyet', note: 'On every plan (Free allows one custom connector), with a personal token. Needs a public server to verify.' },
    ],
  },
  {
    app: 'Claude Code or Claude Desktop through the crewline mcp --team bridge',
    cells: [
      { status: 'notused', note: 'No team.' },
      { status: 'notyet', note: "Online, forwards to the host's /mcp; offline, reads an offline copy. Comes later." },
      { status: 'notyet', note: 'As for my network.' },
    ],
  },
];
