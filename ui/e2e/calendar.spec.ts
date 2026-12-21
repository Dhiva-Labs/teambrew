import { spawn, type ChildProcess } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { mkdtempSync, readFileSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { expect, test, type APIRequestContext, type Page } from '@playwright/test';

// The calendar slice: Export .ics and the server-only subscribe links, the
// Done report (print and CSV), CSV and JSON export, CSV import, and the
// Google Calendar settings, connect flow and Disconnect against a fake Google.

const PORT = Number(process.env.TEAMBREW_E2E_PORT);
const BASE = `http://127.0.0.1:${PORT}`;
// Each browser makes its own projects on the shared server, as m0.spec.ts does.
const B = (name: string) => ({ chromium: 'C', firefox: 'F', webkit: 'K' })[name] ?? 'X';

async function ensureSetup(page: Page) {
  await page.goto('/');
  const setup = page.getByRole('heading', { name: 'Welcome to Teambrew' });
  const shell = page.getByRole('navigation', { name: 'Workspace' });
  await expect(setup.or(shell)).toBeVisible();
  if (await setup.isVisible()) {
    await page.getByLabel('Your name').fill('Asha Rao');
    await page.getByLabel('Workspace name').fill('Northwind Studio');
    await page.getByRole('button', { name: 'Create workspace' }).click();
  }
  // Another spec may have made the workspace a moment earlier: then this
  // page's own setup is refused, and a reload shows the workspace.
  await expect(async () => {
    if (!(await shell.isVisible())) await page.goto('/');
    await expect(shell).toBeVisible({ timeout: 2_000 });
  }).toPass({ timeout: 15_000 });
}

/** API calls as the window makes them (state-changing requests send Origin). */
function apiOf(request: APIRequestContext, base: string) {
  const headers = { Origin: base, 'Content-Type': 'application/json' };
  return {
    get: async (path: string) => (await request.get(`${base}${path}`)).json(),
    post: async (path: string, body: unknown) => {
      const r = await request.post(`${base}${path}`, { headers, data: body });
      expect(r.ok(), await r.text()).toBeTruthy();
      return r.json();
    },
    patch: async (path: string, body: unknown) => {
      const r = await request.patch(`${base}${path}`, { headers, data: body });
      expect(r.ok(), await r.text()).toBeTruthy();
      return r.json();
    },
  };
}

function day(offset: number): string {
  const d = new Date();
  d.setDate(d.getDate() + offset);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

async function project(api: ReturnType<typeof apiOf>, key: string, name: string) {
  const existing = (await api.get('/api/projects')) as { key: string; id: string }[];
  return existing.find((p) => p.key === key) ?? api.post('/api/projects', { key, name });
}

test('Export .ics, and subscribe links are server only on the desktop', async ({ page, request, browserName }) => {
  const K = `ICS${B(browserName)}`;
  await ensureSetup(page);
  const api = apiOf(request, BASE);
  const me = (await api.get('/api/state')).me.id;
  await project(api, K, 'Calendar check');
  await api.post(`/api/projects/${K}/tasks`, { title: 'Plan the launch', planned_start: '2026-12-07', planned_end: '2026-12-11', assignee_id: me });
  await api.post(`/api/projects/${K}/tasks`, { title: 'Hand in the report', deadline: '2026-12-15' });

  // The old address opens Settings -> Connections.
  await page.goto('/settings/calendar');
  await expect(page.getByRole('heading', { level: 1, name: 'Connections' })).toBeVisible();
  await expect(page).toHaveURL(/\/settings\/connections$/);
  await page.getByRole('button', { name: 'Show details for Calendar feeds (.ics)' }).click();
  const feeds = page.getByRole('region', { name: 'Subscribe links' });
  await expect(feeds.getByText('Server only')).toBeVisible();
  await expect(feeds).toContainText("can't reach a workspace kept on this computer");
  await expect(feeds.getByRole('button', { name: /Make a link/ })).toHaveCount(0);

  const ics = page.getByRole('region', { name: 'Export .ics', exact: true });
  await expect(ics).toContainText('Google Calendar takes files up to 1 MB');
  let [download] = await Promise.all([page.waitForEvent('download'), ics.getByRole('button', { name: 'Export .ics' }).click()]);
  let text = readFileSync(await download.path(), 'utf8');
  expect(download.suggestedFilename()).toMatch(/\.ics$/);
  expect(text).toContain('BEGIN:VCALENDAR');
  expect(text).toContain(`SUMMARY:${K}-1 Plan the launch`);
  expect(text).toContain('DTEND;VALUE=DATE:20261212');
  expect(text).not.toContain('Hand in the report');

  await ics.getByLabel('Which tasks').selectOption({ label: `All of ${K} Calendar check` });
  [download] = await Promise.all([page.waitForEvent('download'), ics.getByRole('button', { name: 'Export .ics' }).click()]);
  text = readFileSync(await download.path(), 'utf8');
  expect(download.suggestedFilename()).toBe(`teambrew-${K.toLowerCase()}.ics`);
  expect(text).toContain(`SUMMARY:Due: ${K}-2 Hand in the report`);

  // Google: a build without a bundled client says so, with no setup wall; an
  // own Desktop app client is optional, under Advanced (no My team here).
  const google = page.getByRole('region', { name: 'Google Calendar' });
  await expect(google).toContainText("Google connection isn't available in this build");
  await expect(google.getByRole('heading', { name: 'Use your own Google client' })).toBeHidden();
  await google.getByRole('button', { name: 'Show details for Google Calendar' }).click();
  await google.getByText('Advanced').click();
  await google.getByRole('button', { name: 'Use your own Google client' }).click();
  await expect(google.getByRole('heading', { name: 'Use your own Google client' })).toBeVisible();
  await expect(google.getByRole('radio', { name: 'My team' })).toBeHidden();
  await expect(google.getByRole('button', { name: 'Save Google client' })).toBeDisabled();
});

test('the Done report: by project and person, print and CSV, and open work', async ({ page, request, browserName }) => {
  const K = `DONE${B(browserName)}`;
  await ensureSetup(page);
  await page.addInitScript(() => {
    (window as unknown as { printed: number }).printed = 0;
    window.print = () => {
      (window as unknown as { printed: number }).printed++;
    };
  });
  const api = apiOf(request, BASE);
  const me = (await api.get('/api/state')).me.id;
  await project(api, K, 'Report check');
  const t1 = await api.post(`/api/projects/${K}/tasks`, { title: 'Finished on plan', planned_end: day(0), assignee_id: me });
  const t2 = await api.post(`/api/projects/${K}/tasks`, { title: 'Finished late', planned_end: day(-2) });
  await api.post(`/api/projects/${K}/tasks`, { title: 'Still open and late', planned_end: day(-3) });
  await api.post(`/api/projects/${K}/tasks`, { title: 'Due very soon', deadline: day(2) });
  await api.patch(`/api/tasks/${t1.id}`, { status: 'done', completed_at: day(0) });
  await api.patch(`/api/tasks/${t2.id}`, { status: 'done', completed_at: day(0) });

  await page.goto('/reports');
  const report = page.getByRole('region', { name: 'Done', exact: true });
  await expect(report.getByRole('radio', { name: 'This week' })).toHaveAttribute('aria-checked', 'true');
  const group = report.getByRole('region', { name: `${K} Report check` });
  await expect(group).toContainText('2 finished, 1 on time, 1 late (50% on time)');
  await expect(group.getByRole('row', { name: /Finished on plan/ })).toContainText('On time');
  await expect(group.getByRole('row', { name: /Finished late/ })).toContainText('2 days late');
  await expect(report.getByLabel('Totals')).toContainText('on-time rate');

  await report.getByRole('radio', { name: 'By person' }).click();
  await expect(report.getByRole('region', { name: 'Asha Rao' }).getByRole('row', { name: new RegExp(`${K}-1\\b.*Finished on plan`) })).toBeVisible();
  await expect(report.getByRole('region', { name: 'Nobody assigned' }).getByRole('row', { name: new RegExp(`${K}-2\\b.*Finished late`) })).toBeVisible();

  const overdue = report.getByRole('region', { name: 'Overdue', exact: true });
  await expect(overdue).toContainText('Still open and late');
  await expect(overdue.getByRole('listitem').filter({ hasText: `${K}-3` })).toContainText('3 days overdue');
  await expect(report.getByRole('region', { name: /Due in the next 7 days/ })).toContainText(`${K}-4`);

  // Last week: nothing of this project finished then.
  await report.getByRole('radio', { name: 'Last week' }).click();
  await expect(report.getByRole('region', { name: `${K} Report check` })).toHaveCount(0);
  await report.getByRole('radio', { name: 'Custom range' }).click();
  await report.getByLabel('From').fill(day(-1));
  await report.getByLabel('To').fill(day(1));
  await expect(report.getByRole('region', { name: 'Asha Rao' })).toContainText(`${K}-1`);

  const [download] = await Promise.all([page.waitForEvent('download'), report.getByRole('button', { name: 'Download CSV' }).click()]);
  const csv = readFileSync(await download.path(), 'utf8');
  expect(csv.split('\n')[0]).toBe('Project,Key,Title,Assignee,Planned end,Deadline,Finished,Result,Days late');
  expect(csv).toContain(`${K} Report check,${K}-2,Finished late,,`);
  expect(csv).toContain('2 days late,2');

  // Print: only the report is printed.
  await report.getByRole('button', { name: 'Print or save as PDF' }).click();
  expect(await page.evaluate(() => (window as unknown as { printed: number }).printed)).toBe(1);
  await page.emulateMedia({ media: 'print' });
  await expect(page.getByRole('navigation', { name: 'Workspace' })).toBeHidden();
  await expect(page.getByRole('region', { name: 'Export and import' })).toBeHidden();
  await expect(report.getByRole('region', { name: 'Asha Rao' })).toBeVisible();
  await expect(report.getByRole('radio', { name: 'By person' })).toBeHidden();
  await expect(report).toContainText('Northwind Studio, finished');
  await page.emulateMedia({ media: 'screen' });
});

test('CSV and JSON export, and CSV import with a preview', async ({ page, request, browserName }) => {
  const E = `EXPT${B(browserName)}`;
  const I = `IMPT${B(browserName)}`;
  await ensureSetup(page);
  const api = apiOf(request, BASE);
  await project(api, E, 'Export check');
  await project(api, I, 'Import check');
  await api.post(`/api/projects/${E}/tasks`, { title: '=cmd|calc', planned_end: '2026-12-11', priority: 'high' });
  await api.post(`/api/projects/${E}/tasks`, { title: 'Write, then "check"', planned_end: '2026-12-20' });

  await page.goto('/reports');
  const panel = page.getByRole('region', { name: 'Export and import' });
  const tasks = panel.getByRole('group', { name: 'Tasks as CSV' });
  await tasks.getByLabel('Project').selectOption({ label: `${E} Export check` });
  let [download] = await Promise.all([page.waitForEvent('download'), tasks.getByRole('button', { name: 'Download tasks CSV' }).click()]);
  let text = readFileSync(await download.path(), 'utf8');
  expect(download.suggestedFilename()).toBe(`teambrew-tasks-${E.toLowerCase()}.csv`);
  expect(text.split('\n')).toHaveLength(4);
  expect(text).toContain("'=cmd|calc");
  expect(text).toContain('"Write, then ""check"""');

  [download] = await Promise.all([page.waitForEvent('download'), panel.getByRole('button', { name: 'Download JSON' }).click()]);
  text = readFileSync(await download.path(), 'utf8');
  const json = JSON.parse(text);
  expect(json.format).toBe('teambrew-workspace-export');
  expect(json.tables.task.some((t: { title: string }) => t.title === '=cmd|calc')).toBeTruthy();
  expect(text).not.toContain('token_hash');
  expect(text).not.toContain('refresh_token');

  // Import: a file with a row that can't go in.
  const imp = panel.getByRole('group', { name: 'Import tasks from CSV' });
  await expect(imp.getByLabel(/CSV file/)).toBeDisabled();
  await imp.getByLabel('Into project').selectOption({ label: `${I} Import check` });
  const csv = 'Name,Due date,Status,Comment\nOrder chairs,2026-12-20,Done,Six of them\nBook movers,soon,Planned,\nPack the kitchen,2026-12-22,In progress,\n';
  await imp.getByLabel(/CSV file/).setInputFiles({ name: 'move.csv', mimeType: 'text/csv', buffer: Buffer.from(csv) });
  await expect(imp).toContainText('3 rows. 2 ready to import, 1 with problems (skipped).');
  await expect(imp.getByLabel('Field for column Name')).toHaveValue('title');
  await expect(imp.getByLabel('Field for column Due date')).toHaveValue('deadline');
  await expect(imp.getByLabel('Field for column Comment')).toHaveValue('');
  await expect(imp.getByRole('list', { name: 'Rows with problems' })).toContainText('Row 3: "soon" is not a date');
  await imp.getByLabel('Field for column Comment').selectOption({ label: 'Description' });
  await expect(imp.getByLabel('Field for column Comment')).toHaveValue('description');
  await imp.getByRole('button', { name: 'Import 2 tasks' }).click();
  await expect(imp.getByRole('status').first()).toContainText(`Imported 2 tasks into ${I} as one change. 1 row was skipped.`);
  await expect(imp.getByRole('button', { name: 'Undo this import' })).toBeVisible();

  await imp.getByRole('link', { name: I }).click();
  await expect(page.getByRole('link', { name: 'Order chairs', exact: true })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Pack the kitchen', exact: true })).toBeVisible();
  await page.getByRole('link', { name: 'Order chairs', exact: true }).click();
  await expect(page.getByRole('textbox', { name: 'Description' })).toHaveValue('Six of them');
});

// ---- Google Calendar against a fake Google, on a second Teambrew ----

type Ev = Record<string, unknown> & { id: string; status?: string; summary?: string };
// changed: when each event last changed, by the fake's counter, for sync tokens.
type FakeCal = { summary: string; description: string; events: Map<string, Ev>; changed: Map<string, number> };
type FakeFile = { id: string; name: string; mimeType: string; parents: string[]; appProperties: Record<string, string>; trashed: boolean; data: Buffer };

function fakeGoogle(port: number) {
  const codes = new Map<string, { challenge: string; redirect: string }>();
  const refresh = new Map<string, boolean>();
  const access = new Map<string, string>();
  const calendars = new Map<string, FakeCal>();
  const files = new Map<string, FakeFile>();
  const authScopes: string[] = [];
  // While offline, every connection is dropped: Google can't be reached.
  const state = { offline: false };
  let n = 0;
  const b64 = (o: unknown) => Buffer.from(JSON.stringify(o)).toString('base64url');
  const server: Server = createServer(async (req, res) => {
    if (state.offline) {
      req.socket.destroy();
      return;
    }
    const url = new URL(req.url ?? '/', `http://127.0.0.1:${port}`);
    const chunks: Buffer[] = [];
    for await (const c of req) chunks.push(c as Buffer);
    const rawBytes = Buffer.concat(chunks);
    const raw = rawBytes.toString();
    const send = (status: number, body?: unknown) => {
      res.writeHead(status, { 'Content-Type': 'application/json' });
      res.end(body === undefined ? '' : JSON.stringify(body));
    };
    if (url.pathname === '/o/oauth2/v2/auth') {
      const q = url.searchParams;
      authScopes.push(q.get('scope') ?? '');
      const code = `code-${++n}`;
      codes.set(code, { challenge: q.get('code_challenge')!, redirect: q.get('redirect_uri')! });
      res.writeHead(302, { Location: `${q.get('redirect_uri')}?code=${code}&state=${encodeURIComponent(q.get('state')!)}` });
      return res.end();
    }
    if (url.pathname === '/token') {
      const p = new URLSearchParams(raw);
      if (p.get('grant_type') === 'authorization_code') {
        const c = codes.get(p.get('code')!);
        const verifier = createHash('sha256').update(p.get('code_verifier')!).digest('base64url');
        if (!c || c.challenge !== verifier || c.redirect !== p.get('redirect_uri')) return send(400, { error: 'invalid_grant' });
        const r = `1//refresh-${++n}`;
        const a = `ya29.access-${++n}`;
        refresh.set(r, false);
        access.set(a, r);
        return send(200, {
          access_token: a, refresh_token: r, expires_in: 3599, token_type: 'Bearer',
          scope: 'openid https://www.googleapis.com/auth/calendar.app.created https://www.googleapis.com/auth/drive.file https://www.googleapis.com/auth/userinfo.email',
          id_token: `${b64({ alg: 'RS256' })}.${b64({ email: 'asha@example.com' })}.sig`,
        });
      }
      const r = p.get('refresh_token')!;
      if (refresh.get(r) !== false) return send(400, { error: 'invalid_grant' });
      const a = `ya29.access-${++n}`;
      access.set(a, r);
      return send(200, { access_token: a, expires_in: 3599, token_type: 'Bearer' });
    }
    if (url.pathname === '/revoke') {
      const t = new URLSearchParams(raw).get('token')!;
      if (refresh.has(t)) refresh.set(t, true);
      return send(200, {});
    }
    const token = (req.headers.authorization ?? '').replace('Bearer ', '');
    if (refresh.get(access.get(token) ?? '') !== false) return send(401, { error: { message: 'Invalid Credentials' } });
    // Google Drive: folders, multipart uploads, lists with Teambrew's queries, trash.
    const fileJson = (f: FakeFile) => ({
      id: f.id, name: f.name, mimeType: f.mimeType, parents: f.parents, appProperties: f.appProperties, trashed: f.trashed,
      size: String(f.data.length), webViewLink: `https://drive.google.com/file/d/${f.id}/view`, createdTime: '2026-12-20T10:00:00.000Z',
    });
    const addFile = (meta: Record<string, unknown>, data: Buffer) => {
      const f: FakeFile = {
        id: `f${++n}`, name: String(meta.name), mimeType: String(meta.mimeType ?? 'application/octet-stream'),
        parents: (meta.parents as string[]) ?? [], appProperties: (meta.appProperties as Record<string, string>) ?? {}, trashed: false, data,
      };
      files.set(f.id, f);
      return f;
    };
    if (url.pathname === '/drive/v3/about') return send(200, { user: { emailAddress: 'asha@example.com' } });
    if (url.pathname === '/drive/v3/files' && req.method === 'POST') return send(200, fileJson(addFile(JSON.parse(raw), Buffer.alloc(0))));
    if (url.pathname === '/drive/v3/files') {
      const q = url.searchParams.get('q') ?? '';
      const parent = /'([^']+)' in parents/.exec(q)?.[1];
      const key = /key='([^']+)'/.exec(q)?.[1];
      const value = /value='([^']+)'/.exec(q)?.[1];
      const mime = /mimeType = '([^']+)'/.exec(q)?.[1];
      const list = [...files.values()].filter(
        (f) => !f.trashed && (!parent || f.parents.includes(parent)) && (!mime || f.mimeType === mime) && (!key || f.appProperties[key] === value),
      );
      return send(200, { files: list.map(fileJson) });
    }
    if (url.pathname.startsWith('/drive/v3/files/')) {
      const f = files.get(url.pathname.split('/')[4]);
      if (!f) return send(404, { error: { message: 'notFound', errors: [{ reason: 'notFound' }] } });
      if (req.method === 'PATCH') f.trashed = JSON.parse(raw).trashed ?? f.trashed;
      if (url.searchParams.get('alt') === 'media') {
        res.writeHead(200, { 'Content-Type': 'application/octet-stream' });
        return res.end(f.data);
      }
      return send(200, fileJson(f));
    }
    if (url.pathname === '/upload/drive/v3/files') {
      const boundary = /boundary=(.+)$/.exec(String(req.headers['content-type']))![1];
      const text = rawBytes.toString('latin1');
      const [, metaPart, dataPart] = text.split(`--${boundary}`);
      const meta = JSON.parse(metaPart.slice(metaPart.indexOf('\r\n\r\n') + 4).trim());
      const data = Buffer.from(dataPart.slice(dataPart.indexOf('\r\n\r\n') + 4, -2), 'latin1');
      return send(200, fileJson(addFile(meta, data)));
    }
    const parts = url.pathname.replace('/calendar/v3/calendars', '').split('/').filter(Boolean).map(decodeURIComponent);
    const body = raw ? JSON.parse(raw) : {};
    if (parts.length === 0 && req.method === 'POST') {
      const id = `c${++n}@group.calendar.google.com`;
      calendars.set(id, { summary: body.summary, description: body.description, events: new Map(), changed: new Map() });
      return send(200, { id, ...body });
    }
    const cal = calendars.get(parts[0]);
    if (!cal) return send(404, { error: { message: 'Not Found' } });
    if (parts.length === 1) {
      if (req.method === 'PATCH') Object.assign(cal, { summary: body.summary ?? cal.summary, description: body.description ?? cal.description });
      return send(200, { id: parts[0], summary: cal.summary, description: cal.description });
    }
    if (parts.length === 2 && req.method === 'GET') {
      const filter = url.searchParams.get('privateExtendedProperty');
      const sync = url.searchParams.get('syncToken');
      if (filter && sync) return send(400, { error: { message: 'invalid' } });
      if (filter) {
        const [k, v] = filter.split('=');
        const items = [...cal.events.values()].filter(
          (e) => e.status !== 'cancelled' && (e.extendedProperties as { private: Record<string, string> })?.private?.[k] === v,
        );
        return send(200, { items });
      }
      // Incremental lists: what changed since the token, cancelled events included.
      const since = sync ? Number(sync.replace('sync-', '')) : -1;
      const items = sync
        ? [...cal.events.values()].filter((e) => (cal.changed.get(e.id) ?? 0) > since)
        : [...cal.events.values()].filter((e) => e.status !== 'cancelled');
      return send(200, { items, nextSyncToken: `sync-${++n}` });
    }
    if (parts.length === 2 && req.method === 'POST') {
      if (cal.events.has(body.id)) return send(409, { error: { message: 'duplicate' } });
      cal.events.set(body.id, { ...body, etag: `"${++n}"` });
      cal.changed.set(body.id, n);
      return send(200, body);
    }
    const ev = cal.events.get(parts[2]);
    if (req.method === 'PUT') {
      if (!ev) return send(404, {});
      cal.events.set(parts[2], { ...body, etag: `"${++n}"` });
      cal.changed.set(parts[2], n);
      return send(200, body);
    }
    if (req.method === 'DELETE') {
      if (!ev || ev.status === 'cancelled') return send(410, {});
      ev.status = 'cancelled';
      cal.changed.set(parts[2], ++n);
      return send(204);
    }
    return ev ? send(200, ev) : send(404, {});
  });
  server.listen(port, '127.0.0.1');
  // Someone edits an event in Google: it shows in the next incremental list.
  const touch = (cal: FakeCal, id: string) => cal.changed.set(id, ++n);
  return { server, calendars, refresh, state, files, authScopes, touch };
}

