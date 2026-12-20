import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { networkInterfaces, tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, expect, test } from '@playwright/test';

// The office LAN box (docs/OFFICE-SERVER.md), claimed from the desktop app:
// `crewline init --lan` prints a setup string; the owner pastes it into
// Join a team, "I'm setting up this server"; the desktop core checks the
// box against the pinned CA and the admin key; the team's window (here a
// separate Chromium that trusts only that CA key, as Electron's pinned
// partition does) runs the server's setup and lands with Admin. A second
// claim with the used key is refused in words.
//
// A LAN box binds only private addresses, so the spec needs one on this
// machine; without one it is skipped.

const BIN = process.env.CREWLINE_BIN ?? resolve(dirname(fileURLToPath(import.meta.url)), '../../target/debug/crewline');
const PASSWORD = 'correct horse battery';
const BOX_PORT = Number(process.env.CREWLINE_E2E_PORT ?? 27100) + 7;

function privateIp(): string | null {
  for (const list of Object.values(networkInterfaces())) {
    for (const a of list ?? []) {
      if (a.family !== 'IPv4' || a.internal) continue;
      if (/^(10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/.test(a.address)) return a.address;
    }
  }
  return null;
}

const IP = privateIp();
let dataDir: string;
let box: ChildProcess;
let setup = '';
let fingerprint = '';

test.describe.configure({ mode: 'serial' });
test.skip(!IP, 'no private IPv4 address on this machine');

/** Opens "I'm setting up this server": from first launch, or the sidebar. */
async function openClaim(page: import('@playwright/test').Page) {
  await page.goto('/');
  const first = page.getByRole('button', { name: /I set up an office server/ });
  const join = page.getByRole('navigation', { name: 'Workspace' }).getByRole('group', { name: 'Teams' }).getByRole('button', { name: 'Join a team' });
  await expect(first.or(join)).toBeVisible();
  if (await first.isVisible()) {
    await first.click();
  } else {
    await join.click();
    await page.getByRole('button', { name: /I’m setting up this server/ }).click();
  }
  return page.getByRole('form', { name: 'Set up this server' });
}

test.beforeAll(async () => {
  dataDir = mkdtempSync(join(tmpdir(), 'crewline-e2e-office-'));
  const out = execFileSync(BIN, ['init', '--lan', '--ip', IP!, '--port', String(BOX_PORT), '--data-dir', dataDir], {
    encoding: 'utf8',
  });
  setup = out.split('\n').map((l) => l.trim()).find((l) => l.includes('/setup-server#token=')) ?? '';
  fingerprint = /Team CA fingerprint: (\S+)/.exec(out)?.[1] ?? '';
  expect(setup).toContain(`https://${IP}:${BOX_PORT}/setup-server#token=`);
  box = spawn(BIN, ['serve', '--data-dir', dataDir], { stdio: ['ignore', 'inherit', 'inherit'] });
  for (let i = 0; i < 100; i++) {
    try {
      execFileSync('curl', ['-sk', '--max-time', '1', `https://${IP}:${BOX_PORT}/healthz`]);
      return;
    } catch {
      await new Promise((r) => setTimeout(r, 100));
    }
  }
  throw new Error('the LAN box did not start');
});

test.afterAll(async () => {
  if (box && box.exitCode === null) {
    const exited = new Promise((r) => box.once('exit', r));
    box.kill('SIGTERM');
    await exited;
  }
  rmSync(dataDir, { recursive: true, force: true });
});

/** The CA pin from the setup string, as Chromium's SPKI list wants it. */
function spkiB64(): string {
  const ca = new URLSearchParams(new URL(setup).hash.slice(1)).get('ca')!;
  return Buffer.from(ca.replace(/-/g, '+').replace(/_/g, '/'), 'base64').toString('base64');
}

test('the owner claims the office box with the admin key and lands in Admin', async ({ page }) => {
  // The team window's address, caught where the desktop shell would take it.
  let teamUrl = '';
  await page.context().route('**/api/moves/teams/*/open', async (route) => {
    const r = await route.fetch({ maxRedirects: 0 });
    teamUrl = r.headers()['location'] ?? '';
    await route.fulfill({ status: 200, body: 'opened in its own window' });
  });
  const form = await openClaim(page);

  // A wrong key is refused before any window opens.
  const wrong = setup.replace(/token=[^&]+/, 'token=not-the-right-admin-key-0000000000000');
  await form.getByLabel('Setup string').fill(wrong);
  await form.getByRole('button', { name: 'Check and set up' }).click();
  await expect(form.getByRole('alert')).toContainText('That admin key is not right');

  // A wrong fingerprint, typed apart, is refused too.
  await form.getByRole('button', { name: 'Enter the address, fingerprint and key apart' }).click();
  await form.getByLabel('Server address').fill(`${IP}:${BOX_PORT}`);
  await form.getByLabel('Team CA fingerprint').fill('AAAA-BBBB-CCCC-DDDD');
  await form.getByLabel('Admin key').fill('whatever-key-it-is-000000000000');
  await form.getByRole('button', { name: 'Check and set up' }).click();
  await expect(form.getByRole('alert')).toContainText('Fingerprint mismatch');
  expect(fingerprint).toMatch(/^[A-Z0-9]{4}(-[A-Z0-9]{4}){3}$/);

  // The real setup string.
  await form.getByRole('button', { name: 'Paste the setup string instead' }).click();
  await form.getByLabel('Setup string').fill(setup);
  await form.getByLabel('Name in your sidebar (optional)').fill('Office');
  const popup = page.waitForEvent('popup');
  await form.getByRole('button', { name: 'Check and set up' }).click();
  await (await popup).waitForLoadState();
  expect(teamUrl).toMatch(new RegExp(`^https://${IP!.replace(/\./g, '\\.')}:${BOX_PORT}/setup-server#token=`));
  const teams = await (await page.request.get('/api/moves/teams')).json();
  expect(JSON.stringify(teams)).toContain('Office');

  // The team's own window: a browser that trusts only this team's CA key.
  const pinned = await chromium.launch({ args: [`--ignore-certificate-errors-spki-list=${spkiB64()}`] });
  try {
    const team = await (await pinned.newContext({ extraHTTPHeaders: {}, baseURL: undefined })).newPage();
    await team.goto(teamUrl);
    await expect(team.getByRole('heading', { name: 'Who owns this server?' })).toBeVisible();
    await team.getByLabel('Your name').fill('Asha Rao');
    await team.getByLabel('Email').fill('asha@example.com');
    await team.getByLabel('Password (at least 12 characters)').fill(PASSWORD);
    await team.getByLabel('Type it again').fill(PASSWORD);
    await team.getByRole('button', { name: 'Create the owner' }).click();
    await expect(team.getByRole('heading', { name: 'Your workspace' })).toBeVisible();
    await team.getByLabel('Workspace name').fill('Office team');
    await team.getByRole('button', { name: 'Continue' }).click();
    await team.getByRole('button', { name: 'Skip: no email for now' }).click();
    await team.getByRole('button', { name: 'Finish setup' }).click();
    await expect(team.locator('.ws-name')).toHaveText('Office team');
    await expect(team.getByRole('link', { name: 'Admin' })).toBeVisible();

    // Keys and ownership, in the same window.
    await team.goto(new URL('/admin#keys', teamUrl).toString());
    const keys = team.getByRole('region', { name: 'Keys' }).or(team.locator('section[aria-labelledby="h-keys"]'));
    await expect(keys).toContainText(fingerprint);
    await expect(keys).toContainText('X25519MLKEM768');
    await keys.getByRole('button', { name: 'Make a new admin key…' }).click();
    await keys.getByLabel('Your password').fill('not my password at all');
    await keys.getByRole('button', { name: 'Make the new admin key' }).click();
    await expect(keys.getByRole('alert')).toContainText('current password');
    await keys.getByLabel('Your password').fill(PASSWORD);
    await keys.getByRole('button', { name: 'Make the new admin key' }).click();
    await expect(keys.getByRole('status')).toContainText('Your new admin key');
    await expect(keys).toContainText('One is waiting');
  } finally {
    await pinned.close();
  }
});

test('the used admin key is refused in words', async ({ page }) => {
  const form = await openClaim(page);
  await form.getByLabel('Setup string').fill(setup);
  await form.getByRole('button', { name: 'Check and set up' }).click();
  await expect(form.getByRole('alert')).toContainText('already used');
});
