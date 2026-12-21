import { expect, test, type APIRequestContext, type Page } from '@playwright/test';

// Reports: the overview charts (with data, filtered, empty, by keyboard and
// as tables), and "What we delivered" with Present mode, print and CSV.
// With CREWLINE_SHOTS set to a folder, it also saves screenshots of
// Reports and the year-end report, light and dark, at 1440x900.

const PORT = Number(process.env.CREWLINE_E2E_PORT);
const BASE = `http://127.0.0.1:${PORT}`;
const B = (name: string) => ({ chromium: 'C', firefox: 'F', webkit: 'K' })[name] ?? 'X';
const SHOTS = process.env.CREWLINE_SHOTS;

async function ensureSetup(page: Page) {
  await page.goto('/');
  const setup = page.getByRole('heading', { name: 'Welcome to Crewline' });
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

function apiOf(request: APIRequestContext) {
  const headers = { Origin: BASE, 'Content-Type': 'application/json' };
  const ok = async (r: Awaited<ReturnType<APIRequestContext['post']>>) => {
    expect(r.ok(), await r.text()).toBeTruthy();
    return r.json();
  };
  return {
    get: async (path: string) => (await request.get(`${BASE}${path}`)).json(),
    post: async (path: string, body: unknown) => ok(await request.post(`${BASE}${path}`, { headers, data: body })),
    patch: async (path: string, body: unknown) => ok(await request.patch(`${BASE}${path}`, { headers, data: body })),
  };
}
type Api = ReturnType<typeof apiOf>;

function day(offset: number): string {
  const d = new Date();
  d.setDate(d.getDate() + offset);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

/** A project with eleven weeks of finished work (every third late by two
 *  days, one a milestone), a baseline, a comment on a slip, and planned
 *  hours ahead for one person that go over capacity. */
async function seed(api: Api, key: string) {
  const projects = (await api.get('/api/projects')) as { key: string; id: string }[];
  const have = projects.find((p) => p.key === key);
  if (have) return { project: have, person: (await api.get('/api/people')).find((p: { name: string }) => p.name === `Ravi ${key}`) };
  const project = await api.post('/api/projects', { key, name: 'Quarterly launch' });
  const me = (await api.get('/api/state')).me.id;
  const person = await api.post('/api/people', { name: `Ravi ${key}` });
  const made: { id: string; i: number }[] = [];
  for (let i = 1; i <= 11; i++) {
    const t = await api.post(`/api/projects/${key}/tasks`, {
      title: `Week ${i} delivery`,
      planned_end: day(-7 * i),
      estimate_hours: 6,
      milestone: i === 4,
      assignee_id: i % 2 ? me : person.id,
    });
    made.push({ id: t.id, i });
  }
  await api.post(`/api/schedule/projects/${project.id}/baselines`, { name: 'Kick-off' });
  for (const { id, i } of made) {
    const late = i % 3 === 0;
    await api.patch(`/api/tasks/${id}`, { status: 'done', completed_at: day(-7 * i + (late ? 2 : 0)) });
    if (late) await api.post(`/api/tasks/${id}/comments`, { body: `Waited on the printer for week ${i}` });
  }
  // A later plan than the baseline, still open.
  await api.post(`/api/projects/${key}/tasks`, { title: 'Launch party', planned_end: day(20), milestone: true });
  // Planned hours ahead: 60 hours from next Monday to Wednesday is over
  // the week's 40.
  const monday = 7 - ((new Date().getDay() + 6) % 7);
  await api.post(`/api/projects/${key}/tasks`, {
    title: 'Big push',
    planned_start: day(monday),
    planned_end: day(monday + 2),
    estimate_hours: 60,
    assignee_id: person.id,
  });
  return { project, person };
}

/** For the screenshots only: two more projects and three more people with
 *  half a year of varied work, some of it late, and load ahead. */
async function seedRich(api: Api, b: string) {
  const projects = (await api.get('/api/projects')) as { key: string }[];
  if (projects.some((p) => p.key === `RW${b}`)) return;
  const names = ['Meera Nair', 'Tom Becker', 'Lena Okafor'];
  const people = [];
  for (const n of names) people.push(await api.post('/api/people', { name: n }));
  let seedN = 7;
  const rnd = () => {
    seedN = (seedN * 9301 + 49297) % 233280;
    return seedN / 233280;
  };
  for (const [key, name] of [[`RW${b}`, 'Website redesign'], [`RO${b}`, 'Office move']]) {
    const p = await api.post('/api/projects', { key, name });
    const made: { id: string; end: number; late: number }[] = [];
    for (let w = 1; w <= 26; w++) {
      const n = 1 + Math.floor(rnd() * (key.startsWith('RW') ? 4 : 3));
      for (let k = 0; k < n; k++) {
        const end = -7 * w + Math.floor(rnd() * 5);
        const late = rnd() < 0.22 ? 1 + Math.floor(rnd() * 6) : 0;
        const who = people[Math.floor(rnd() * people.length)];
        const t = await api.post(`/api/projects/${key}/tasks`, {
          title: `${name.split(' ')[0]} item ${w}.${k + 1}`,
          planned_end: day(end),
          estimate_hours: 2 + Math.floor(rnd() * 10),
          assignee_id: who.id,
        });
        made.push({ id: t.id, end, late });
      }
    }
    // The baseline before the work ahead was planned, so the plan has moved.
    await api.post(`/api/schedule/projects/${p.id}/baselines`, { name: 'Plan of record' });
    for (let k = 0; k < 6; k++) {
      await api.post(`/api/projects/${key}/tasks`, {
        title: `${name.split(' ')[0]} next ${k + 1}`,
        planned_start: day(3 + k * 6),
        planned_end: day(8 + k * 6),
        estimate_hours: 12 + Math.floor(rnd() * 30),
        assignee_id: people[k % people.length].id,
      });
    }
    for (const m of made) await api.patch(`/api/tasks/${m.id}`, { status: 'done', completed_at: day(Math.min(0, m.end + m.late)) });
  }
}

async function shoot(page: Page, name: string) {
  if (!SHOTS) return;
  await page.mouse.move(2, 890);
  for (const theme of ['light', 'dark'] as const) {
    await page.evaluate((t) => {
      localStorage.setItem('crewline.theme', t);
      document.documentElement.dataset.theme = t;
    }, theme);
    await page.waitForTimeout(150);
    await page.screenshot({ path: `${SHOTS}/${name}-${theme}.png` });
  }
  await page.evaluate(() => {
    localStorage.removeItem('crewline.theme');
    document.documentElement.dataset.theme = 'light';
  });
}

test('the overview charts: with data, filtered, by keyboard, as tables and empty', async ({ page, request, browserName }) => {
  const K = `RP${B(browserName)}`;
  await page.setViewportSize({ width: 1440, height: 900 });
  await ensureSetup(page);
  const api = apiOf(request);
  const { project, person } = await seed(api, K);

  await page.goto('/reports');
  const overview = page.getByRole('region', { name: 'Overview' });
  await expect(overview.getByRole('radio', { name: 'Last 12 weeks' })).toHaveAttribute('aria-checked', 'true');
  await overview.getByLabel('Charts: project').selectOption(project.id);

  const weekly = overview.getByRole('figure', { name: 'Finished per week' });
  await expect(weekly).toContainText('11 tasks finished, 73% of those with a date on time');
  await expect(weekly.locator('.chart-bar.tone-late')).toHaveCount(3);
  // The numbers as a table: always there for screen readers, shown on request.
  const table = weekly.getByRole('table', { name: 'Finished per week' });
  await expect(weekly.locator('.chart-table')).toHaveCount(0);
  await expect(table.getByRole('row')).toHaveCount(13);
  await weekly.getByRole('button', { name: 'Show table' }).click();
  await expect(weekly.locator('.chart-table')).toBeVisible();
  await expect(table.getByRole('row')).toHaveCount(13); // the header and 12 weeks
  await weekly.getByRole('button', { name: 'Hide table' }).click();

  // One tab stop per chart, then the arrow keys move between the bars.
  const bars = weekly.locator('[data-i]');
  await bars.first().focus();
  await expect(weekly.locator('.chart-tip')).toBeVisible();
  await page.keyboard.press('End');
  await expect(bars.last()).toBeFocused();
  await page.keyboard.press('ArrowLeft');
  await expect(bars.nth(-2)).toBeFocused();
  await expect(weekly.locator('.chart-tip')).toContainText('On time');
  expect(await weekly.locator('[data-i][tabindex="0"]').count()).toBe(1);

  const donut = overview.getByRole('figure', { name: 'On time against late' });
  await expect(donut).toContainText('73%');
  await expect(donut).toContainText('Average days late 2.0');

  const burn = overview.getByRole('figure', { name: `Burn-up: ${K} Quarterly launch` });
  await expect(burn.locator('.chart-legend')).toContainText('Baseline (Kick-off)');
  await expect(burn).toContainText('11 of 13 tasks done by today');
  await burn.getByRole('radio', { name: 'Estimate hours' }).click();
  await expect(burn).toContainText('66.0 of 126.0 estimated hours done');

  const load = overview.getByRole('region', { name: /^Workload, next 8 weeks/ });
  const ravi = load.getByRole('figure', { name: `Ravi ${K}` });
  await expect(ravi).toContainText('over in 1 week');
  await expect(ravi.locator('.chart-bar.tone-over')).toHaveCount(1);

  const slip = overview.getByRole('figure', { name: 'Slippage by project' });
  await expect(slip).toContainText('1 project now planned to end later than its baseline');
  await expect(slip.getByRole('table', { name: 'Slippage by project' }).getByRole('row', { name: new RegExp(`${K} Quarterly launch`) })).toContainText('Not yet');

  // A person: only their work; nobody assigned: nothing.
  await overview.getByLabel('Charts: person').selectOption(person.id);
  await expect(weekly).toContainText('5 tasks finished');
  await overview.getByLabel('Charts: person').selectOption('none');
  await expect(weekly).toContainText('Nothing was finished in this period.');
  await expect(donut).toContainText('Nothing finished in this period yet.');
  await overview.getByLabel('Charts: person').selectOption('');
  await expect(weekly).toContainText('11 tasks finished');

  if (SHOTS) {
    await seedRich(api, B(browserName));
    await page.reload();
    await overview.getByLabel('Charts: project').selectOption('');
    await expect(weekly.locator('.chart-bar').first()).toBeVisible();
    await page.evaluate(() => window.scrollTo(0, 0));
    await shoot(page, 'reports');
    await overview.getByRole('figure', { name: /^Burn-up/ }).scrollIntoViewIfNeeded();
    await shoot(page, 'reports-charts');
  }
});

test('What we delivered: a custom period, Present, print and CSV', async ({ page, request, browserName }) => {
  const K = `RP${B(browserName)}`;
  await page.setViewportSize({ width: 1440, height: 900 });
  await ensureSetup(page);
  await page.addInitScript(() => {
    window.print = () => {
      (window as unknown as { printedWith: string }).printedWith = document.body.className;
    };
  });
  const api = apiOf(request);
  const { project } = await seed(api, K);

  await page.goto('/reports');
  const rep = page.getByRole('region', { name: 'What we delivered' });
  await expect(rep.getByRole('radio', { name: 'This year' })).toHaveAttribute('aria-checked', 'true');
  await rep.getByRole('radio', { name: 'Custom range' }).click();
  await rep.getByLabel('Report from').fill(day(-120));
  await rep.getByLabel('Report to').fill(day(0));
  await rep.getByLabel('Report: project').selectOption(project.id);
  const tiles = rep.getByLabel('Delivered totals');
  await expect(tiles).toContainText('Finished11');
  await expect(tiles).toContainText('On-time rate73%');
  await expect(tiles).toContainText('Milestones hit1 of 1');
  await expect(rep.getByRole('figure', { name: 'Finished per month' })).toBeVisible();
  await expect(rep.getByRole('figure', { name: 'Finished per person' })).toContainText(`Ravi ${K}`);
  // Biggest slips, with the latest comment as the reason.
  const slips = rep.getByRole('region', { name: 'Biggest slips' });
  await expect(slips.getByRole('row', { name: /Week 9 delivery/ })).toContainText('Waited on the printer for week 9');
  await rep.getByRole('radio', { name: 'By person' }).click();
  await expect(rep.getByRole('table', { name: 'Delivered by person' }).getByRole('row', { name: new RegExp(`Ravi ${K}`) })).toContainText('5');

  // Present: one chart per slide, keys to move, Escape to leave.
  await rep.getByRole('button', { name: 'Present' }).click();
  const show = page.getByRole('dialog', { name: 'Present: What we delivered' });
  await expect(show).toBeVisible();
  await expect(show).toContainText('Slide 1 of 7');
  await expect(show.getByLabel('Delivered totals')).toContainText('Finished11');
  await page.keyboard.press('ArrowRight');
  await expect(show).toContainText('Slide 2 of 7');
  await expect(show.getByRole('heading', { level: 2 })).toHaveText('Finished per month');
  await show.getByRole('button', { name: /^Slide 4:/ }).click();
  await expect(show.getByRole('heading', { level: 2 })).toHaveText('Who finished what');
  if (SHOTS) await shoot(page, 'delivered-present');
  await page.keyboard.press('End');
  await expect(show).toContainText('Slide 7 of 7');
  await page.keyboard.press('Escape');
  await expect(show).toBeHidden();
  await expect(rep.getByRole('button', { name: 'Present' })).toBeFocused();

  // Print prints only this report.
  await rep.getByRole('button', { name: 'Print or save as PDF' }).click();
  expect(await page.evaluate(() => (window as unknown as { printedWith: string }).printedWith)).toContain('print-delivered');

  const [download] = await Promise.all([page.waitForEvent('download'), rep.getByRole('button', { name: 'Download CSV' }).click()]);
  expect(download.suggestedFilename()).toBe(`crewline-delivered-${day(-120)}-to-${day(0)}.csv`);
  const csv = await (await import('node:fs/promises')).readFile(await download.path(), 'utf8');
  const lines = csv.trim().split('\n');
  expect(lines[0]).toBe('Project,Key,Title,Assignee,Milestone,Planned end,Deadline,Finished,Result,Days late');
  expect(lines).toHaveLength(12);
  expect(csv).toContain(`Week 4 delivery,Ravi ${K},Yes`);

  // The page with its charts, as a file.
  const [page2] = await Promise.all([page.waitForEvent('download'), rep.getByRole('button', { name: 'Download page' }).click()]);
  expect(page2.suggestedFilename()).toBe(`crewline-delivered-${day(-120)}-to-${day(0)}.html`);
  const html = await (await import('node:fs/promises')).readFile(await page2.path(), 'utf8');
  expect(html).toContain('<svg ');
  expect(html).not.toContain('<script');

  // The API answers the same numbers, and refuses a backwards period.
  const r = await api.get(`/api/calendar/report/delivered?from=${day(-120)}&to=${day(0)}&project=${project.id}`);
  expect(r.totals.done).toBe(11);
  expect(r.milestones).toMatchObject({ planned: 1, hit: 1 });
  const bad = await request.get(`${BASE}/api/calendar/report/delivered?from=${day(0)}&to=${day(-1)}`);
  expect(bad.status()).toBe(400);

  if (SHOTS) {
    await rep.getByLabel('Report: project').selectOption('');
    await rep.getByRole('radio', { name: 'This year' }).click();
    await expect(rep.getByLabel('Delivered totals')).toBeVisible();
    await page.evaluate(() => {
      const el = document.querySelector('.delivered-report') as HTMLElement;
      el.scrollIntoView({ block: 'start' });
      let s: HTMLElement | null = el.parentElement;
      while (s && !/(auto|scroll)/.test(getComputedStyle(s).overflowY)) s = s.parentElement;
      (s ?? document.scrollingElement)?.scrollBy(0, -80);
    });
    await shoot(page, 'delivered');
    // The saved page (a year by month, and a short range by week) and the
    // printed report, to look at.
    const viewer = await page.context().newPage();
    await viewer.setViewportSize({ width: 1100, height: 900 });
    for (const [name, q] of [['year', ''], ['weeks', `?from=${day(-60)}&to=${day(0)}`]]) {
      const body = await (await request.get(`${BASE}/api/calendar/report/delivered.html${q}`)).text();
      await viewer.setContent(body);
      await viewer.screenshot({ path: `${SHOTS}/delivered-page-${name}.png`, fullPage: true });
    }
    await viewer.close();
    await page.evaluate(() => document.body.classList.add('print-delivered'));
    await page.emulateMedia({ media: 'print' });
    await page.pdf({ path: `${SHOTS}/delivered-print.pdf`, format: 'A4', printBackground: true });
    await page.emulateMedia({ media: 'screen' });
    await page.evaluate(() => document.body.classList.remove('print-delivered'));
  }
});