/** The environment for a test Teambrew: the fake Google, and a bundled client only when asked for. */
function teambrewEnv(googleBase: string, bundled?: { id: string; secret: string }): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { ...process.env, TEAMBREW_GOOGLE_BASE: googleBase };
  delete env.TEAMBREW_GOOGLE_CLIENT_ID;
  delete env.TEAMBREW_GOOGLE_CLIENT_SECRET;
  if (bundled) {
    env.TEAMBREW_GOOGLE_CLIENT_ID = bundled.id;
    env.TEAMBREW_GOOGLE_CLIENT_SECRET = bundled.secret;
  }
  return env;
}

async function startTeambrew(
  port: number,
  googleBase: string,
  bundled?: { id: string; secret: string },
): Promise<{ child: ChildProcess; secret: string }> {
  const bin = process.env.TEAMBREW_BIN ?? resolve(dirname(fileURLToPath(import.meta.url)), '../../target/debug/teambrew');
  const dataDir = mkdtempSync(join(tmpdir(), 'teambrew-e2e-google-'));
  const secret = randomBytes(32).toString('hex');
  const child = spawn(bin, ['serve', '--desktop', '--data-dir', dataDir, '--port', String(port)], {
    stdio: ['pipe', 'pipe', 'inherit'],
    env: teambrewEnv(googleBase, bundled),
  });
  child.stdin!.write(`${secret}\n`);
  const lines = createInterface({ input: child.stdout! });
  await new Promise<void>((ok, fail) => {
    const timer = setTimeout(() => fail(new Error('teambrew did not get ready')), 15_000);
    lines.on('line', (l) => {
      if (JSON.parse(l).event === 'ready') {
        clearTimeout(timer);
        ok();
      }
    });
  });
  return { child, secret };
}

