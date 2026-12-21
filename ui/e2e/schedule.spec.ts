import { expect, test, type Locator, type Page } from '@playwright/test';

// The schedule slice: Timeline drags, stretches, links and pushes (M2's
// "Done looks like"), shifts with preview, baselines and slippage, the
// Calendar, Portfolio, Workload, holidays and the task page's links.
// Each browser makes its own projects; the data folder is fresh per run.

const B = (name: string) => ({ chromium: 'C', firefox: 'F', webkit: 'K' })[name] ?? 'X';
let serial = 0;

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

/** The API as the window uses it: writes carry the app's own Origin. */
function api(page: Page) {
  const origin = `http://127.0.0.1:${process.env.TEAMBREW_E2E_PORT}`;
  const ok = async (r: import('@playwright/test').APIResponse) => {
    if (!r.ok()) throw new Error(`${r.status()} ${await r.text()}`);
    return r.json();
  };
  return {
    get: async (path: string) => ok(await page.request.get(path)),
    post: async (path: string, data: unknown) => ok(await page.request.post(path, { data, headers: { Origin: origin } })),
    patch: async (path: string, data: unknown) => ok(await page.request.patch(path, { data, headers: { Origin: origin } })),
  };
}

type T = { id: string; key: string; planned_start: string | null; planned_end: string | null };

async function project(page: Page, prefix: string, browser: string, auto = false) {
  serial += 1;
  const key = `${prefix}${B(browser)}${serial}`.slice(0, 6);
  const a = api(page);
  const p = await a.post('/api/projects', { key, name: `${prefix} project ${B(browser)}${serial}` });
  if (auto) await a.patch(`/api/projects/${p.id}`, { auto_schedule: true });
  await page.goto('/'); // the sidebar and store pick the project up
  return { id: p.id as string, key };
}

async function task(page: Page, pid: string, title: string, rest: Record<string, unknown> = {}): Promise<T> {
  return api(page).post(`/api/projects/${pid}/tasks`, { title, ...rest });
}

async function link(page: Page, pred: T, succ: T, lag = 0) {
  return api(page).post('/api/schedule/dependencies', { predecessor_id: pred.id, successor_id: succ.id, lag_days: lag });
}

async function dates(page: Page, t: T): Promise<[string | null, string | null]> {
  const x = await api(page).get(`/api/tasks/${t.id}`);
  return [x.planned_start, x.planned_end];
}

async function openTimeline(page: Page, key: string) {
  await page.goto(`/p/${key}/timeline`);
  await expect(page.getByRole('group', { name: 'Zoom' })).toBeVisible();
  await page.getByRole('group', { name: 'Zoom' }).getByRole('button', { name: 'Day' }).click();
}

/** Drags `el` by `days` whole days at the timeline's day width, and holds it there. */
async function dragHold(page: Page, el: Locator, days: number, at: 'middle' | 'end' = 'middle') {
  const dw = Number(await page.locator('.sched-grid').getAttribute('data-day-width'));
  await el.scrollIntoViewIfNeeded();
  const box = (await el.boundingBox())!;
  const x = at === 'end' ? box.x + box.width - 3 : box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  for (let i = 1; i <= 4; i++) await page.mouse.move(x + (days * dw * i) / 4, y);
}

/** Drags `el` by `days` whole days and drops it. */
async function dragBy(page: Page, el: Locator, days: number, at: 'middle' | 'end' = 'middle') {
  await dragHold(page, el, days, at);
  await page.mouse.up();
}

