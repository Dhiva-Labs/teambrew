import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { createHmac } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { expect, test, type Browser, type BrowserContext, type Page } from '@playwright/test';

// The team server's main flows in a browser: setup with the one-time link
// (and resuming after a closed browser), invites, roles refused by the API,
// two-factor sign-in, reset links and disabling. The spec starts its own
// `crewline serve` (server mode) on the next port after the desktop one.

const PORT = Number(process.env.CREWLINE_E2E_PORT ?? 47100) + 1;
const BASE = `http://127.0.0.1:${PORT}`;
const PASSWORD = 'correct horse battery';

const BIN = process.env.CREWLINE_BIN ?? resolve(dirname(fileURLToPath(import.meta.url)), '../../target/debug/crewline');

let child: ChildProcess;
let dataDir: string;

test.use({ baseURL: BASE, extraHTTPHeaders: {} });
test.describe.configure({ mode: 'serial' });

async function startServer() {
  child = spawn(BIN, ['serve', '--data-dir', dataDir, '--public-url', BASE, '--bind', `127.0.0.1:${PORT}`], {
    stdio: ['ignore', 'inherit', 'inherit'],
  });
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${BASE}/healthz`)).ok) return;
    } catch {
      // not yet
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error('the team server did not start');
}

async function stopServer() {
  if (!child || child.exitCode !== null) return;
  const exited = new Promise((r) => child.once('exit', r));
  child.kill('SIGTERM');
  await exited;
}

test.beforeAll(async () => {
  dataDir = mkdtempSync(join(tmpdir(), 'crewline-e2e-server-'));
  await startServer();
});

test.afterAll(async () => {
  await stopServer();
  rmSync(dataDir, { recursive: true, force: true });
});

function base32(s: string): Buffer {
  const A = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
  let bits = 0;
  let v = 0;
  const out: number[] = [];
  for (const c of s.replace(/[\s=]/g, '').toUpperCase()) {
    v = (v << 5) | A.indexOf(c);
    bits += 5;
    if (bits >= 8) {
      out.push((v >>> (bits - 8)) & 255);
      bits -= 8;
    }
  }
  return Buffer.from(out);
}

function totp(secret: string, at = Date.now()): string {
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(Math.floor(at / 1000 / 30)));
  const h = createHmac('sha1', base32(secret)).update(counter).digest();
  const o = h[19] & 15;
  const n = ((h[o] & 127) << 24) | (h[o + 1] << 16) | (h[o + 2] << 8) | h[o + 3];
  return String(n % 1_000_000).padStart(6, '0');
}

const shell = (page: Page) => page.getByRole('navigation', { name: 'Workspace' });

async function signIn(page: Page, email: string, password: string) {
  await page.goto('/signin');
  await page.getByLabel('Email').fill(email);
  await page.getByLabel('Password', { exact: true }).fill(password);
  await page.getByRole('button', { name: 'Sign in' }).click();
}

// State carried between the serial tests.
let owner: BrowserContext;
let memberLink = '';
let member: BrowserContext;

/** A new page, closing the context's others first: each page keeps a live
 * stream open, and a browser allows six connections per origin over plain
 * HTTP/1.1 (behind Caddy, HTTP/2 lifts that). */
async function only(ctx: BrowserContext): Promise<Page> {
  for (const p of ctx.pages()) await p.close();
  return ctx.newPage();
}

async function fresh(browser: Browser): Promise<BrowserContext> {
  return browser.newContext({ baseURL: BASE, extraHTTPHeaders: {} });
}

test('setup: the one-time link creates the owner, and a closed browser resumes at Step 2', async ({ browser }) => {
  owner = await fresh(browser);
  const page = await only(owner);
  // Before setup, the app says what to do.
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Open the setup link' })).toBeVisible();
  // A wrong token is refused.
  await page.goto('/setup-server#token=not-the-right-token-at-all-000000000000');
  await page.getByLabel('Your name').fill('Mallory');
  await page.getByLabel('Email').fill('mallory@example.com');
  await page.getByLabel('Password (at least 12 characters)').fill(PASSWORD);
  await page.getByLabel('Type it again').fill(PASSWORD);
  await page.getByRole('button', { name: 'Create the owner' }).click();
  await expect(page.getByRole('alert')).toContainText('not valid');

  const token = readFileSync(join(dataDir, 'setup-token'), 'utf8').trim();
  await page.goto(`/setup-server#token=${token}`);
  await expect(page.getByRole('heading', { name: 'Who owns this server?' })).toBeVisible();
  await page.getByLabel('Your name').fill('Asha Rao');
  await page.getByLabel('Email').fill('asha@example.com');
  await page.getByLabel('Password (at least 12 characters)').fill(PASSWORD);
  await page.getByLabel('Type it again').fill(PASSWORD);
  await page.getByRole('button', { name: 'Create the owner' }).click();
  await expect(page.getByRole('heading', { name: 'Your workspace' })).toBeVisible();

  // The browser closes; it opens again with its cookies, and setup resumes.
  const state = await owner.storageState();
  await owner.close();
  owner = await browser.newContext({ baseURL: BASE, extraHTTPHeaders: {}, storageState: state });
  const again = await only(owner);
  await again.goto('/setup-server');
  await expect(again.getByRole('heading', { name: 'Your workspace' })).toBeVisible();
  await expect(again.getByRole('list', { name: 'Setup steps' })).toContainText('The workspace');

  await again.getByLabel('Workspace name').fill('Northwind Studio');
  await again.getByRole('button', { name: 'Continue' }).click();
  await expect(again.getByRole('heading', { name: 'Email (optional)' })).toBeVisible();
  await again.getByRole('button', { name: 'Skip: no email for now' }).click();
  await expect(again.getByRole('heading', { name: 'Checks' })).toBeVisible();
  const checks = again.getByRole('list', { name: 'Checks' });
  await expect(checks).toContainText('Address');
  await expect(checks).toContainText('Local disk');
  await expect(again.getByRole('list', { name: 'Checklist' })).toContainText('Invite people');
  await again.getByRole('button', { name: 'Finish setup' }).click();
  await expect(shell(again)).toBeVisible();
  await expect(again.locator('.ws-name')).toHaveText('Northwind Studio');
  await expect(again.getByRole('link', { name: 'Admin' })).toBeVisible();
  // The owner is prompted (not forced) to add two-factor sign-in.
  await expect(again.getByText('Protect this admin account')).toBeVisible();
  // Setup is closed now.
  await again.goto(`/setup-server#token=${token}`);
  await expect(again.getByRole('heading', { name: 'This server is set up' })).toBeVisible();
});