test('Google Calendar: set up, connect, check now and disconnect', async ({ browser }) => {
  // The slice's own ports: the next two after Playwright's.
  const googlePort = PORT + 1;
  const appPort = PORT + 2;
  const fake = fakeGoogle(googlePort);
  const { child, secret } = await startTeambrew(appPort, `http://127.0.0.1:${googlePort}`);
  const base = `http://127.0.0.1:${appPort}`;
  const context = await browser.newContext({ baseURL: base, extraHTTPHeaders: { 'x-crewline-launch': secret } });
  try {
    const page = await context.newPage();
    await ensureSetup(page);
    const api = apiOf(context.request, base);
    const me = (await api.get('/api/state')).me.id;
    await api.post('/api/projects', { key: 'WEB', name: 'Website' });
    await api.post('/api/projects/WEB/tasks', { title: 'Content audit', planned_start: '2026-12-07', planned_end: '2026-12-11', assignee_id: me });
    await api.post('/api/projects/WEB/tasks', { title: 'Not mine', planned_end: '2026-12-11' });

    await page.goto('/settings/calendar');
    const google = page.getByRole('region', { name: 'Google Calendar' });
    // No client in this build: never a setup wall; an own client is optional, under Advanced.
    await expect(google).toContainText("Google connection isn't available in this build");
    await expect(google.getByRole('link', { name: "Open Google's setup page" })).toBeHidden();
    await google.getByRole('button', { name: 'Show details for Google Calendar' }).click();
    await google.getByText('Advanced').click();
    await google.getByRole('button', { name: 'Use your own Google client' }).click();
    await expect(google.getByRole('link', { name: "Open Google's setup page" })).toHaveAttribute('href', /console\.cloud\.google\.com/);
    await expect(google.getByRole('listitem').filter({ hasText: 'Desktop app' })).toBeHidden();
    await google.getByText('Show me how').click();
    await expect(google.getByRole('listitem').filter({ hasText: 'Desktop app' })).toBeVisible();
    const clientJson = JSON.stringify({ installed: { client_id: 'fake.apps.googleusercontent.com', client_secret: 'GOCSPX-fake' } });
    // Choosing the file saves it: nothing else to press.
    await google.getByLabel("The client's JSON file").setInputFiles({ name: 'client.json', mimeType: 'application/json', buffer: Buffer.from(clientJson) });
    await expect(google).toContainText('This install uses its own Google client: fake.apps.googleusercontent.com (Desktop app)');

    // One button; what goes is under Options, My tasks by default.
    await google.getByText('Options: My tasks').click();
    await expect(google.getByRole('radio', { name: 'My tasks (assigned to me)' })).toBeChecked();
    const [popup] = await Promise.all([
      context.waitForEvent('page'),
      google.getByRole('button', { name: 'Connect Google Calendar' }).click(),
    ]);
    await expect(popup.locator('body')).toContainText('Teambrew is connected to asha@example.com');
    await popup.close();
    await expect(google).toContainText('Connected as');
    await expect(google).toContainText('asha@example.com');
    await expect(google).toContainText('Teambrew: Northwind Studio');

    const cal = [...fake.calendars.values()][0];
    expect(cal.summary).toBe('Teambrew: Northwind Studio');
    expect(cal.description).toContain('crewline-fence: instance=');
    const live = () => [...cal.events.values()].filter((e) => e.status !== 'cancelled');
    expect(live().map((e) => e.summary)).toEqual(['WEB-1 Content audit']);
    expect((live()[0].end as { date: string }).date).toBe('2026-12-12');

    // A change reaches Google on its own, a few seconds later.
    const audit = (await api.get('/api/projects/WEB/tasks')).find((t: { title: string }) => t.title === 'Content audit');
    await api.patch(`/api/tasks/${audit.id}`, { title: 'Content audit, every page' });
    await expect.poll(() => live()[0].summary, { timeout: 15_000 }).toBe('WEB-1 Content audit, every page');

    // Moved a week later in Google: the task's dates follow.
    const twoWay = google.getByRole('checkbox', { name: 'Bring date changes back from Google' });
    await expect(twoWay).toBeChecked();
    Object.assign(live()[0], { start: { date: '2026-12-14' }, end: { date: '2026-12-19' } });
    fake.touch(cal, live()[0].id);
    await google.getByRole('button', { name: 'Check now' }).click();
    await expect(google.getByRole('button', { name: 'Check now' })).toBeEnabled();
    await expect
      .poll(async () => {
        const t = await api.get(`/api/tasks/${audit.id}`);
        return [t.planned_start, t.planned_end];
      })
      .toEqual(['2026-12-14', '2026-12-18']);
    await expect(google).toContainText('Last looked in Google');

    // Turned off: moved in Google, put back by Check now.
    await twoWay.uncheck();
    await expect(twoWay).not.toBeChecked();
    await expect(google).toContainText('Off: Teambrew only sends tasks to Google.');
    (live()[0].start as { date: string }).date = '2026-12-01';
    fake.touch(cal, live()[0].id);
    await google.getByRole('button', { name: 'Check now' }).click();
    await expect(google.getByRole('button', { name: 'Check now' })).toBeEnabled();
    await expect.poll(() => (live()[0].start as { date: string }).date).toBe('2026-12-14');
    expect((await api.get(`/api/tasks/${audit.id}`)).planned_start).toBe('2026-12-14');
    await twoWay.check();
    await expect(twoWay).toBeChecked();

    // Change what goes: all of WEB.
    await google.getByRole('button', { name: 'More actions for Google Calendar' }).click();
    await google.getByRole('menuitem', { name: 'Change what goes' }).click();
    await google.getByRole('radio', { name: 'All tasks in these projects' }).check();
    await google.getByRole('checkbox', { name: 'WEB Website' }).check();
    await google.getByRole('button', { name: 'Save' }).click();
    await expect(google).toContainText('All tasks in WEB');
    await google.getByRole('button', { name: 'Check now' }).click();
    await expect.poll(() => live().length).toBe(2);

    // Disconnect while Google can't be reached: nothing is forgotten, the
    // link stops, and Teambrew finishes once Google answers.
    fake.state.offline = true;
    await google.getByRole('button', { name: 'More actions for Google Calendar' }).click();
    await google.getByRole('menuitem', { name: 'Disconnect' }).click();
    await expect(google.getByRole('heading', { name: 'Disconnect Google Calendar?' })).toBeVisible();
    await google.getByRole('alertdialog').getByRole('button', { name: 'Disconnect' }).click();
    await expect(google).toContainText("Teambrew couldn't reach Google, so it isn't disconnected yet.");
    await google.getByRole('button', { name: 'OK' }).click();
    await expect(google.getByRole('status').filter({ hasText: 'Disconnecting.' })).toBeVisible();
    expect(live()).toHaveLength(2);
    expect([...fake.refresh.values()].filter((revoked) => !revoked)).toHaveLength(1);
    fake.state.offline = false;
    await google.getByRole('button', { name: 'Try again now' }).click();
    await expect(google).toContainText('Google Calendar is disconnected. Removed 2 events Teambrew had added.');
    expect([...fake.refresh.values()].filter((revoked) => !revoked)).toHaveLength(0);
    await expect(google).toContainText('stays in your Google account');
    expect(live()).toHaveLength(0);
    expect(fake.calendars.size).toBe(1);
    await google.getByRole('button', { name: 'OK' }).click();
    await expect(google.getByRole('button', { name: 'Connect Google Calendar' })).toBeVisible();
  } finally {
    await context.close();
    child.stdin!.end();
    await new Promise((r) => child.on('exit', r));
    fake.server.close();
  }
});

