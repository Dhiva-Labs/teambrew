import { spawn, type ChildProcess } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { expect, test, type APIRequestContext, type Page } from '@playwright/test';

// Team roles (docs/dev/PLAN-reports-roles.md): job title, team and manager
// in People, the Members tab, a task's reviewer and Blocked flag, My team
// with the follow-ups panel and a Nudge, the team calendar's drop to assign,
// and, on a team server, an editor's refused reassignment with "Ask the
// lead" and the lead's one-click approval.

const SHOTS = process.env.TEAMBREW_SHOTS ?? '';
async function shot(page: Page, name: string) {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  await page.screenshot({ path: join(SHOTS, `${name}.png`), fullPage: true });
}

function day(offset: number): string {
  const d = new Date();
  d.setDate(d.getDate() + offset);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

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

async function json<T>(r: Promise<{ ok(): boolean; json(): Promise<unknown>; text(): Promise<string> }>): Promise<T> {
  const res = await r;
  if (!res.ok()) throw new Error(await res.text());
  return (await res.json()) as T;
}

type Id = { id: string; key?: string };

test.describe('on this computer', () => {
  test.describe.configure({ mode: 'serial' });
  const K = `R${Date.now().toString(36).slice(-3).toUpperCase()}`;
  let mei: Id;
  let ravi: Id;
  let project: Id;
  let late: Id & { key: string };
  let blocked: Id & { key: string };
  let loose: Id & { key: string };

  test('seed', async ({ page }) => {
    await ensureSetup(page);
    const origin = new URL(page.url()).origin;
    const h = { headers: { Origin: origin } };
    const r = {
      post: (p: string, o: { data: unknown }) => page.request.post(p, { ...o, ...h }),
      patch: (p: string, o: { data: unknown }) => page.request.patch(p, { ...o, ...h }),
    };
    mei = await json<Id>(r.post('/api/people', { data: { name: `Mei Chen ${K}`, job_title: 'Engineering manager', team: 'Web' } }));
    ravi = await json<Id>(r.post('/api/people', { data: { name: `Ravi Kumar ${K}`, team: 'Web', manager_id: mei.id } }));
    project = await json<Id>(r.post('/api/projects', { data: { name: `Website ${K}`, key: K } }));
    late = await json(r.post(`/api/projects/${project.id}/tasks`, {
      data: { title: 'Content audit', assignee_id: ravi.id, planned_start: day(-9), planned_end: day(-4), deadline: day(-3), estimate_hours: 12 },
    }));
    blocked = await json(r.post(`/api/projects/${project.id}/tasks`, {
      data: { title: 'Hero copy', assignee_id: mei.id, planned_start: day(0), planned_end: day(2), estimate_hours: 30 },
    }));
    await json(r.patch(`/api/tasks/${blocked.id}`, { data: { blocked_reason: 'Waiting on the client brief' } }));
    loose = await json(r.post(`/api/projects/${project.id}/tasks`, {
      data: { title: 'Sitemap', planned_start: day(1), planned_end: day(1), deadline: day(3) },
    }));
    await json(r.post(`/api/projects/${project.id}/tasks`, {
      data: { title: 'Launch', assignee_id: mei.id, milestone: true, planned_start: day(6), planned_end: day(6), deadline: day(6) },
    }));
  });

  test('People: job title, team and manager', async ({ page }) => {
    await page.goto('/people');
    await expect(page.getByRole('heading', { level: 1, name: 'People' })).toBeVisible();
    const row = page.getByRole('list', { name: 'People' }).getByRole('listitem').filter({ hasText: `Ravi Kumar ${K}` });
    await expect(row).toContainText(`Reports to Mei Chen ${K}`);
    await row.getByRole('button', { name: `Edit Ravi Kumar ${K}` }).click();
    const form = page.getByRole('form', { name: `Edit Ravi Kumar ${K}` });
    await form.getByLabel('Job title').fill('Developer');
    await form.getByRole('button', { name: 'Save' }).click();
    await expect(row.getByText('Developer', { exact: true })).toBeVisible();
    // The permissions table, with its defaults.
    const perms = page.getByRole('region', { name: 'Who may do what' });
    await expect(perms.getByRole('checkbox', { name: "Project leads may: Assign or reassign someone else's task" })).toBeChecked();
    await expect(perms.getByRole('checkbox', { name: "Editors may: Assign or reassign someone else's task" })).not.toBeChecked();
    await page.getByRole('combobox', { name: 'Show one team' }).selectOption('Web');
    await expect(page.getByRole('list', { name: 'People' }).getByRole('listitem')).toHaveCount(2);
    await page.getByRole('combobox', { name: 'Show one team' }).selectOption('');
    await shot(page, 'people');
  });

  test('Members tab: add an editor, and the lead shows in the header', async ({ page }) => {
    await page.goto(`/p/${K}/settings`);
    const members = page.getByRole('region', { name: 'Members' });
    await expect(members.getByRole('list', { name: `Members of Website ${K}` })).toContainText('Asha Rao');
    await members.getByLabel('Add a person').selectOption({ label: `Ravi Kumar ${K} (Developer)` });
    await members.getByLabel('Their role').selectOption('editor');
    await members.getByRole('button', { name: 'Add member' }).click();
    await expect(members.getByLabel(`Role of Ravi Kumar ${K}`)).toHaveValue('editor');
    await members.getByLabel(`Role of Ravi Kumar ${K}`).selectOption('viewer');
    await expect(members.getByLabel(`Role of Ravi Kumar ${K}`)).toHaveValue('viewer');
    await expect(page.getByText('Lead: Asha Rao')).toBeVisible();
    await members.scrollIntoViewIfNeeded();
    if (SHOTS) await members.screenshot({ path: join(SHOTS, 'members.png') });
    await members.getByLabel(`Role of Ravi Kumar ${K}`).selectOption('editor');
  });

  test('a task: reviewer, ready for review, blocked', async ({ page }) => {
    await page.goto(`/t/${loose.key}`);
    await page.getByLabel('Reviewer').selectOption({ label: `Mei Chen ${K} · Engineering manager` });
    const block = page.locator('.responsibility');
    await page.getByRole('button', { name: 'Ready for review' }).click();
    await expect(block.getByText('Ready for review', { exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Approve' }).click();
    await expect(block.getByText('Approved', { exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Flag as blocked' }).click();
    await page.getByLabel('What is it waiting on?').fill('Waiting on the logo files');
    await page.getByRole('button', { name: 'Mark blocked' }).click();
    await expect(block.getByText('Waiting on the logo files')).toBeVisible();
    await page.getByRole('button', { name: 'Unblock' }).click();
    await expect(page.getByRole('button', { name: 'Flag as blocked' })).toBeVisible();
  });

  test('My team: follow-ups, blocked first, and a nudge', async ({ page }) => {
    await page.goto('/my-team');
    await expect(page.getByRole('heading', { level: 1, name: 'My team' })).toBeVisible();
    const follow = page.getByRole('region', { name: /Due soon and overdue/ });
    const rows = follow.getByRole('row');
    await expect(rows.nth(1)).toContainText('Hero copy');
    await expect(rows.nth(1)).toContainText('Waiting on the client brief');
    const lateRow = rows.filter({ hasText: 'Content audit' });
    await expect(lateRow).toContainText('3 days late');
    await lateRow.getByRole('button', { name: `Nudge Ravi Kumar ${K} about ${late.key}` }).click();
    await expect(lateRow.getByRole('button', { name: /Nudge/ })).toHaveText('Nudged');
    const card = page.getByRole('list', { name: 'Your team' }).getByRole('listitem').filter({ hasText: `Ravi Kumar ${K}` });
    await expect(card).toContainText('Overdue');
    await shot(page, 'my-team');
    await follow.scrollIntoViewIfNeeded();
    if (SHOTS) await follow.screenshot({ path: join(SHOTS, 'follow-ups.png') });
    // The nudge is logged.
    const log = await json<{ entity_type: string; entity_id: string }[]>(page.request.get(`/api/events?project=${project.id}`));
    expect(log.some((e) => e.entity_type === 'follow_up')).toBe(true);
  });

  test('team calendar: colour by person, drop to assign, a person\'s week', async ({ page }) => {
    // Specs running beside this one add unassigned tasks, which lengthen
    // the Not assigned list: keep the drag's source and target on screen.
    await page.setViewportSize({ width: 1440, height: 2400 });
    await page.goto('/my-team');
    // My team's tip (shown once) pushes the page down; put it away so the
    // drag's source and target fit on the screen together.
    const tip = page.getByRole('note', { name: 'Tip' });
    if (await tip.isVisible()) await tip.getByRole('button', { name: 'Got it' }).click();
    await page.getByRole('tab', { name: 'Team calendar' }).click();
    const cal = page.getByRole('grid', { name: 'Team calendar' });
    await expect(cal.getByRole('link', { name: /Hero copy/ }).first()).toBeVisible();
    const target = page.getByRole('listitem', { name: `Mei Chen ${K}: drop a task here to assign it` });
    const chip = page.getByRole('list').filter({ has: page.getByRole('combobox', { name: `Assign ${loose.key} to` }) })
      .getByRole('link', { name: new RegExp(loose.key) });
    // Other specs running beside this one change the workspace, and the live
    // update can redraw the calendar mid-drag: drag again until it lands.
    await expect(async () => {
      await chip.dragTo(target);
      expect((await json<{ assignee_id: string }>(page.request.get(`/api/tasks/${loose.id}`))).assignee_id).toBe(mei.id);
    }).toPass({ timeout: 15_000 });
    await page.getByRole('combobox', { name: "One person's tasks and week" }).selectOption({ label: `Mei Chen ${K}` });
    await expect(page.getByRole('heading', { name: new RegExp(`Mei Chen ${K}'s week`) })).toBeVisible();
    await shot(page, 'team-calendar');
    // Keyboard: Alt+Right moves a task a day.
    const before = (await json<{ planned_start: string }>(page.request.get(`/api/tasks/${loose.id}`))).planned_start;
    await cal.getByRole('link', { name: new RegExp(loose.key) }).first().focus();
    await page.keyboard.press('Alt+ArrowRight');
    await expect.poll(async () => (await json<{ planned_start: string }>(page.request.get(`/api/tasks/${loose.id}`))).planned_start)
      .not.toBe(before);
  });

  test('dark theme screenshots', async ({ page }) => {
    test.skip(!SHOTS, 'screenshots only');
    await page.emulateMedia({ colorScheme: 'dark' });
    await page.goto('/my-team');
    await page.evaluate(() => document.documentElement.setAttribute('data-theme', 'dark'));
    await expect(page.getByRole('heading', { level: 1, name: 'My team' })).toBeVisible();
    await shot(page, 'my-team-dark');
    await page.getByRole('tab', { name: 'Team calendar' }).click();
    await expect(page.getByRole('grid', { name: 'Team calendar' })).toBeVisible();
    await shot(page, 'team-calendar-dark');
  });
});

// ---- On a team server: an editor's refused reassignment, and the lead's
// one-click approval from the notification.

const PORT = Number(process.env.TEAMBREW_E2E_PORT ?? 27140) + 2;
const BASE = `http://127.0.0.1:${PORT}`;
const PASSWORD = 'correct horse battery';
const BIN = process.env.TEAMBREW_BIN ?? resolve(dirname(fileURLToPath(import.meta.url)), '../../target/debug/teambrew');

test.describe('on a team server', () => {
  test.describe.configure({ mode: 'serial' });
  test.use({ baseURL: BASE, extraHTTPHeaders: {} });
  let child: ChildProcess;
  let dataDir: string;

  test.beforeAll(async () => {
    dataDir = mkdtempSync(join(tmpdir(), 'teambrew-e2e-roles-'));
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
  });

  test.afterAll(async () => {
    if (child && child.exitCode === null) {
      const exited = new Promise((r) => child.once('exit', r));
      child.kill('SIGTERM');
      await exited;
    }
    rmSync(dataDir, { recursive: true, force: true });
  });

  const H = { Origin: BASE };
  const post = (r: APIRequestContext, path: string, data: unknown) => json<Record<string, unknown>>(r.post(path, { data, headers: H }));

  async function signIn(page: Page, email: string) {
    await page.goto('/signin');
    await page.getByLabel('Email').fill(email);
    await page.getByLabel('Password', { exact: true }).fill(PASSWORD);
    await page.getByRole('button', { name: 'Sign in' }).click();
    await expect(page.getByRole('navigation', { name: 'Workspace' })).toBeVisible();
  }

  test('an editor is refused a reassignment, asks the lead, and the lead approves', async ({ browser, playwright }) => {
    const api = await playwright.request.newContext({ baseURL: BASE });
    const token = readFileSync(join(dataDir, 'setup-token'), 'utf8').trim();
    await post(api, '/api/server/setup/owner', { token, name: 'Asha Rao', email: 'asha@example.com', password: PASSWORD });
    await post(api, '/api/server/setup/workspace', { name: 'Northwind', timezone: 'UTC', working_days: '1,2,3,4,5' });
    await post(api, '/api/server/setup/email', { skip: true });
    await post(api, '/api/server/setup/finish', {});
    const project = await post(api, '/api/projects', { name: 'Website', key: 'WEB' });
    const joinAs = async (email: string, role: string) => {
      const inv = await post(api, '/api/admin/invites', { role: 'member', email, projects: [{ project_id: project.id, role }] });
      const t = String(inv.link).split('#invite=')[1];
      const other = await playwright.request.newContext({ baseURL: BASE });
      await post(other, '/api/auth/invite/accept', { token: t, name: email.split('@')[0], email, password: PASSWORD });
      const me = await json<{ user: { id: string } }>(other.get('/api/auth/me'));
      return me.user.id;
    };
    const leeId = await joinAs('lee@example.com', 'lead');
    await joinAs('eve@example.com', 'editor');
    const benId = await joinAs('ben@example.com', 'editor');
    const task = await post(api, `/api/projects/${project.id}/tasks`, { title: 'Wireframes', assignee_id: leeId });

    // Eve, an editor, tries to give Lee's task to Ben.
    const eve = await (await browser.newContext({ baseURL: BASE, extraHTTPHeaders: {} })).newPage();
    await signIn(eve, 'eve@example.com');
    await eve.goto(`/t/${task.key}`);
    await eve.getByRole('combobox', { name: 'Assignee' }).selectOption({ label: 'ben' });
    const ask = eve.getByRole('alert').filter({ hasText: 'Only the project lead' });
    await expect(ask).toContainText('Only the project lead can assign or reassign');
    await ask.getByLabel('A note for the lead (optional)').fill('Ben knows the CMS');
    await ask.getByRole('button', { name: 'Ask the lead: Assign to ben' }).click();
    await expect(eve.getByRole('status').filter({ hasText: 'Sent to the lead' })).toBeVisible();
    // Nothing changed yet.
    expect((await json<{ assignee_id: string }>(api.get(`/api/tasks/${task.id}`))).assignee_id).toBe(leeId);

    // Lee gets a notification; it lands on My team, where one click approves.
    const lee = await (await browser.newContext({ baseURL: BASE, extraHTTPHeaders: {} })).newPage();
    await signIn(lee, 'lee@example.com');
    await lee.getByRole('button', { name: /Notifications, \d+ unread/ }).click();
    await lee.getByRole('button', { name: /eve asks you to approve a change to WEB-1/ }).click();
    await expect(lee).toHaveURL(/\/my-team$/);
    const requests = lee.getByRole('region', { name: 'Requests' });
    await expect(requests).toContainText('eve asks: Assign to ben');
    await expect(requests).toContainText('Ben knows the CMS');
    await requests.getByRole('button', { name: 'Approve' }).click();
    await expect.poll(async () => (await json<{ assignee_id: string }>(api.get(`/api/tasks/${task.id}`))).assignee_id).toBe(benId);
    // The task page shows who asked and who approved.
    await lee.goto(`/t/${task.key}`);
    await expect(lee.getByRole('list', { name: 'Requests about this task' })).toContainText('eve asked: Assign to ben');
    await expect(lee.getByRole('list', { name: 'Requests about this task' })).toContainText('approved by lee');
  });

  test('what a lead or manager can see is chosen as they are made one, and the header names the Members lead', async ({ browser, playwright }) => {
    const api = await playwright.request.newContext({ baseURL: BASE });
    await post(api, '/api/auth/signin', { email: 'asha@example.com', password: PASSWORD });
    const people = await json<{ id: string; name: string }[]>(api.get('/api/people'));
    const idOf = (n: string) => people.find((p) => p.name === n)!.id;
    const owner = await (await browser.newContext({ baseURL: BASE, extraHTTPHeaders: {} })).newPage();
    await signIn(owner, 'asha@example.com');

    // The owner made WEB, but Lee leads it in Members: the header says so.
    await owner.goto('/p/WEB/settings');
    await expect(owner.getByText('Lead: lee')).toBeVisible();
    await expect(owner.getByText('Lead: Asha Rao')).toHaveCount(0);

    // Making Eve a lead offers what she can see, "Projects they lead" first.
    const members = owner.getByRole('region', { name: 'Members' });
    await members.getByLabel('Role of eve').selectOption('lead');
    const eveSees = members.getByRole('group', { name: 'What eve can see' });
    await expect(eveSees.getByLabel('In Reports, Workload, the audit log and exports')).toHaveValue('led');
    await eveSees.getByRole('checkbox', { name: 'Workload' }).uncheck();
    await eveSees.getByRole('button', { name: 'Save what eve can see' }).click();
    await expect(eveSees).toHaveCount(0);
    await expect(members).toContainText('Can see: Projects they lead · Reports & charts, Audit log, Exports');
    // Lee steps down: the header names Eve.
    await members.getByLabel('Role of lee').selectOption('editor');
    await expect(owner.getByText('Lead: eve')).toBeVisible();
    if (SHOTS) await members.screenshot({ path: join(SHOTS, 'members-visibility.png') });

    // Giving Lee a report offers what Lee can see, "People who report to them".
    await owner.goto('/people');
    const benRow = owner.getByRole('list', { name: 'People' }).getByRole('listitem').filter({ hasText: 'ben@example.com' });
    await benRow.getByRole('button', { name: 'Edit ben' }).click();
    await owner.getByRole('form', { name: 'Edit ben' }).getByLabel('Reports to').selectOption({ label: 'lee' });
    await owner.getByRole('form', { name: 'Edit ben' }).getByRole('button', { name: 'Save' }).click();
    const leeRow = owner.getByRole('list', { name: 'People' }).getByRole('listitem').filter({ hasText: 'lee@example.com' });
    await expect(leeRow).toContainText('lee now has people reporting to them');
    const leeSees = leeRow.getByRole('group', { name: 'What lee can see' });
    await expect(leeSees.getByLabel('In Reports, Workload, the audit log and exports')).toHaveValue('reports');
    await leeSees.getByRole('checkbox', { name: 'Exports' }).uncheck();
    await leeSees.getByRole('button', { name: 'Save what lee can see' }).click();
    await expect(leeRow).toContainText('Can see: People who report to them · Reports & charts, Workload, Audit log');
    // Editable later: back to the workspace default from the same row.
    await leeRow.getByRole('button', { name: 'What lee can see' }).click();
    await expect(leeSees.getByLabel('In Reports, Workload, the audit log and exports')).toHaveValue('reports');
    await leeSees.getByRole('button', { name: 'Cancel' }).click();
    await shot(owner, 'people-visibility');

    // Admin → Manage shows and changes it too.
    await owner.goto('/admin#people');
    await owner.getByRole('row', { name: /^eve/ }).getByRole('button', { name: 'Manage' }).click();
    const adminSees = owner.getByRole('group', { name: 'What they can see' });
    await expect(adminSees.getByLabel('In Reports, Workload, the audit log and exports')).toHaveValue('led');
    await adminSees.getByLabel('In Reports, Workload, the audit log and exports').selectOption('both');
    await adminSees.getByRole('button', { name: 'Save what they can see' }).click();
    await expect.poll(async () => {
      const all = await json<{ id: string; visibility: { scope: string } | null }[]>(api.get('/api/people'));
      return all.find((p) => p.id === idOf('eve'))?.visibility?.scope;
    }).toBe('both');

    // On the server: Lee downloads nothing, and can't widen their own.
    const lee = await playwright.request.newContext({ baseURL: BASE });
    await post(lee, '/api/auth/signin', { email: 'lee@example.com', password: PASSWORD });
    const today = day(0);
    expect((await lee.get(`/api/calendar/report.csv?from=${today}&to=${today}`)).status()).toBe(403);
    expect((await lee.get(`/api/calendar/report?from=${today}&to=${today}`)).status()).toBe(200);
    const widen = await lee.patch(`/api/people/${idOf('lee')}`, {
      headers: H,
      data: { visibility: { scope: 'all', reports: true, workload: true, audit: true, exports: true } },
    });
    expect(widen.status()).toBe(403);
    // Lee's profile shows it.
    const leePage = await (await browser.newContext({ baseURL: BASE, extraHTTPHeaders: {} })).newPage();
    await signIn(leePage, 'lee@example.com');
    await leePage.goto('/settings/profile');
    await expect(leePage.getByText('Can see: People who report to them · Reports & charts, Workload, Audit log')).toBeVisible();
  });
});