function ymd(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

function thisMonday(): Date {
  const d = new Date();
  d.setHours(12, 0, 0, 0);
  d.setDate(d.getDate() - ((d.getDay() + 6) % 7));
  return d;
}

function plusDays(d: Date, n: number): Date {
  const x = new Date(d);
  x.setDate(x.getDate() + n);
  return x;
}

test('dragging a predecessor two days later pushes its three successors in one batch', async ({ page, browserName }) => {
  await ensureSetup(page);
  const p = await project(page, 'TL', browserName, true);
  // Mon 1 to Wed 3 Mar 2027, then three tasks after it, each on the next working day.
  const a = await task(page, p.id, 'Content audit', { planned_start: '2027-03-01', planned_end: '2027-03-03' });
  const b = await task(page, p.id, 'Sitemap', { planned_start: '2027-03-04', planned_end: '2027-03-05' });
  const c = await task(page, p.id, 'Wireframes', { planned_start: '2027-03-08', planned_end: '2027-03-09' });
  const d = await task(page, p.id, 'Copywriting', { planned_start: '2027-03-10', planned_end: '2027-03-11' });
  await link(page, a, b);
  await link(page, b, c);
  await link(page, c, d);

  await openTimeline(page, p.key);
  await expect(page.locator('.sched-dep')).toHaveCount(3);
  await expect(page.getByRole('checkbox', { name: 'Auto-schedule' })).toBeChecked();
  const bar = page.locator(`[data-task="${a.key}"]`);
  // While the bar is held two days later, its three successors already show where they will land.
  await dragHold(page, bar, 2);
  await expect(page.locator('.sched-hint')).toContainText('Drop here and 3 tasks after it move too');
  await expect(page.locator(`[data-task="${b.key}"]`)).toHaveAttribute('data-start', '2027-03-08');
  await expect(page.locator(`[data-task="${d.key}"]`)).toHaveAttribute('data-end', '2027-03-15');
  await expect(page.locator('.sched-bar.pushing')).toHaveCount(3);
  expect(await dates(page, b)).toEqual(['2027-03-04', '2027-03-05']);
  await page.mouse.up();

  await expect(page.getByRole('status').filter({ hasText: 'pushed later' })).toContainText(`${b.key}, ${c.key}, ${d.key}`);
  await expect(page.getByRole('status').filter({ hasText: 'pushed later' }).getByRole('button', { name: 'Undo' })).toBeVisible();
  expect(await dates(page, a)).toEqual(['2027-03-03', '2027-03-05']);
  expect(await dates(page, b)).toEqual(['2027-03-08', '2027-03-09']);
  expect(await dates(page, c)).toEqual(['2027-03-10', '2027-03-11']);
  expect(await dates(page, d)).toEqual(['2027-03-12', '2027-03-15']);
  await expect(page.locator(`[data-task="${d.key}"]`)).toHaveAttribute('data-start', '2027-03-12');

  // The log shows one batch: four task updates.
  const feed = await api(page).get(`/api/projects/${p.id}/activity`);
  const moves = feed.filter((e: { action: string; entity_type: string }) => e.entity_type === 'task' && e.action === 'updated');
  expect(moves).toHaveLength(4);
  expect(new Set(moves.map((e: { batch_id: string }) => e.batch_id)).size).toBe(1);
  // And the project's Activity feed shows it as one batch.
  await page.getByRole('navigation', { name: 'Project views' }).getByRole('link', { name: 'Activity' }).click();
  await expect(page.locator('.batch').first()).toContainText('One change, 4 events in one batch');
});

test('stretch, keyboard shift, links by drag and the red flag', async ({ page, browserName }) => {
  await ensureSetup(page);
  const p = await project(page, 'LK', browserName, false);
  const a = await task(page, p.id, 'Build templates', { planned_start: '2027-03-01', planned_end: '2027-03-02' });
  const b = await task(page, p.id, 'Content migration', { planned_start: '2027-03-03', planned_end: '2027-03-04' });
  await openTimeline(page, p.key);

  // Link by dragging from the dot after a's bar onto b's bar.
  const dot = page.locator(`[data-link-from="${a.key}"]`);
  await dot.scrollIntoViewIfNeeded();
  const from = (await dot.boundingBox())!;
  const to = (await page.locator(`[data-task="${b.key}"]`).boundingBox())!;
  await page.mouse.move(from.x + 5, from.y + 5);
  await page.mouse.down();
  await page.mouse.move((from.x + to.x) / 2, (from.y + to.y + to.height / 2) / 2);
  await page.mouse.move(to.x + to.width / 2, to.y + to.height / 2);
  await page.mouse.up();
  await expect(page.getByRole('status').filter({ hasText: `${b.key} now waits for ${a.key}` })).toBeVisible();
  await expect(page.locator('.sched-dep')).toHaveCount(1);

  // Stretch a's end by one day: auto-schedule is off, so b gets the red flag instead of moving.
  // The flag shows while the end is still held.
  await dragHold(page, page.locator(`[data-task="${a.key}"]`), 1, 'end');
  await expect(page.locator('.sched-hint')).toContainText('Drop here and 1 task will start before the task it waits for');
  await expect(page.locator('.sched-dep.bad')).toHaveCount(1);
  await expect(page.locator('.sched-bar.pushing')).toHaveCount(0);
  await page.mouse.up();
  await expect(page.locator(`[data-task="${a.key}"]`)).toHaveAttribute('data-end', '2027-03-03');
  expect(await dates(page, b)).toEqual(['2027-03-03', '2027-03-04']);
  await expect(page.locator(`[data-task="${b.key}"]`)).toHaveAttribute('aria-label', /starts too early/);
  await expect(page.locator('.sched-dep.bad')).toHaveCount(1);

  // Select b and push it from the panel.
  await page.locator(`[data-task="${b.key}"]`).focus();
  await page.keyboard.press('Enter');
  const panel = page.getByRole('complementary', { name: 'Task details' });
  await expect(panel).toContainText(`Starts before ${a.key} can finish`);
  await panel.getByRole('button', { name: `Push the tasks after ${a.key}` }).click();
  await expect(page.locator(`[data-task="${b.key}"]`)).toHaveAttribute('data-start', '2027-03-04');
  await expect(page.locator('.sched-dep.bad')).toHaveCount(0);

  // Keyboard: Right moves a bar a day; Shift+Right stretches its end.
  await page.locator(`[data-task="${b.key}"]`).focus();
  await page.keyboard.press('ArrowRight');
  await expect(page.locator(`[data-task="${b.key}"]`)).toHaveAttribute('data-start', '2027-03-05');
  await page.keyboard.press('Shift+ArrowRight');
  await expect(page.locator(`[data-task="${b.key}"]`)).toHaveAttribute('data-end', '2027-03-07');

  // Remove the link from the panel.
  await panel.getByRole('button', { name: `Remove the link between ${a.key} and ${b.key}` }).click();
  await expect(page.locator('.sched-dep')).toHaveCount(0);

  // The panel's date fields save once, on Enter, not per keystroke.
  const saves: string[] = [];
  page.on('request', (r) => { if (r.url().includes('/api/schedule/tasks/') && r.url().endsWith('/dates')) saves.push(r.url()); });
  await panel.getByLabel('Planned end').fill('2027-03-12');
  await panel.getByLabel('Planned end').press('Enter');
  await expect(page.locator(`[data-task="${b.key}"]`)).toHaveAttribute('data-end', '2027-03-12');
  expect(saves).toHaveLength(1);
});

test('shift with preview, baselines as ghost bars, slippage and finish against plan', async ({ page, browserName }) => {
  await ensureSetup(page);
  const p = await project(page, 'SH', browserName, true);
  const me = (await api(page).get('/api/state')).me.id as string;
  const a = await task(page, p.id, 'Audit', { planned_start: '2027-03-01', planned_end: '2027-03-02' });
  const b = await task(page, p.id, 'Design', { planned_start: '2027-03-03', planned_end: '2027-03-05', assignee_id: me });
  const c = await task(page, p.id, 'Launch', { planned_start: '2027-03-10', planned_end: '2027-03-10', milestone: true });
  await link(page, b, c);
  await openTimeline(page, p.key);

  // A baseline first.
  await page.getByRole('button', { name: 'Take baseline' }).click();
  const bd = page.getByRole('dialog', { name: 'Take a baseline' });
  await bd.getByLabel('Name').fill('Kickoff plan');
  await bd.getByRole('button', { name: 'Save baseline' }).click();
  await expect(bd).toBeHidden();
  await expect(page.getByRole('combobox', { name: 'Baseline', exact: true })).toHaveValue(/.+/);

  // Shift Asha's tasks from 3 Mar by 3 working days: b is picked, c is pushed by its link.
  await page.getByRole('button', { name: 'Shift tasks' }).click();
  const sd = page.getByRole('dialog', { name: `Shift tasks in ${p.key}` });
  await sd.getByLabel('Working days').fill('3');
  await sd.getByLabel('Only tasks starting on or after').fill('2027-03-03');
  await sd.getByLabel('Assigned to').selectOption({ label: 'Asha Rao' });
  await sd.getByRole('button', { name: 'Preview' }).click();
  await expect(sd).toContainText('2 tasks will move');
  await expect(sd).toContainText('1 picked task, 1 pushed by a dependency');
  await expect(sd.locator('tbody tr')).toHaveCount(2);
  await sd.getByRole('button', { name: 'Shift 2 tasks' }).click();
  await expect(page.getByRole('status').filter({ hasText: '1 task shifted, 1 task pushed after them' })).toBeVisible();
  expect(await dates(page, a)).toEqual(['2027-03-01', '2027-03-02']);
  expect(await dates(page, b)).toEqual(['2027-03-08', '2027-03-10']);
  expect(await dates(page, c)).toEqual(['2027-03-11', '2027-03-11']);
  // The moved tasks show their baseline as ghost bars.
  await expect(page.locator('[data-baseline]')).toHaveCount(2);
  // The details panel counts drift in working days, as the slippage report does:
  // Fri 5 Mar to Wed 10 Mar is 3 working days.
  await page.locator(`[data-task="${b.key}"]`).focus();
  await expect(page.getByRole('complementary', { name: 'Task details' })).toContainText('ends 3 working days later');

  // a finishes two days late: the timeline says so.
  await api(page).patch(`/api/tasks/${a.id}`, { status: 'done', completed_at: '2027-03-04' });
  await page.reload();
  await expect(page.locator(`[data-finish="${a.key}"]`)).toHaveText('Finished 2 days late');

  // Zoom out to quarters: months under each quarter, and the bars and ghosts stay.
  const zoom = page.getByRole('group', { name: 'Zoom' });
  await zoom.getByRole('button', { name: 'Quarter' }).click();
  await expect(zoom.getByRole('button', { name: 'Quarter' })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.sched-head-top')).toContainText('Q1 2027');
  await expect(page.locator('.sched-head-bottom')).toContainText('Mar');
  await expect(page.locator('.sched-grid')).toHaveAttribute('data-day-width', '2');
  await expect(page.locator(`[data-task="${b.key}"]`)).toHaveAttribute('data-start', '2027-03-08');
  await expect(page.locator('[data-baseline]')).toHaveCount(2);

  // The slippage report on Reports.
  await page.goto('/reports');
  const slip = page.getByRole('region', { name: 'Slippage' });
  await slip.getByLabel('Slippage project').selectOption(p.id);
  await expect(slip.locator(`tr[data-task="${b.key}"]`)).toContainText('3 days late');
  await expect(slip.locator(`tr[data-task="${a.key}"]`)).toContainText('Finished 2 days late');
  await expect(slip.getByTestId('slip-summary')).toContainText('2 tasks behind the baseline');
});

test('at Month and Quarter zoom, dragging the middle of a short bar moves it', async ({ page, browserName }) => {
  await ensureSetup(page);
  const p = await project(page, 'SB', browserName, false);
  const two = await task(page, p.id, 'Two days', { planned_start: '2027-01-12', planned_end: '2027-01-13' });
  const five = await task(page, p.id, 'Five days', { planned_start: '2027-01-04', planned_end: '2027-01-08' });
  const one = await task(page, p.id, 'One day', { planned_start: '2027-01-20', planned_end: '2027-01-20' });
  await page.goto(`/p/${p.key}/timeline`);
  const zoom = page.getByRole('group', { name: 'Zoom' });

  // Month: a 2-day bar is 10px wide; pressing its middle moves both dates.
  await zoom.getByRole('button', { name: 'Month' }).click();
  await expect(page.locator('.sched-grid')).toHaveAttribute('data-day-width', '6');
  await dragBy(page, page.locator(`[data-task="${two.key}"]`), 7);
  await expect.poll(() => dates(page, two)).toEqual(['2027-01-19', '2027-01-20']);

  // Quarter: 5-day and 1-day bars are a few pixels wide; they move too.
  await zoom.getByRole('button', { name: 'Quarter' }).click();
  await expect(page.locator('.sched-grid')).toHaveAttribute('data-day-width', '2');
  await dragBy(page, page.locator(`[data-task="${five.key}"]`), 7);
  await expect.poll(() => dates(page, five)).toEqual(['2027-01-11', '2027-01-15']);
  await dragBy(page, page.locator(`[data-task="${one.key}"]`), 7);
  await expect.poll(() => dates(page, one)).toEqual(['2027-01-27', '2027-01-27']);
});

test('one far-off date does not push today and current work off the timeline', async ({ page, browserName }) => {
  await ensureSetup(page);
  const p = await project(page, 'OD', browserName, false);
  const mon = thisMonday();
  const now = await task(page, p.id, 'Current work', { planned_start: ymd(mon), planned_end: ymd(plusDays(mon, 2)) });
  // More old dates than current ones: today and the current work still win.
  const old = await task(page, p.id, 'Typo year', { planned_start: '2016-01-04', planned_end: '2016-01-05' });
  await task(page, p.id, 'Old step', { planned_start: '2016-02-01', planned_end: '2016-02-02' });
  await task(page, p.id, 'Older step', { planned_start: '2016-03-01', planned_end: '2016-03-02' });
  // An end year typo leaves the bar in view, cut at the grid's end, and
  // neither it nor its deadline stretches the grid.
  const long = await task(page, p.id, 'Ends in 2036', { planned_start: ymd(plusDays(mon, 1)), planned_end: '2036-01-04', deadline: '2036-01-04' });
  await openTimeline(page, p.key);
  await expect(page.locator('.sched-today')).toHaveCount(1);
  const first = (await page.locator('.sched-grid').getAttribute('data-first-day'))!;
  expect(first >= ymd(plusDays(mon, -800))).toBe(true);
  await expect(page.locator(`[data-task="${now.key}"]`)).toBeVisible();
  const grid = (await page.locator('.sched-grid').boundingBox())!;
  const bar = (await page.locator(`[data-task="${long.key}"]`).boundingBox())!;
  expect(bar.x + bar.width).toBeLessThanOrEqual(grid.x + grid.width);
  await expect(page.locator(`[data-task="${long.key}"]`)).toHaveAttribute('data-end', '2036-01-04');
  await expect(page.locator(`[data-task="${long.key}"] .sched-grip.right`)).toHaveCount(0);
  const scroll = page.locator('.sched-scroll');
  expect(await scroll.evaluate((el) => el.scrollWidth)).toBeLessThanOrEqual(Math.ceil(grid.width) + 1);
  // The tasks left out are named, and selecting one opens its dates.
  const outside = page.locator('.sched-outside');
  await expect(outside).toContainText('3 tasks have dates outside');
  await expect(outside).toContainText(old.key);
  await outside.getByRole('button', { name: old.key }).click();
  await expect(page.getByRole('complementary', { name: 'Task details' }).getByLabel('Planned start')).toHaveValue('2016-01-04');
});

test('a project wholly in the past shows its own years, not today', async ({ page, browserName }) => {
  await ensureSetup(page);
  const p = await project(page, 'PA', browserName, false);
  const a = await task(page, p.id, 'Old launch', { planned_start: '2018-03-05', planned_end: '2018-03-09' });
  const b = await task(page, p.id, 'Old review', { planned_start: '2019-06-03', planned_end: '2019-06-04' });
  const u = await task(page, p.id, 'Not dated yet');
  await openTimeline(page, p.key);
  await expect(page.locator(`[data-task="${a.key}"]`)).toBeVisible();
  await expect(page.locator(`[data-task="${b.key}"]`)).toHaveCount(1);
  await expect(page.locator('.sched-outside')).toHaveCount(0);
  await expect(page.locator('.sched-grid')).toHaveAttribute('data-first-day', '2018-02-26');
  await expect(page.locator('.sched-today')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Today', exact: true })).toBeDisabled();
  // An undated task's button sits on the grid, not out at today.
  await expect(page.getByRole('button', { name: `Add ${u.key} to the timeline` })).toBeInViewport();
  const grid = (await page.locator('.sched-grid').boundingBox())!;
  expect(await page.locator('.sched-scroll').evaluate((el) => el.scrollWidth)).toBeLessThanOrEqual(Math.ceil(grid.width) + 1);
});

test('a shift refuses a stale preview and shows the new one', async ({ page, browserName }) => {
  await ensureSetup(page);
  const p = await project(page, 'SP', browserName, true);
  const a = await task(page, p.id, 'Draft', { planned_start: '2027-04-05', planned_end: '2027-04-06' });
  const b = await task(page, p.id, 'Review', { planned_start: '2027-04-07', planned_end: '2027-04-07' });
  await link(page, a, b);
  await openTimeline(page, p.key);
  await page.getByRole('button', { name: 'Shift tasks' }).click();
  const sd = page.getByRole('dialog', { name: `Shift tasks in ${p.key}` });
  await sd.getByLabel('Working days').fill('2');
  await sd.getByLabel('Only tasks starting on or after').fill('2027-04-05');
  await sd.getByRole('button', { name: 'Preview' }).click();
  await expect(sd).toContainText('2 tasks will move');
  // Someone adds and links a third task before Apply: the shift would now move it too.
  const c = await task(page, p.id, 'Publish', { planned_start: '2027-04-08', planned_end: '2027-04-08' });
  await link(page, b, c);
  await sd.getByRole('button', { name: 'Shift 2 tasks' }).click();
  await expect(sd.getByRole('alert')).toContainText('changed since the preview');
  await expect(sd).toContainText('3 tasks will move');
  expect(await dates(page, a)).toEqual(['2027-04-05', '2027-04-06']);
  await sd.getByRole('button', { name: 'Shift 3 tasks' }).click();
  await expect(sd).toBeHidden();
  expect(await dates(page, c)).toEqual(['2027-04-12', '2027-04-12']);
});

test('with auto-schedule off, the shift preview names pushes into other projects', async ({ page, browserName }) => {
  await ensureSetup(page);
  const off = await project(page, 'SO', browserName, false);
  const on = await project(page, 'SN', browserName, true);
  const a = await task(page, off.id, 'Spec', { planned_start: '2027-05-03', planned_end: '2027-05-04' });
  const x = await task(page, on.id, 'Build', { planned_start: '2027-05-05', planned_end: '2027-05-05' });
  await link(page, a, x);
  await openTimeline(page, off.key);
  await page.getByRole('button', { name: 'Shift tasks' }).click();
  const sd = page.getByRole('dialog', { name: `Shift tasks in ${off.key}` });
  await sd.getByLabel('Working days').fill('2');
  await sd.getByRole('button', { name: 'Preview' }).click();
  await expect(sd).toContainText('1 picked task, 1 pushed by a dependency');
  await expect(sd).toContainText(`Auto-schedule is off in ${off.key}, so its tasks are not pushed; the pushed tasks are in projects with auto-schedule on.`);
  await expect(sd).not.toContainText('tasks after these are not pushed');
});

test('calendar: week and month, drag to another day, deadlines, all projects', async ({ page, browserName }) => {
  await ensureSetup(page);
  const p = await project(page, 'CA', browserName, false);
  const q = await project(page, 'CB', browserName, false);
  const mon = thisMonday();
  const t = await task(page, p.id, 'Store listing', { planned_start: ymd(plusDays(mon, 1)), planned_end: ymd(plusDays(mon, 1)), deadline: ymd(plusDays(mon, 4)) });
  await task(page, q.id, 'Office keys', { planned_start: ymd(plusDays(mon, 2)), planned_end: ymd(plusDays(mon, 2)) });

  await page.goto(`/p/${p.key}/calendar`);
  await page.getByRole('group', { name: 'Calendar range' }).getByRole('button', { name: 'Week' }).click();
  const seg = page.locator(`.cal-seg[data-task="${t.key}"]`);
  await expect(seg).toBeVisible();
  await expect(page.locator(`[data-deadline="${t.key}"]`)).toBeVisible();
  await expect(page.locator('.cal-seg', { hasText: 'Office keys' })).toHaveCount(0);

  // Drag Tuesday's task to Thursday.
  const target = page.locator(`.cal-day[data-day="${ymd(plusDays(mon, 3))}"]`);
  const sb = (await seg.boundingBox())!;
  const tb = (await target.boundingBox())!;
  await page.mouse.move(sb.x + sb.width / 2, sb.y + sb.height / 2);
  await page.mouse.down();
  await page.mouse.move((sb.x + tb.x) / 2 + tb.width / 4, sb.y + sb.height / 2);
  await page.mouse.move(tb.x + tb.width / 2, sb.y + sb.height / 2);
  await page.mouse.up();
  await expect(page.getByRole('status').filter({ hasText: `${t.key} moved` })).toBeVisible();
  expect(await dates(page, t)).toEqual([ymd(plusDays(mon, 3)), ymd(plusDays(mon, 3))]);

  // Keyboard: Shift+Right stretches it a day.
  await seg.focus();
  await page.keyboard.press('Shift+ArrowRight');
  await expect(seg).toHaveAttribute('data-end', ymd(plusDays(mon, 4)));

  // All projects shows the other project's task too; month view still has both.
  await page.getByRole('group', { name: 'Projects shown' }).getByRole('button', { name: 'All projects' }).click();
  await expect(page.locator('.cal-seg', { hasText: 'Office keys' })).toBeVisible();
  await page.getByRole('group', { name: 'Calendar range' }).getByRole('button', { name: 'Month' }).click();
  await expect(page.locator('.cal-seg', { hasText: 'Office keys' })).toBeVisible();
  await expect(seg).toBeVisible();
});

test('calendar: a held drag shows the tasks it will push, and the drop pushes them', async ({ page, browserName }) => {
  await ensureSetup(page);
  const p = await project(page, 'CP', browserName, true);
  const mon = thisMonday();
  const a = await task(page, p.id, 'Brief', { planned_start: ymd(mon), planned_end: ymd(mon) });
  const b = await task(page, p.id, 'Review', { planned_start: ymd(plusDays(mon, 1)), planned_end: ymd(plusDays(mon, 1)) });
  await link(page, a, b);

  await page.goto(`/p/${p.key}/calendar`);
  await page.getByRole('group', { name: 'Calendar range' }).getByRole('button', { name: 'Week' }).click();
  const seg = page.locator(`.cal-seg[data-task="${a.key}"]`);
  await expect(seg).toBeVisible();
  const sb = (await seg.boundingBox())!;
  const tb = (await page.locator(`.cal-day[data-day="${ymd(plusDays(mon, 1))}"]`).boundingBox())!;
  await page.mouse.move(sb.x + sb.width / 2, sb.y + sb.height / 2);
  await page.mouse.down();
  await page.mouse.move((sb.x + tb.x) / 2 + tb.width / 4, sb.y + sb.height / 2);
  await page.mouse.move(tb.x + tb.width / 2, sb.y + sb.height / 2);
  // Held over Tuesday: Review already shows on Wednesday, and nothing is saved yet.
  await expect(page.locator(`.cal-seg[data-task="${b.key}"]`)).toHaveAttribute('data-start', ymd(plusDays(mon, 2)));
  await expect(page.locator('.cal-seg.pushing')).toHaveCount(1);
  await expect(page.locator('.cal-hint')).toContainText('Drop here and 1 task after it moves too');
  expect(await dates(page, b)).toEqual([ymd(plusDays(mon, 1)), ymd(plusDays(mon, 1))]);
  await page.mouse.up();
  await expect(page.getByRole('status').filter({ hasText: 'pushed later' })).toContainText(b.key);
  expect(await dates(page, b)).toEqual([ymd(plusDays(mon, 2)), ymd(plusDays(mon, 2))]);
  await expect(page.locator('.cal-seg.pushing')).toHaveCount(0);
});

test('calendar: two quick arrow presses move a task two days', async ({ page, browserName }) => {
  await ensureSetup(page);
  const p = await project(page, 'CK', browserName, false);
  const mon = thisMonday();
  const t = await task(page, p.id, 'Quick keys', { planned_start: ymd(plusDays(mon, 1)), planned_end: ymd(plusDays(mon, 2)) });
  await page.goto(`/p/${p.key}/calendar`);
  await page.getByRole('group', { name: 'Calendar range' }).getByRole('button', { name: 'Week' }).click();
  const seg = page.locator(`.cal-seg[data-task="${t.key}"]`);
  await expect(seg).toBeVisible();
  await seg.focus();
  // The second press starts from where the first one put it, not from the last fetch.
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowRight');
  await expect.poll(() => dates(page, t)).toEqual([ymd(plusDays(mon, 3)), ymd(plusDays(mon, 4))]);
  await expect(seg).toHaveAttribute('data-start', ymd(plusDays(mon, 3)));
});

test('portfolio and workload', async ({ page, browserName }) => {
  await ensureSetup(page);
  const p = await project(page, 'PW', browserName, false);
  const state = await api(page).get('/api/state');
  const me = state.me.id as string;
  const mon = thisMonday();
  // 50 hours in this week's five working days: 10 over capacity.
  await task(page, p.id, 'Visual design', { planned_start: ymd(mon), planned_end: ymd(plusDays(mon, 4)), estimate_hours: 50, assignee_id: me });
  await task(page, p.id, 'Old step', { planned_start: '2026-01-05', planned_end: '2026-01-06' });
  await task(page, p.id, 'Launch', { planned_start: '2028-06-01', planned_end: '2028-06-01', milestone: true });

  await page.goto('/portfolio');
  const row = page.locator(`tr[data-project="${p.key}"]`);
  await expect(row).toContainText('At risk');
  await expect(row).toContainText('Asha Rao');
  await expect(row).toContainText('Launch');
  await expect(row).toContainText('0 of 3 done');

  await page.goto('/workload');
  await expect(page.getByRole('heading', { name: 'Workload' })).toBeVisible();
  const cell = page.locator(`tr[data-person="Asha Rao"] td[data-week="${ymd(mon)}"]`);
  await expect(cell).toHaveClass(/over/);
  await expect(cell).toContainText('over by');
  await cell.locator('summary').click();
  await expect(cell.getByRole('link', { name: /PW/ })).toBeVisible();
  await expect(page.getByRole('status').filter({ hasText: 'Over-allocated' })).toContainText('Asha Rao');
});

test('holidays and working days in settings, and links on the task page', async ({ page, browserName }) => {
  await ensureSetup(page);
  await page.goto('/settings/holidays');
  const panel = page.getByRole('region', { name: 'Holidays and working days' });
  const day = `2027-07-1${{ C: 1, F: 2, K: 3 }[B(browserName)] ?? 4}`;
  await panel.getByLabel('Holiday date').fill(day);
  await panel.getByLabel('Holiday name').fill('Founders day');
  await panel.getByRole('button', { name: 'Add holiday' }).click();
  await expect(panel.getByRole('list', { name: 'Holidays' })).toContainText('Founders day');
  // Rename it and move it a week later, in place.
  const later = `2027-07-2${{ C: 1, F: 2, K: 3 }[B(browserName)] ?? 4}`;
  await panel.getByRole('button', { name: 'Edit Founders day' }).click();
  await panel.getByLabel('New date for Founders day').fill(later);
  await panel.getByLabel('New name for Founders day').fill('Founders Day');
  await panel.getByRole('button', { name: 'Save Founders day' }).click();
  await expect(panel.getByRole('list', { name: 'Holidays' })).toContainText('Founders Day');
  await expect
    .poll(async () => (await api(page).get('/api/schedule/work-week')).holidays.filter((h: { name: string }) => h.name === 'Founders Day').map((h: { date: string }) => h.date))
    .toEqual([later]);
  await panel.getByRole('button', { name: 'Remove Founders Day' }).click();
  await expect(panel.getByRole('list', { name: 'Holidays' })).not.toContainText('Founders');

  await panel.getByRole('checkbox', { name: 'Saturday' }).check();
  await panel.getByRole('button', { name: 'Save working days' }).click();
  await expect.poll(async () => (await api(page).get('/api/schedule/work-week')).working_days).toBe('1,2,3,4,5,6');
  await panel.getByRole('checkbox', { name: 'Saturday' }).uncheck();
  await panel.getByRole('button', { name: 'Save working days' }).click();
  await expect.poll(async () => (await api(page).get('/api/schedule/work-week')).working_days).toBe('1,2,3,4,5');

  // The task page's Dependencies block.
  const p = await project(page, 'TP', browserName, false);
  const a = await task(page, p.id, 'Write the brief');
  const b = await task(page, p.id, 'Brief review');
  await page.goto(`/t/${b.key}`);
  const deps = page.getByRole('region', { name: 'Dependencies' });
  await deps.getByRole('combobox', { name: 'Task', exact: true }).selectOption({ label: `${a.key} Write the brief` });
  await deps.getByRole('button', { name: 'Add link' }).click();
  await expect(deps.getByRole('link', { name: a.key })).toBeVisible();
  // A loop is refused with a plain message.
  await page.goto(`/t/${a.key}`);
  await deps.getByRole('combobox', { name: 'Link', exact: true }).selectOption('waits');
  await expect(deps.getByRole('combobox', { name: 'Task', exact: true }).locator('option', { hasText: b.key })).toHaveCount(0);
  await deps.getByRole('button', { name: `Remove the link between ${a.key} and ${b.key}` }).click();
  await expect(deps.getByText('No task waits for it.')).toBeVisible();

  // A task in another project can be picked too: choose its project first.
  const q = await project(page, 'TQ', browserName, false);
  const x = await task(page, q.id, 'Sign the contract');
  await page.goto(`/t/${b.key}`);
  await deps.getByRole('combobox', { name: 'Project', exact: true }).selectOption(q.id);
  await deps.getByRole('combobox', { name: 'Task', exact: true }).selectOption({ label: `${x.key} Sign the contract` });
  await deps.getByRole('button', { name: 'Add link' }).click();
  await expect(deps.getByRole('link', { name: x.key })).toBeVisible();
  const links = await api(page).get(`/api/schedule/tasks/${b.id}/dependencies`);
  expect(links.predecessors.map((d: { predecessor_id: string }) => d.predecessor_id)).toEqual([x.id]);
});