test('One-click Google Calendar and Google Drive with the client that comes with Teambrew', async ({ browser }) => {
  const googlePort = PORT + 3;
  const appPort = PORT + 4;
  const fake = fakeGoogle(googlePort);
  const { child, secret } = await startTeambrew(appPort, `http://127.0.0.1:${googlePort}`, {
    id: 'bundled.apps.googleusercontent.com',
    secret: 'GOCSPX-bundled',
  });
  const base = `http://127.0.0.1:${appPort}`;
  const context = await browser.newContext({ baseURL: base, extraHTTPHeaders: { 'x-crewline-launch': secret } });
  const shots = process.env.TEAMBREW_E2E_SHOTS;
  try {
    const page = await context.newPage();
    await ensureSetup(page);
    const api = apiOf(context.request, base);
    const me = (await api.get('/api/state')).me.id;
    await api.post('/api/projects', { key: 'WEB', name: 'Website' });
    const t = await api.post('/api/projects/WEB/tasks', { title: 'Content audit', planned_end: '2026-12-11', assignee_id: me });
    await api.patch(`/api/tasks/${t.id}`, { status: 'done', completed_at: '2026-12-10' });

    await page.goto('/settings/calendar');
    const google = page.getByRole('region', { name: 'Google Calendar' });
    const drive = page.getByRole('region', { name: 'Google Drive' });
    // One button, no Google Cloud steps anywhere.
    await expect(google.getByRole('button', { name: 'Connect Google Calendar' })).toBeVisible();
    await expect(google).toContainText('Uses the Google connection that comes with Teambrew.');
    await expect(page.getByText("Open Google's setup page")).toBeHidden();
    await expect(drive.getByRole('button', { name: 'Connect Google Drive' })).toBeVisible();
    if (shots) await page.screenshot({ path: `${shots}/cards-not-connected.png`, fullPage: true });

    let [popup] = await Promise.all([context.waitForEvent('page'), google.getByRole('button', { name: 'Connect Google Calendar' }).click()]);
    await popup.close();
    await expect(google).toContainText('Connected as');

    // Drive: incremental consent for drive.file on the same Google account.
    [popup] = await Promise.all([context.waitForEvent('page'), drive.getByRole('button', { name: 'Connect Google Drive' }).click()]);
    await popup.close();
    await expect(drive).toContainText('Connected as');
    await expect(drive.getByRole('link', { name: 'Open the Teambrew folder in Drive' })).toBeVisible();
    await expect(drive.getByText('Connected', { exact: true })).toBeVisible();
    const lastScopes = fake.authScopes[fake.authScopes.length - 1].split(' ');
    expect(lastScopes).toContain('https://www.googleapis.com/auth/drive.file');
    expect(lastScopes.filter((s) => s.includes('/auth/drive') && !s.endsWith('drive.file'))).toEqual([]);
    expect([...fake.files.values()].map((f) => f.name).sort()).toEqual(['Backups', 'Reports', 'Teambrew – Northwind Studio']);

    // Backups: on, then one now; encrypted in Drive.
    await drive.getByRole('button', { name: 'Show details for Google Drive' }).click();
    await drive.getByLabel('Also keep backups in Google Drive').click();
    await expect(drive.getByLabel('Also keep backups in Google Drive')).toBeChecked();
    await drive.getByRole('button', { name: 'Back up to Drive now' }).click();
    await expect(drive).toContainText('Last backup in Drive');
    await expect(drive.getByRole('status').filter({ hasText: 'Uploaded teambrew-backup-' })).toBeVisible();
    const backup = [...fake.files.values()].find((f) => f.name.endsWith('.tar.crwl'))!;
    expect(backup.data.subarray(0, 8).toString()).toBe('CRWLBAK1');
    expect(backup.data.includes(Buffer.from('SQLite format 3'))).toBe(false);
    await drive.getByText('Restore from Drive').click();
    await expect(drive.getByRole('list', { name: 'Backups in Google Drive' })).toContainText(backup.name);
    if (shots) await page.screenshot({ path: `${shots}/cards-connected.png`, fullPage: true });

    // Reports: the Done report saved as a page that prints well.
    await page.goto('/reports');
    const save = page.getByRole('button', { name: 'Save page to Google Drive' });
    await save.click();
    await expect(page.getByRole('status').filter({ hasText: 'Saved teambrew-done-' })).toBeVisible();
    const html = [...fake.files.values()].find((f) => f.name.endsWith('.html'))!;
    expect(html.mimeType).toBe('text/html');
    expect(html.data.toString()).not.toContain('<script');
    // What we delivered, saved as a page with its charts.
    await page.getByRole('button', { name: 'Save report to Google Drive' }).click();
    await expect(page.getByRole('status').filter({ hasText: 'Saved teambrew-delivered-' })).toBeVisible();
    const delivered = [...fake.files.values()].find((f) => f.name.startsWith('teambrew-delivered-'))!;
    expect(delivered.mimeType).toBe('text/html');
    expect(delivered.data.toString()).toContain('<svg ');
    expect(delivered.data.toString()).not.toContain('<script');
    await page.getByRole('button', { name: 'Save to Google Drive' }).first().click();
    await expect(page.getByRole('list', { name: 'Saved in Google Drive' })).toContainText(html.name);

    // Trashed in Drive: Refresh marks it.
    html.trashed = true;
    await page.getByRole('button', { name: 'Refresh' }).click();
    await expect(page.getByRole('status').filter({ hasText: 'no longer in Google Drive' })).toBeVisible();
    if (shots) await page.screenshot({ path: `${shots}/reports-saved.png`, fullPage: true });

    // Disconnect Drive: the files stay; Calendar stays connected.
    await page.goto('/settings/calendar');
    await drive.getByRole('button', { name: 'More actions for Google Drive' }).click();
    await drive.getByRole('menuitem', { name: 'Disconnect Google Drive' }).click();
    await drive.getByRole('alertdialog').getByRole('button', { name: 'Disconnect' }).click();
    await expect(drive).toContainText('The files Teambrew saved stay in your Google Drive');
    expect(fake.files.has(backup.id)).toBe(true);
    expect([...fake.refresh.values()].filter((revoked) => !revoked).length).toBeGreaterThan(0);
    await drive.getByRole('button', { name: 'OK' }).click();
    await expect(google).toContainText('Connected as');
  } finally {
    await context.close();
    child.stdin!.end();
    await new Promise((r) => child.on('exit', r));
    fake.server.close();
  }
});
