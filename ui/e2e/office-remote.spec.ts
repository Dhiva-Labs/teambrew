import { chromium, expect, test, type Page } from '@playwright/test';

// The office server across machines (docs/OFFICE-SERVER.md, "Tested"): a
// box someone set up elsewhere with `teambrew init --lan` and `teambrew
// serve`, given here by the setup string it printed. Skipped without one.
//
//   TEAMBREW_OFFICE_SETUP='https://192.168.0.133:47300/setup-server#token=…&ca=…&id=…' \
//     npx playwright test e2e/office-remote.spec.ts --project=chromium
//
// The owner claims it from the desktop app (the desktop core checks the
// pinned CA and the admin key), sets it up in a window that trusts only that
// CA key, invites a teammate, who joins in another such window; an edit by
// each shows up for the other without a reload.

const SETUP = process.env.TEAMBREW_OFFICE_SETUP ?? '';
const PASSWORD = 'correct horse battery';

test.describe.configure({ mode: 'serial' });
test.skip(!SETUP, 'set TEAMBREW_OFFICE_SETUP to a remote box setup string');

function spkiB64(): string {
  const ca = new URLSearchParams(new URL(SETUP).hash.slice(1)).get('ca')!;
  return Buffer.from(ca.replace(/-/g, '+').replace(/_/g, '/'), 'base64').toString('base64');
}

async function openClaim(page: Page) {
  await page.goto('/');
  const first = page.getByRole('button', { name: /I set up an office server/ });
  const join = page.getByRole('navigation', { name: 'Workspace' }).getByRole('group', { name: 'Teams' }).getByRole('button', { name: 'Join a team' });
  await expect(first.or(join)).toBeVisible();
  if (await first.isVisible()) await first.click();
  else {
    await join.click();
    await page.getByRole('button', { name: /I’m setting up this server/ }).click();
  }
  return page.getByRole('form', { name: 'Set up this server' });
}

test('claim a remote office box, invite a teammate, and see each other’s edits', async ({ page }) => {
  test.setTimeout(180_000);
  const origin = new URL(SETUP).origin;
  let teamUrl = '';
  await page.context().route('**/api/moves/teams/*/open', async (route) => {
    const r = await route.fetch({ maxRedirects: 0 });
    teamUrl = r.headers()['location'] ?? '';
    await route.fulfill({ status: 200, body: 'opened in its own window' });
  });
  const form = await openClaim(page);
  await form.getByLabel('Setup string').fill(SETUP);
  await form.getByLabel('Name in your sidebar (optional)').fill('Office');
  const popup = page.waitForEvent('popup');
  await form.getByRole('button', { name: 'Check and set up' }).click();
  await (await popup).waitForLoadState();
  expect(teamUrl.startsWith(`${origin}/setup-server#token=`)).toBe(true);

  const pinned = await chromium.launch({ args: [`--ignore-certificate-errors-spki-list=${spkiB64()}`] });
  try {
    const owner = await (await pinned.newContext({ extraHTTPHeaders: {}, baseURL: origin })).newPage();
    await owner.goto(teamUrl);
    await owner.getByLabel('Your name').fill('Asha Rao');
    await owner.getByLabel('Email').fill('asha@example.com');
    await owner.getByLabel('Password (at least 12 characters)').fill(PASSWORD);
    await owner.getByLabel('Type it again').fill(PASSWORD);
    await owner.getByRole('button', { name: 'Create the owner' }).click();
    await owner.getByLabel('Workspace name').fill('Office team');
    await owner.getByRole('button', { name: 'Continue' }).click();
    await owner.getByRole('button', { name: 'Skip: no email for now' }).click();
    await owner.getByRole('button', { name: 'Finish setup' }).click();
    await expect(owner.getByRole('link', { name: 'Admin' })).toBeVisible();

    // API calls from inside the page, so they go through the pinned connection.
    const call = (p: Page, method: string, path: string, data: unknown) =>
      p.evaluate(async ([m, u, d]) => {
        const r = await fetch(u as string, { method: m as string, headers: { 'content-type': 'application/json' }, body: JSON.stringify(d) });
        return { status: r.status, body: await r.json() };
      }, [method, path, data] as const);
    const post = async (p: Page, path: string, data: unknown) => {
      const r = await call(p, 'POST', path, data);
      expect(r.status, JSON.stringify(r.body)).toBe(200);
      return r.body;
    };
    const project = await post(owner, '/api/projects', { name: 'Office launch', key: 'OFF' });
    const inv = await post(owner, '/api/admin/invites', {
      role: 'member', email: 'ben@example.com', projects: [{ project_id: project.id, role: 'editor' }],
    });
    const link = new URL(inv.link as string);
    expect(link.origin).toBe(origin);

    const member = await (await pinned.newContext({ extraHTTPHeaders: {}, baseURL: origin })).newPage();
    await member.goto(link.toString());
    await member.getByLabel('Your name').fill('Ben Okafor');
    await member.getByLabel('Choose a password (at least 12 characters)').fill(PASSWORD);
    await member.getByLabel('Type it again').fill(PASSWORD);
    await member.getByRole('button', { name: 'Join' }).click();
    await expect(member).toHaveURL(/\/my-work$/);

    await member.goto('/p/OFF');
    await owner.goto('/p/OFF');
    // The owner's edit appears for the teammate, live.
    const task = await post(owner, `/api/projects/${project.id}/tasks`, { title: 'Book the meeting room' });
    await expect(member.getByRole('link', { name: 'Book the meeting room', exact: true })).toBeVisible({ timeout: 15_000 });
    // And the teammate's edit appears for the owner.
    const patch = await call(member, 'PATCH', `/api/tasks/${task.id}`, { title: 'Book room 4B' });
    expect(patch.status, JSON.stringify(patch.body)).toBe(200);
    await expect(owner.getByRole('link', { name: 'Book room 4B', exact: true })).toBeVisible({ timeout: 15_000 });
  } finally {
    await pinned.close();
  }
});
