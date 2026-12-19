import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { expect, test, type Browser, type BrowserContext, type Page } from '@playwright/test';

// The moves slice: first launch, where the workspace lives, the move to a
// server with its lock, the import, the fork warning, and Join a team.
// These tests start their own desktop programs on fresh data folders (a
// first launch needs one, and a lock must never reach the shared one), on
// the ports after CREWLINE_E2E_PORT.

const BIN = process.env.CREWLINE_BIN ?? resolve(dirname(fileURLToPath(import.meta.url)), '../../target/debug/crewline');
const BASE = Number(process.env.CREWLINE_E2E_PORT ?? 27120);

type Desktop = { url: string; secret: string; dir: string; child: ChildProcess };

async function startDesktop(port: number): Promise<Desktop> {
  const dir = mkdtempSync(join(tmpdir(), 'crewline-moves-'));
  const secret = randomBytes(32).toString('hex');
  const child = spawn(BIN, ['serve', '--desktop', '--data-dir', dir, '--port', String(port)], { stdio: ['pipe', 'pipe', 'inherit'] });
  child.stdin!.write(`${secret}\n`);
  const lines = createInterface({ input: child.stdout! });
  await new Promise<void>((ok, fail) => {
    const timer = setTimeout(() => fail(new Error('crewline did not get ready')), 15_000);
    lines.on('line', (l) => {
      const m = JSON.parse(l);
      if (m.event === 'ready') {
        clearTimeout(timer);
        ok();
      } else if (m.event === 'error') fail(new Error(m.message));
    });
    child.on('exit', (code) => fail(new Error(`crewline exited (${code})`)));
  });
  return { url: `http://127.0.0.1:${port}`, secret, dir, child };
}

async function stop(d: Desktop | undefined) {
  if (!d || d.child.exitCode !== null) return;
  d.child.stdin!.end();
  await new Promise((r) => d.child.on('exit', r));
}

async function open(browser: Browser, d: Desktop, locale?: string): Promise<{ ctx: BrowserContext; page: Page }> {
  const ctx = await browser.newContext({ baseURL: d.url, extraHTTPHeaders: { 'x-crewline-launch': d.secret }, acceptDownloads: true, locale });
  return { ctx, page: await ctx.newPage() };
}

test.describe.configure({ mode: 'serial' });

let desk: Desktop;
let second: Desktop | undefined;
let team: Server;
let ctx: BrowserContext;
let page: Page;
let bundlePath = '';

test.beforeAll(async ({ browser }) => {
  desk = await startDesktop(BASE + 1);
  // Stands in for a team server, for "Join a team".
  team = createServer((_req, res) => {
    res.writeHead(200, { 'content-type': 'text/html' });
    res.end('<!doctype html><title>Acme team</title><h1>Acme team server</h1>');
  });
  await new Promise<void>((r) => team.listen(BASE + 8, '127.0.0.1', r));
  ({ ctx, page } = await open(browser, desk));
});

test.afterAll(async () => {
  await ctx?.close();
  await stop(desk);
  await stop(second);
  await new Promise((r) => team?.close(r));
});

test('first launch asks how you will use Crewline, and starts from the sample', async () => {
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Welcome to Crewline' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'How will you use Crewline?' })).toBeVisible();
  for (const card of ['Just me, on this computer', 'My team, on our network', 'My team, through a server']) {
    await expect(page.getByRole('heading', { level: 2, name: card })).toBeVisible();
  }
  await expect(page.getByRole('button', { name: /Share from this computer/ })).toBeDisabled();

  // "I'll set up a server" starts here, to move later.
  await page.getByRole('button', { name: /I’ll set up a server/ }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Move to a server' })).toBeVisible();
  await expect(page.getByLabel('Your name')).toBeFocused();
  await expect(page.getByRole('form', { name: 'Set up a workspace on this computer' })).toContainText('Working days: Monday to Friday');

  await page.getByLabel('Your name').fill('Asha Rao');
  await page.getByLabel('Workspace name').fill('Northwind Studio');
  await page.getByLabel(/A sample project/).check();
  await page.getByRole('button', { name: 'Create workspace' }).click();

  await expect(page).toHaveURL(/\/p\/WEB$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Website relaunch' })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Wireframes for the home page', exact: true })).toBeVisible();
  const nav = page.getByRole('navigation', { name: 'Workspace' });
  await expect(nav.locator('.kept-on')).toHaveText('Kept on: This computer');
  await expect(nav.getByRole('group', { name: 'Teams' }).getByRole('button', { name: 'Join a team' })).toBeVisible();
});

