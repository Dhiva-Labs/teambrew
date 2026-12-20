// The API client. Every request goes to the app's own address; the desktop
// window adds the launch secret header itself, so the page never sees it.
import { navigate } from './router';

export type Status = { id: string; name: string; category: 'todo' | 'active' | 'done' };

export type Project = {
  id: string;
  key: string;
  name: string;
  colour: string;
  status: string;
  lead_id: string | null;
  description: string;
  statuses: Status[];
  deleted_at: string | null;
  auto_schedule: boolean;
  open_tasks: number;
  tasks: number;
  /** A task enters a done status only once its reviewer approves it. */
  require_review?: boolean;
};

export type Task = {
  id: string;
  key: string;
  project_id: string;
  project_key: string;
  number: number;
  parent_id: string | null;
  title: string;
  description: string;
  status: string;
  priority: string;
  planned_start: string | null;
  planned_end: string | null;
  deadline: string | null;
  actual_start: string | null;
  completed_at: string | null;
  estimate_hours: number | null;
  progress: number;
  milestone: boolean;
  labels: string[];
  assignee_id: string | null;
  watchers: string[];
  sort_key: string;
  created_at: string;
  updated_at: string;
  deleted_at: string | null;
  /** S2: "WEB-•3f2a" for a task made offline and not yet synced; its key is then null. */
  provisional_key?: string | null;
  /** Who reviews it, and where the review is: ready, approved, changes, or null. */
  reviewer_id?: string | null;
  review_state?: 'ready' | 'approved' | 'changes' | null;
  /** Why it is blocked; null when it is not. */
  blocked_reason?: string | null;
};

export type Label = { id: string; project_id: string; name: string; colour: string; deleted_at: string | null };

export type Change = { field: string; old: unknown; new: unknown };

export type ImportProvenance = {
  seq: number;
  origin_event_id: string;
  import_batch_id: string;
  imported_at: string;
  imported_by_id: string | null;
  imported_by_name: string | null;
  source_workspace: string;
  original_actor_name: string;
  actor_id: string | null;
  actor_name: string | null;
  ai: boolean;
  agent: string | null;
  actor_label: string;
  note: string;
  undone: boolean;
};

export type LogEvent = {
  seq: number;
  id: string;
  at: string;
  project_id: string | null;
  actor_id: string | null;
  actor_name: string | null;
  via: string;
  agent: string | null;
  entity_type: string;
  entity_id: string;
  entity_key: string | null;
  entity_title: string | null;
  action: string;
  changes: Change[];
  batch_id: string | null;
  /** Set when an import brought this event in (moves or merge-import). */
  imported_at?: string | null;
  /** Set on events copied by project merge-import (M7). */
  imported?: ImportProvenance | null;
};

export type Person = { id: string; name: string; colour: string; role: string };

export type Snapshot = {
  path: string;
  kind: string;
  taken_at: string;
  info: { schema: number; head_seq: number; events: number; instance_id: string | null; mode: string | null };
};

export type AppState = {
  state: 'setup' | 'ready' | 'recovery';
  version: string;
  kept_on: string;
  data_dir: string;
  storage_warning: string | null;
  schema?: number;
  workspace?: { id: string; name: string; timezone: string; working_days: string } | null;
  me?: Person | null;
  recovery?: { reason: string; file_schema: number; program_schema: number; offers: Snapshot[] };
};

export class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

// Whether this is a team server, from the open /api/instance; asked once,
// and only after a 401. The desktop never sends anyone to sign in.
let serverMode: boolean | null = null;
async function isServerMode(): Promise<boolean> {
  if (serverMode === null) {
    try {
      const res = await fetch('/api/instance', { headers: { Accept: 'application/json' } });
      if (res.ok) serverMode = (await res.json())?.mode === 'server';
    } catch {
      // Unknown: ask again next time.
    }
  }
  return serverMode === true;
}

/** Pages a signed-out person may be on, so a 401 there never redirects. */
const SIGNED_OUT_PAGES = ['/signin', '/setup-server'];

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = { Accept: 'application/json' };
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  // One id per change, so a retried request is never applied twice.
  if (method !== 'GET') headers['X-Client-Op-Id'] = crypto.randomUUID();
  const init: RequestInit = { method, headers, body: body === undefined ? undefined : JSON.stringify(body) };
  let res: Response;
  try {
    res = await fetch(path, init);
  } catch {
    res = await fetch(path, init); // same op id: the server answers from its receipt
  }
  if (res.status === 401 && !SIGNED_OUT_PAGES.includes(location.pathname) && (await isServerMode())) {
    // Back to this page after signing in.
    navigate(`/signin?next=${encodeURIComponent(location.pathname)}`);
  }
  const text = await res.text();
  const data = text ? JSON.parse(text) : null;
  // A team server with no owner yet answers only setup.
  if (res.status === 503 && data?.setup_required && !SIGNED_OUT_PAGES.includes(location.pathname)) {
    navigate('/setup-server');
  }
  if (!res.ok) throw new ApiError(res.status, (data && data.error) || `Request failed (${res.status})`);
  return data as T;
}

export const api = {
  get: <T>(path: string) => request<T>('GET', path),
  post: <T>(path: string, body?: unknown) => request<T>('POST', path, body ?? {}),
  patch: <T>(path: string, body: unknown) => request<T>('PATCH', path, body),
  put: <T>(path: string, body: unknown) => request<T>('PUT', path, body),
  del: <T>(path: string, body?: unknown) => request<T>('DELETE', path, body),
};
