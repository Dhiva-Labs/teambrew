// The moves slice's API: where the workspace lives, the move, replacing
// it, and the teams this computer has joined.
import { ApiError, api } from '../../api';

export type Lock = { reason: string; moved_to: string | null; locked_at: string | null };

export type MovesStatus = {
  desktop: boolean;
  version: string;
  data_dir: string;
  state: 'setup' | 'ready' | 'recovery';
  mode?: string | null;
  workspace_name?: string | null;
  kept_on: string;
  locked?: boolean;
  moved_message?: string | null;
  lock?: Lock | null;
  people_without_email?: { id: string; name: string }[];
};

export type Team = {
  id: string;
  name: string;
  origin: string;
  url: string;
  added_at: string;
  opened_at: string | null;
  ca_pin?: string | null;
  ca_fingerprint?: string | null;
  instance_id?: string | null;
  reachable?: boolean | null;
  last_reachable_at?: string | null;
  moved_to?: string | null;
};

export type DiscoveredTeam = {
  short_id: string;
  ca_hex16: string;
  version: number;
  name: string | null;
  host: string;
  port: number;
  addresses: string[];
  address: string;
  origin: string;
};

export type LanProbe = {
  host: string;
  port: number;
  origin: string;
  ca_pin: string;
  ca_fingerprint: string;
  ca_hex16: string;
};

export type TeamReachability = {
  id: string;
  name: string;
  origin: string;
  reachable: boolean;
  lan: boolean;
  moved_to?: string | null;
  error?: string | null;
};

export type Archive = { name: string; kind: 'backup' | 'move' | 'replaced'; taken_at: string; bytes: number };

export type Picked = {
  token: string;
  file_name: string;
  workspace_name: string | null;
  written_at: string | null;
  schema: number;
  events: number;
  moved: boolean;
  moved_to: string | null;
  fork_warning: string | null;
};

export type ExportReport = {
  path: string;
  file_name: string;
  bytes: number;
  moved_to: string | null;
  workspace_name: string | null;
  events: number;
  locked_now: boolean;
};

/** The host of an address, as "Kept on" shows it. */
export function host(url: string | null | undefined): string {
  if (!url) return 'your team server';
  return url.replace(/^[a-z]+:\/\//, '').replace(/\/$/, '');
}

/** Opens a joined team. The desktop window turns this into the team's own
 * window, with its own session; a plain browser follows the redirect. */
export function openTeam(id: string) {
  window.open(`/api/moves/teams/${encodeURIComponent(id)}/open`, '_blank', 'noopener');
}

export async function addTeam(address: string, name?: string): Promise<Team> {
  return api.post<Team>('/api/moves/teams', { address, name: name || undefined });
}

export async function discoverLanTeams(): Promise<DiscoveredTeam[]> {
  const r = await api.get<{ teams: DiscoveredTeam[] }>('/api/lan/discover');
  return r.teams ?? [];
}

export async function probeLanHost(address: string): Promise<LanProbe> {
  return api.post<LanProbe>('/api/lan/probe', { address });
}

export async function joinLanTeam(body: {
  invite_link?: string;
  address?: string;
  ca_pin?: string;
  confirmed?: boolean;
  confirmed_fingerprint?: string;
  name?: string;
}): Promise<Team> {
  return api.post<Team>('/api/lan/join', body);
}

/** "I'm setting up this server": checks the office LAN box against its
 * pinned CA and the admin key, then saves it; its first window opens the
 * server's own setup. */
export async function claimLanServer(body: {
  setup?: string;
  address?: string;
  key?: string;
  fingerprint?: string;
  name?: string;
}): Promise<Team> {
  return api.post<Team>('/api/lan/claim', body);
}

export async function updateTeamAddress(id: string, address: string): Promise<Team> {
  return api.post<Team>(`/api/lan/teams/${encodeURIComponent(id)}/address`, { address });
}

export async function checkTeamReachability(): Promise<TeamReachability[]> {
  return api.get<TeamReachability[]>('/api/lan/teams/reachability');
}

/** Sends a chosen file as the request body; the page never sees its path. */
export async function uploadFile(file: File): Promise<Picked> {
  const res = await fetch(`/api/moves/upload?name=${encodeURIComponent(file.name)}`, {
    method: 'POST',
    headers: { Accept: 'application/json', 'Content-Type': 'application/octet-stream', 'X-Client-Op-Id': crypto.randomUUID() },
    body: file,
  });
  const text = await res.text();
  const data = text ? JSON.parse(text) : null;
  if (!res.ok) throw new ApiError(res.status, (data && data.error) || `Upload failed (${res.status})`);
  return data as Picked;
}

export function kb(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

export function when(iso: string | null | undefined): string {
  if (!iso) return 'unknown date';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, { day: 'numeric', month: 'short', year: 'numeric', hour: '2-digit', minute: '2-digit' });
}