test('the server UI can be installed: manifest and icons, no service worker', async () => {
  await page.goto('/');
  await expect(page.locator('link[rel="manifest"]')).toHaveAttribute('href', '/manifest.webmanifest');
  const res = await page.request.get('/manifest.webmanifest');
  expect(res.ok()).toBeTruthy();
  const m = await res.json();
  expect(m.name).toBe('Crewline');
  expect(m.display).toBe('standalone');
  for (const icon of m.icons) {
    const r = await page.request.get(icon.src);
    expect(r.headers()['content-type']).toBe('image/png');
  }
  expect(m.icons.map((i: { sizes: string }) => i.sizes)).toEqual(['192x192', '512x512']);
  expect(await page.evaluate(async () => (await navigator.serviceWorker?.getRegistrations())?.length ?? 0)).toBe(0);
});

test('a picked file larger than the usual request limit is checked, not cut off', async () => {
  const res = await page.request.post('/api/moves/upload?name=big.tar', {
    headers: { Origin: desk.url, 'Content-Type': 'application/octet-stream' },
    data: Buffer.alloc(2 * 1024 * 1024, 7),
  });
  expect(res.status()).toBe(409);
  expect((await res.json()).error).toContain('not a Crewline workspace file');
});

test('Join a team keeps the team under Teams and opens it on its own address', async () => {
  await page.goto('/p/WEB');
  const nav = page.getByRole('navigation', { name: 'Workspace' });
  await nav.getByRole('button', { name: 'Join a team' }).click();
  const dialog = page.getByRole('dialog', { name: 'Join a team' });
  await dialog.getByLabel('Invite link or address').fill('http://plan.example.com');
  await dialog.getByRole('button', { name: 'Join and open' }).click();
  await expect(dialog.getByRole('alert')).toContainText('only over https://');

  await dialog.getByLabel('Invite link or address').fill(`http://127.0.0.1:${BASE + 8}/invite#token=abc`);
  await dialog.getByLabel(/Name in your sidebar/).fill('Acme team');
  const popup = page.waitForEvent('popup');
  await dialog.getByRole('button', { name: 'Join and open' }).click();
  const teamPage = await popup;
  await expect(teamPage.getByRole('heading', { name: 'Acme team server' })).toBeVisible();
  expect(teamPage.url()).toBe(`http://127.0.0.1:${BASE + 8}/invite#token=abc`);
  await teamPage.close();

  const teams = nav.getByRole('group', { name: 'Teams' });
  await expect(teams.getByRole('button', { name: /Acme team/ })).toContainText(`Kept on: 127.0.0.1:${BASE + 8}`);
  // The invite link is used once; the next open goes to the team's address.
  const again = page.waitForEvent('popup');
  await teams.getByRole('button', { name: /Acme team/ }).click();
  const p2 = await again;
  await expect(p2.getByRole('heading', { name: 'Acme team server' })).toBeVisible();
  expect(p2.url()).toBe(`http://127.0.0.1:${BASE + 8}/`);
  await p2.close();
});

test('a bad server address refuses the move before any email is saved', async () => {
  type Needs = { id: string; name: string };
  const before = (await (await page.request.get('/api/moves/status')).json()).people_without_email as Needs[];
  const ravi = before.find((p) => p.name === 'Ravi Kumar')!;
  const res = await page.request.post('/api/moves/export', {
    headers: { Origin: desk.url },
    data: { moved_to: 'http://plan.example.com', people: [{ id: ravi.id, email: 'ravi@northwind.example' }] },
  });
  expect(res.ok()).toBeFalsy();
  expect((await res.json()).error).toContain('https://');
  const after = await (await page.request.get('/api/moves/status')).json();
  expect(after.locked).toBe(false);
  expect((after.people_without_email as Needs[]).map((p) => p.name)).toContain('Ravi Kumar');
});

