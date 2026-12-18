// The server slice's API: types and calls for sign-in, setup and admin.
import { useEffect, useState } from 'react';
import { ApiError, api } from '../../api';

export type Epoch = { counter: number; nonce: string };

export type ServerStatus = {
  mode: 'server';
  version: string;
  instance_id: string;
  epoch: Epoch;
  setup: { required: boolean; step: number; finished: boolean };
  workspace: string | null;
  public_url: string;
  insecure_http: boolean;
};

export type Me = {
  user: { id: string; name: string; colour: string; email: string | null; role: string };
  two_factor: boolean;
  two_factor_prompt: boolean;
  is_admin: boolean;
  session_id: string | null;
  setup: { owner_ready: boolean; step: number; completed_at: string | null };
  epoch: Epoch;
  workspace: string | null;
  server: { public_url: string; insecure_http: boolean };
  /** When the workspace was restored: the backup's time, until an admin reviews it. */
  restored_from?: string | null;
};

export type Session = {
  id: string;
  user_id: string;
  user_name: string;
  device: string;
  ip: string | null;
  created_at: string;
  last_seen_at: string;
  expires_at: string;
  current: boolean;
};

export type Member = { project_id: string; project_key: string; project_name: string; role: string };

export type UserRow = {
  id: string;
  name: string;
  colour: string;
  email: string | null;
  role: string;
  can_sign_in: boolean;
  disabled: boolean;
  two_factor: boolean;
  sessions: number;
  last_seen_at: string | null;
  projects: Member[];
};

export type Grant = { project_id: string; role: string };

export type InviteRow = {
  id: string;
  role: string;
  projects: Grant[];
  claims_user_id: string | null;
  claims_name: string | null;
  email: string | null;
  name: string | null;
  created_by_name: string | null;
  created_at: string;
  expires_at: string;
  emailed_at: string | null;
  used_at: string | null;
  revoked_at: string | null;
  status: 'open' | 'used' | 'revoked' | 'expired';
};

export type Overview = {
  backups: { last_at: string | null; banner: boolean; last_error: string | null; last_error_at: string | null; hour_utc: number; folder: string };
  restore_notice: { restored_at: string; backup_time: string; epoch: Epoch; events_lost: number | null } | null;
  epoch: Epoch;
  email_configured: boolean;
  insecure_http: boolean;
  public_url: string;
  instance_id: string;
  version: string;
  admins_without_two_factor: string[];
  setup: { owner_ready: boolean; step: number; completed_at: string | null };
  me: { id: string; role: string };
};

export type Smtp = {
  host: string;
  port: number;
  security: 'starttls' | 'tls' | 'none';
  username: string | null;
  from_address: string;
  from_name: string | null;
};

export type Check = { name: string; level: 'ok' | 'warn' | 'fail'; detail: string };
export type ChecklistItem = { id: string; done: boolean; text: string };

/** A request that never redirects to sign-in: for the pages a signed-out
 * person is on, and for finding out whether this is a team server. */
export async function raw<T>(method: string, path: string, body?: unknown, headers: Record<string, string> = {}): Promise<T> {
  const h: Record<string, string> = { Accept: 'application/json', ...headers };
  let payload: BodyInit | undefined;
  if (body instanceof Blob) payload = body;
  else if (body !== undefined) {
    h['Content-Type'] = 'application/json';
    payload = JSON.stringify(body);
  }
  const res = await fetch(path, { method, headers: h, body: payload });
  const text = await res.text();
  let data: unknown = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    data = null;
  }
  if (!res.ok) {
    const err = data && typeof data === 'object' ? (data as { error?: unknown }).error : undefined;
    const msg = typeof err === 'string' && err ? err : `Request failed (${res.status})`;
    throw new ApiError(res.status, msg);
  }
  return data as T;
}

export const server = {
  status: () => raw<ServerStatus>('GET', '/api/server/status'),
  me: () => raw<Me>('GET', '/api/auth/me'),
  put: <T>(path: string, body: unknown) => raw<T>('PUT', path, body),
  get: api.get,
  post: api.post,
  patch: api.patch,
  del: api.del,
};

// --- Who is signed in, shared by the shell's parts (one request). ---

let meCache: Promise<Me | null> | null = null;

/** Me on a team server; null on the desktop (or signed out). */
export function loadMe(fresh = false): Promise<Me | null> {
  if (!meCache || fresh) meCache = server.me().catch(() => null);
  return meCache;
}

export function useMe(): Me | null {
  const [me, setMe] = useState<Me | null>(null);
  useEffect(() => {
    let live = true;
    loadMe().then((m) => live && setMe(m));
    return () => {
      live = false;
    };
  }, []);
  return me;
}

export function errorText(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/** "18 Dec 2026, 14:05" in the reader's own time. */
export function when(iso: string | null | undefined): string {
  if (!iso) return 'never';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, { day: 'numeric', month: 'short', year: 'numeric', hour: '2-digit', minute: '2-digit' });
}

export function ago(iso: string | null | undefined): string {
  if (!iso) return 'never';
  const s = (Date.now() - new Date(iso).getTime()) / 1000;
  if (s < 90) return 'just now';
  if (s < 5400) return `${Math.round(s / 60)} minutes ago`;
  if (s < 129600) return `${Math.round(s / 3600)} hours ago`;
  return `${Math.round(s / 86400)} days ago`;
}

export const ROLE_NAMES: Record<string, string> = { owner: 'Owner', admin: 'Admin', member: 'Member', guest: 'Guest' };
export const PROJECT_ROLE_NAMES: Record<string, string> = { lead: 'Lead', editor: 'Editor', commenter: 'Commenter', viewer: 'Viewer' };

/** A parameter after the # (#token=..., #invite=...), kept up to date when
 * only the hash changes, as when a link is pasted into an open tab. */
export function useHashParam(name: string): string | null {
  const read = () => new URLSearchParams(location.hash.replace(/^#/, '')).get(name);
  const [v, setV] = useState(read);
  useEffect(() => {
    const on = () => setV(read());
    window.addEventListener('hashchange', on);
    return () => window.removeEventListener('hashchange', on);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [name]);
  return v;
}