test('the owner invites a teammate, who joins with the link once', async ({ browser }) => {
  const page = await only(owner);
  await page.goto('/admin#invites');
  await expect(page.getByText('Email is not configured')).toBeVisible();
  await page.getByLabel('Email (optional)').fill('ben@example.com');
  await page.getByRole('button', { name: 'Create invite link' }).click();
  const link = page.getByRole('textbox', { name: 'Link' });
  await expect(link).toHaveValue(/\/signin#invite=/);
  memberLink = new URL(await link.inputValue()).pathname + new URL(await link.inputValue()).hash;
  await expect(page.getByRole('table')).toContainText('ben@example.com');

  member = await fresh(browser);
  const m = await only(member);
  await m.goto(memberLink);
  await expect(m.getByRole('heading', { name: 'Join Northwind Studio' })).toBeVisible();
  await expect(m.getByLabel('Email')).toHaveValue('ben@example.com');
  await m.getByLabel('Your name').fill('Ben Okafor');
  await m.getByLabel('Choose a password (at least 12 characters)').fill(PASSWORD);
  await m.getByLabel('Type it again').fill(PASSWORD);
  await m.getByRole('button', { name: 'Join' }).click();
  await expect(shell(m)).toBeVisible();
  // A new teammate lands on My Work (plan, 2.3).
  await expect(m).toHaveURL(/\/my-work$/);
  await expect(m.getByRole('link', { name: 'My account' })).toBeVisible();
  await expect(m.getByRole('link', { name: 'Admin', exact: true })).toHaveCount(0);

  // The link works once.
  const other = await (await fresh(browser)).newPage();
  await other.goto(memberLink);
  await expect(other.getByRole('heading', { name: "This invite doesn't work" })).toBeVisible();
  await expect(other.getByRole('alert')).toContainText('already used');
});

test('a viewer is refused by the API, not just the UI', async () => {
  const o = await only(owner);
  await o.goto('/');
  const post = (path: string, data: unknown) => o.request.post(path, { data, headers: { Origin: BASE } });
  const project = await (await post('/api/projects', { name: 'Website relaunch', key: 'WEB' })).json();
  const task = await (await post(`/api/projects/${project.id}/tasks`, { title: 'Wireframes' })).json();
  const users = await (await o.request.get('/api/admin/users')).json();
  const ben = users.find((u: { email: string }) => u.email === 'ben@example.com');
  const set = await o.request.put(`/api/admin/users/${ben.id}/projects/${project.id}`, { data: { role: 'viewer' }, headers: { Origin: BASE } });
  expect(set.status()).toBe(200);

  const m = await only(member);
  await m.goto('/p/WEB');
  await expect(m.getByRole('link', { name: 'Wireframes', exact: true })).toBeVisible();
  const patch = await m.request.patch(`/api/tasks/${task.id}`, { data: { title: 'Changed by a viewer' }, headers: { Origin: BASE } });
  expect(patch.status()).toBe(403);
  expect((await patch.json()).error).toContain('viewer');
  const create = await m.request.post(`/api/projects/${project.id}/tasks`, { data: { title: 'Nope' }, headers: { Origin: BASE } });
  expect(create.status()).toBe(403);
  // A cross-site form can't ride the cookie: no Origin, refused.
  const csrf = await m.request.post(`/api/projects/${project.id}/tasks`, { data: { title: 'Nope' }, headers: { Origin: 'https://evil.example' } });
  expect(csrf.status()).toBe(403);
});

let recovery: string[] = [];

test('two-factor sign-in with an authenticator code and a recovery code', async ({ browser }) => {
  const page = await only(owner);
  await page.goto('/admin#account');
  await page.getByRole('button', { name: 'Set up two-factor sign-in' }).click();
  const key = (await page.getByLabel('Setup key').innerText()).replace(/\s/g, '');
  await page.getByLabel('The 6-digit code it shows').fill(totp(key));
  await page.getByRole('button', { name: 'Turn on' }).click();
  const codes = page.getByRole('list', { name: 'Recovery codes' });
  await expect(codes.getByRole('listitem')).toHaveCount(10);
  recovery = await codes.getByRole('listitem').allInnerTexts();
  await page.getByRole('button', { name: 'I saved them' }).click();
  await expect(page.getByText('Two-factor sign-in is on')).toBeVisible();

  const fresh2 = await (await fresh(browser)).newPage();
  await signIn(fresh2, 'asha@example.com', PASSWORD);
  await expect(fresh2.getByLabel('Code')).toBeVisible();
  await fresh2.getByLabel('Code').fill('000000');
  await fresh2.getByRole('button', { name: 'Sign in' }).click();
  await expect(fresh2.getByRole('alert')).toContainText("didn't work");
  await fresh2.getByLabel('Code').fill(recovery[0]);
  await fresh2.getByRole('button', { name: 'Sign in' }).click();
  await expect(shell(fresh2)).toBeVisible();
});

test('an admin reset link works once', async ({ browser }) => {
  const page = await only(owner);
  await page.goto('/admin#people');
  const row = page.getByRole('row', { name: /Ben Okafor/ });
  await row.getByRole('button', { name: 'Manage' }).click();
  await page.getByRole('button', { name: 'Create reset link' }).click();
  const link = page.getByRole('textbox', { name: 'Link' });
  await expect(link).toHaveValue(/#reset=/);
  const u = new URL(await link.inputValue());

  const m = await (await fresh(browser)).newPage();
  await m.goto(u.pathname + u.hash);
  await expect(m.getByRole('heading', { name: 'Choose a new password' })).toBeVisible();
  await m.getByLabel('New password (at least 12 characters)').fill('a whole new password');
  await m.getByLabel('Type it again').fill('a whole new password');
  await m.getByRole('button', { name: 'Set password' }).click();
  await expect(m.getByText('Your password is set. Sign in with it.')).toBeVisible();
  await m.getByLabel('Password', { exact: true }).fill('a whole new password');
  await m.getByRole('button', { name: 'Sign in' }).click();
  await expect(shell(m)).toBeVisible();
  // The old sessions ended with the reset.
  const old = await only(member);
  await old.goto('/p/WEB');
  await expect(old.getByRole('button', { name: 'Sign in' })).toBeVisible();
  // Used once: refused again.
  const again = await (await fresh(browser)).newPage();
  await again.goto(u.pathname + u.hash);
  await expect(again.getByRole('heading', { name: "This reset link doesn't work" })).toBeVisible();
  member = m.context();
});

test('a disabled member is out at once, and back when re-enabled', async () => {
  const page = await only(owner);
  page.on('dialog', (d) => d.accept());
  await page.goto('/admin#people');
  const row = page.getByRole('row', { name: /Ben Okafor/ });
  await row.getByRole('button', { name: 'Manage' }).click();
  await page.getByRole('button', { name: 'Disable' }).click();
  await expect(page.getByRole('row', { name: /Ben Okafor/ })).toContainText('Disabled');

  const m = await only(member);
  await m.goto('/p/WEB');
  await expect(m.getByRole('button', { name: 'Sign in' })).toBeVisible();
  await m.getByLabel('Email').fill('ben@example.com');
  await m.getByLabel('Password', { exact: true }).fill('a whole new password');
  await m.getByRole('button', { name: 'Sign in' }).click();
  await expect(m.getByRole('alert')).toContainText('disabled');

  await page.getByRole('button', { name: 'Re-enable' }).click();
  await expect(page.getByRole('row', { name: /Ben Okafor/ })).toContainText('Active');
  await m.getByRole('button', { name: 'Sign in' }).click();
  await expect(shell(m)).toBeVisible();
});

test('sign-in mistakes are explained, and admins see sessions and backups', async ({ browser }) => {
  const p = await (await fresh(browser)).newPage();
  await signIn(p, 'asha@example.com', 'not my password at all');
  await expect(p.getByRole('alert')).toHaveText("That email and password don't match.");

  const page = await only(owner);
  await page.goto('/admin#sessions');
  await expect(page.getByRole('heading', { name: 'Signed-in devices' })).toBeVisible();
  await expect(page.getByRole('table')).toContainText('Asha Rao');
  await page.goto('/admin#backups');
  await expect(page.getByRole('heading', { name: 'Backups' })).toBeVisible();
  await page.getByRole('button', { name: 'Back up now' }).click();
  await expect(page.getByRole('status')).toContainText('Backup written');
  await page.goto('/admin#email');
  await expect(page.getByText('Email is not configured.')).toBeVisible();
});

test('a link clicked on another site (webmail, say) opens the sign-in page', async ({ browser }) => {
  // A page on another site: localhost is a different site from 127.0.0.1,
  // so the click arrives as a cross-site navigation.
  const elsewhere = 'http://localhost:47115/inbox';
  const ctx = await fresh(browser);
  const p = await ctx.newPage();
  await p.route(elsewhere, (r) =>
    r.fulfill({ contentType: 'text/html', body: `<a href="${BASE}/signin">Sign in to Crewline</a>` }));
  await p.goto(elsewhere);
  const res = p.waitForResponse((r) => r.url() === `${BASE}/signin`);
  await p.getByRole('link', { name: 'Sign in to Crewline' }).click();
  expect((await res).status()).toBe(200);
  await expect(p.getByLabel('Password', { exact: true })).toBeVisible();
  await ctx.close();
});

test('a window refuses an older copy of the workspace (a lower epoch)', async () => {
  const page = await only(owner);
  await page.goto('/');
  await expect(shell(page)).toBeVisible();
  const status = await (await page.request.get('/api/server/status')).json();
  // This browser has "seen" a much newer epoch: the server now looks older.
  await page.evaluate(
    ([id, n]) => localStorage.setItem(`crewline.epoch.${id}`, JSON.stringify({ counter: n, nonce: 'seen-elsewhere' })),
    [status.instance_id, status.epoch.counter + 5] as const,
  );
  await page.reload();
  await expect(page.getByRole('alertdialog', { name: 'This is an older copy of the workspace' })).toBeVisible();
  const signin = await (await fresh(owner.browser()!)).newPage();
  await signin.goto('/');
  await signin.evaluate(
    ([id, n]) => localStorage.setItem(`crewline.epoch.${id}`, JSON.stringify({ counter: n, nonce: 'seen-elsewhere' })),
    [status.instance_id, status.epoch.counter + 5] as const,
  );
  await signin.goto('/signin');
  await expect(signin.getByRole('heading', { name: 'This is an older copy of the workspace' })).toBeVisible();
  await expect(signin.getByLabel('Password', { exact: true })).toHaveCount(0);
  await page.evaluate((id) => localStorage.removeItem(`crewline.epoch.${id}`), status.instance_id);
});

test('a restore reloads open windows, warns the admin, and "Sign everyone out now" ends every session', async () => {
  const page = await only(owner);
  page.on('dialog', (d) => d.accept());
  await page.goto('/');
  await expect(shell(page)).toBeVisible();
  const before = await (await page.request.get('/api/server/status')).json();
  // The window remembers the epoch it has seen.
  await expect
    .poll(() => page.evaluate((id) => localStorage.getItem(`crewline.epoch.${id}`), before.instance_id))
    .toContain(before.epoch.nonce);
  const m = await only(member);
  await m.goto('/p/WEB');
  await expect(shell(m)).toBeVisible();
  const backup = await (await page.request.post('/api/admin/backups/run', { headers: { Origin: BASE } })).json();
  expect(backup.path).toContain('crewline-backup-');

  // The admin restores it from the shell, with the server stopped.
  await stopServer();
  execFileSync(BIN, ['restore', backup.path, '--yes', '--data-dir', dataDir], { stdio: 'ignore' });
  await startServer();

  // The open window sees the newer epoch and reloads, instead of going on
  // with history the server may no longer have.
  const reloaded = page.waitForEvent('load');
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await reloaded;
  const after = await (await page.request.get('/api/server/status')).json();
  expect(after.epoch.counter).toBeGreaterThan(before.epoch.counter);
  await expect(page.getByText('This server was restored from a backup taken')).toBeVisible();
  // A teammate's window says that later changes are gone.
  await m.reload();
  await expect(m.getByText('This workspace was restored from a backup taken')).toBeVisible();

  await page.getByRole('link', { name: 'Review' }).click();
  await expect(page.getByRole('heading', { name: 'This server was restored from a backup' })).toBeVisible();
  await page.getByRole('button', { name: 'Sign everyone out now' }).click();
  await expect(page.getByRole('button', { name: 'Sign in' })).toBeVisible();
  // The teammate's session ended too.
  expect((await m.request.get('/api/auth/me')).status()).toBe(401);
});