test('Move to a server: the conditions, missing emails, the file, and the lock', async () => {
  await page.goto('/settings');
  await page.getByRole('link', { name: 'Change…' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Where this workspace lives' })).toBeVisible();
  await page.getByRole('button', { name: 'Change…' }).click();
  const chooser = page.getByRole('region', { name: 'Change where this workspace lives' });
  await expect(chooser.getByRole('region', { name: 'Share on my network' })).toContainText('hosts the team while Crewline is open');
  await expect(chooser.getByRole('region', { name: 'Replace with a backup or a new workspace' })).toContainText('backup archive');
  await chooser.getByRole('button', { name: 'Move to a server…' }).click();

  const move = page.getByRole('form', { name: 'Move to a server' });
  const write = move.getByRole('button', { name: 'Write the file and lock this copy' });
  await expect(write).toBeDisabled();
  await move.getByLabel(/runs Crewline .* or newer/).check();
  await move.getByLabel(/has no workspace yet/).check();
  await expect(write).toBeEnabled();
  for (const name of ['Mei Chen', 'Ravi Kumar', 'Tomás Ortiz']) await expect(move.getByLabel(`Email for ${name}`)).toBeVisible();
  await move.getByLabel('Email for Mei Chen').fill('mei@northwind.example');
  await move.getByLabel(/The server’s address/).fill('plan.example.com');
  await write.click();

  const ready = page.getByRole('region', { name: 'The workspace file is ready' });
  await expect(ready).toContainText('crewline-move-');
  // "Save a copy…" downloads the file. Chromium's download manager does not
  // send the test's stand-in for the launch secret, so fetch the same link.
  const link = ready.getByRole('link', { name: 'Save a copy…' });
  const name = await link.getAttribute('download');
  expect(name).toMatch(/^crewline-move-.*\.tar$/);
  const res = await page.request.get((await link.getAttribute('href'))!);
  expect(res.ok()).toBeTruthy();
  expect(res.headers()['content-disposition']).toBe(`attachment; filename="${name}"`);
  bundlePath = join(mkdtempSync(join(tmpdir(), 'crewline-bundle-')), name!);
  writeFileSync(bundlePath, await res.body());

  // Locked: the banner, the sidebar, the status bar, and every edit refused.
  const banner = page.getByRole('status', { name: 'Moved to a server' });
  await expect(banner).toContainText('plan.example.com');
  await expect(banner.getByRole('button', { name: 'Open the team at plan.example.com' })).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Workspace' }).locator('.kept-on')).toHaveText('Moved to: plan.example.com');
  await expect(page.locator('.statusbar')).toContainText('Kept on: plan.example.com');
  await expect(page.getByRole('region', { name: 'Kept on' }).getByRole('definition').first()).toContainText('read-only');
  await page.goto('/t/WEB-1');
  const title = page.getByLabel('Title', { exact: true });
  await title.fill('An edit after the move');
  await title.press('Enter');
  await expect(page.getByRole('alert')).toContainText('This workspace moved to https://plan.example.com. It is read-only on this computer.');
});

test('the file imports into a fresh server once, every event in its log marked imported', async () => {
  expect(bundlePath).not.toBe('');
  const server = mkdtempSync(join(tmpdir(), 'crewline-server-'));
  const out = execFileSync(BIN, ['import', bundlePath, '--data-dir', server], { encoding: 'utf8' });
  expect(out).toContain('Imported "Northwind Studio": 4 people, 1 project, 12 tasks');
  expect(out).toContain('Asha Rao is the owner');
  let refused = '';
  try {
    execFileSync(BIN, ['import', bundlePath, '--data-dir', server], { encoding: 'utf8', stdio: 'pipe' });
  } catch (e) {
    refused = String((e as { stderr?: string }).stderr);
  }
  expect(refused).toContain('already has a workspace');
  const { DatabaseSync } = await import('node:sqlite');
  const db = new DatabaseSync(join(server, 'crewline.db'), { readOnly: true });
  const row = db.prepare("SELECT count(*) AS n, count(imported_at) AS marked, count(DISTINCT import_batch_id) AS batches FROM activity_event WHERE action <> 'imported'").get() as { n: number; marked: number; batches: number };
  expect(row.marked).toBe(row.n);
  expect(row.batches).toBe(1);
  const mei = db.prepare("SELECT email FROM user WHERE name = 'Mei Chen'").get() as { email: string };
  expect(mei.email).toBe('mei@northwind.example');
  const mode = db.prepare('SELECT mode, lock FROM instance').get() as { mode: string; lock: string | null };
  expect(mode).toEqual({ mode: 'server', lock: null });
  db.close();
});

test('Unlock and keep editing here, after the fork warning', async () => {
  await page.goto('/where');
  await page.getByRole('button', { name: 'Change…' }).click();
  await expect(page.getByRole('region', { name: 'Move to a server' })).toHaveCount(0);
  await page.getByRole('button', { name: 'Unlock and keep editing here…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Unlock and keep editing here?' });
  await expect(dialog.getByRole('alert')).toContainText('This copy becomes a separate fork. Its changes never reach plan.example.com');
  await dialog.getByRole('button', { name: 'Unlock and keep editing here' }).click();
  await expect(page.getByRole('status', { name: 'Moved to a server' })).toHaveCount(0);
  await expect(page.locator('.statusbar')).toContainText('Kept on: This computer');
  await page.goto('/t/WEB-1');
  const title = page.getByLabel('Title', { exact: true });
  await title.fill('Edited on this computer');
  await title.press('Enter');
  await expect(page.getByLabel(/^History of /).locator('.change', { hasText: 'Title' }).first()).toContainText('Edited on this computer');
});

test('opening a moved file shows the fork warning, and replaces after confirming', async () => {
  await page.goto('/where');
  await page.getByRole('button', { name: 'Change…' }).click();
  await page.getByRole('button', { name: 'Replace…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Replace with a backup or a new workspace' });
  await dialog.getByRole('button', { name: /Written by Move to a server/ }).first().click();
  await expect(dialog.getByRole('alert')).toContainText(
    'This workspace was moved to plan.example.com. Opening it here makes a separate copy. Its changes never reach plan.example.com.',
  );
  const go = dialog.getByRole('button', { name: 'Open it' });
  await expect(go).toBeDisabled();
  await dialog.getByLabel('Open it here as a separate copy').check();
  await expect(go).toBeDisabled();
  await dialog.getByLabel(/Keep the workspace on this computer as a backup archive/).check();
  await go.click();
  await expect(dialog).toBeHidden();
  await expect(page.getByRole('navigation', { name: 'Workspace' }).locator('.kept-on')).toHaveText('Kept on: This computer');
  // The file from before the edit came back, unlocked; the replaced one is a backup.
  await page.goto('/t/WEB-1');
  await expect(page.getByLabel('Title', { exact: true })).toHaveValue('Kick-off with the client');
  await page.goto('/where');
  await page.getByRole('button', { name: 'Change…' }).click();
  await page.getByRole('button', { name: 'Replace…' }).click();
  await expect(page.getByRole('dialog').getByRole('button', { name: /Workspace kept when it was replaced/ })).toBeVisible();
  await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();
});

test('a new computer opens the exported file from first launch', async ({ browser }) => {
  second = await startDesktop(BASE + 2);
  // A computer whose region works Sunday to Thursday.
  const { ctx: c2, page: p } = await open(browser, second, 'ar-SA');
  await p.goto('/');
  await expect(p.getByRole('form', { name: 'Set up a workspace on this computer' })).toContainText('Working days: Sunday to Thursday');
  await p.getByRole('button', { name: 'Open a backup or exported workspace' }).click();
  const dialog = p.getByRole('dialog', { name: 'Open a backup or exported workspace' });
  await expect(dialog).toContainText('No backups or exported files yet.');
  await dialog.getByLabel('Workspace file').setInputFiles(bundlePath);
  await expect(dialog.getByRole('status')).toContainText('Northwind Studio');
  await expect(dialog.getByRole('alert')).toContainText('Opening it here makes a separate copy');
  await dialog.getByLabel('Open it here as a separate copy').check();
  await dialog.getByRole('button', { name: 'Open it' }).click();
  await expect(p.getByRole('navigation', { name: 'Workspace' })).toBeVisible();
  await expect(p.locator('.ws-name')).toHaveText('Northwind Studio');
  await expect(p.getByRole('status', { name: 'Moved to a server' })).toHaveCount(0);
  await c2.close();
});
