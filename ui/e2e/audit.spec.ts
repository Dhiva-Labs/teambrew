import { expect, test, type Page } from '@playwright/test';

// The Audit page: the activity timeline (a day's bar filters the log, and
// its count matches the list), filter chips, Undone, grouped rows with the
// side panel's Revert, and saved filters. With TEAMBREW_SHOTS set, saves
// screenshots of Audit, light and dark, at 1440x900.

const B = (name: string) => ({ chromium: 'C', firefox: 'F', webkit: 'K' })[name] ?? 'X';
const SHOTS = process.env.TEAMBREW_SHOTS;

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

function today(): string {
  const d = new Date();
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

test('the audit timeline, chips, Undone, grouped rows with Revert, and saved filters', async ({ page, browserName }) => {
  // A new project each run, so a retry or a repeat starts with an empty log.
  const K = `AU${B(browserName)}${Math.random().toString(36).slice(2, 5).toUpperCase().replace(/[^A-Z0-9]/g, 'X')}`;
  await page.setViewportSize({ width: 1440, height: 900 });
  await ensureSetup(page);
  const origin = new URL(page.url()).origin;
  const headers = { Origin: origin };
  const projects = await (await page.request.get('/api/projects')).json();
  let project = projects.find((p: { key: string }) => p.key === K);
  if (!project) project = await (await page.request.post('/api/projects', { data: { key: K, name: 'Poster run' }, headers })).json();
  const t = await (await page.request.post(`/api/projects/${project.id}/tasks`, { data: { title: 'Print the posters' }, headers })).json();
  await page.request.patch(`/api/tasks/${t.id}`, { data: { priority: 'high' }, headers });
  await page.request.patch(`/api/tasks/${t.id}`, { data: { title: 'Print the big posters' }, headers });

  await page.goto(`/audit?project=${project.id}`);
  const timeline = page.getByRole('figure', { name: 'Activity per day' });
  await expect(timeline).toBeVisible();
  // Grouped by batch: one row each, the changes as chips.
  const log = page.getByRole('region', { name: 'Audit log' });
  const prio = log.locator('.batch-row[data-action="updated"]', { hasText: 'High' });
  await expect(prio.locator('.chip-change')).toHaveText(/^Priority\s*Normal\s*→\s*to\s*High$/);
  await expect(page.getByRole('group', { name: 'Active filters' })).toContainText(`Project: ${K}`);

  // Today's bar filters the log to today; its count is the list's.
  const bar = timeline.locator('[data-i]').last();
  await expect(bar).toHaveAttribute('aria-label', /^.+: By people \d+, By AI 0; total (\d+)/);
  const total = Number(/total (\d+)/.exec((await bar.getAttribute('aria-label')) ?? '')?.[1]);
  expect(total).toBeGreaterThanOrEqual(4);
  await bar.focus();
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(new RegExp(`from=${today()}&to=${today()}`));
  await expect(page.getByRole('group', { name: 'Active filters' })).toContainText(`Day: ${today()}`);
  await expect(page.locator('.log-head')).toContainText(`${total} event${total === 1 ? '' : 's'}`);
  await expect(timeline.locator('.chart-col.picked')).toHaveCount(1);
  await expect(timeline.locator('.chart-col.picked')).toHaveAttribute('aria-label', /selected/);
  // Choosing it again, or the chip's x, shows every day.
  await page.getByRole('button', { name: `Remove filter Day: ${today()}` }).click();
  await expect(page).not.toHaveURL(/from=/);

  // The side panel: the event in full, and Revert.
  await prio.getByRole('button', { name: 'Details and revert' }).click();
  const panel = page.getByRole('complementary', { name: 'Event details' });
  await expect(panel).toBeFocused();
  await panel.getByRole('button', { name: /^Revert event \d+$/ }).click();
  await expect.poll(async () => (await (await page.request.get(`/api/tasks/${t.id}`)).json()).priority).toBe('normal');
  await page.keyboard.press('Escape');
  await expect(panel).toBeHidden();

  // Undone: the reverted change and the revert, and nothing else.
  await page.getByLabel('Undone').check();
  await expect(page).toHaveURL(/undone=1/);
  await expect(log.locator('.batch-row')).toHaveCount(2);
  await expect(log.locator('.batch-row .tag-undone')).toHaveCount(1);
  await expect(log.locator('.batch-row[data-action="reverted"]')).toHaveCount(1);
  const exp = await page.request.get(`/api/events/export?format=jsonl&undone=1&project=${project.id}`);
  expect((await exp.text()).trim().split('\n')).toHaveLength(2);

  // Saved filters stay on this computer.
  await page.getByRole('button', { name: 'Save this filter' }).click();
  await page.getByLabel('Name for this filter').fill(`Undone in ${K}`);
  await page.getByRole('button', { name: 'Save', exact: true }).click();
  await page.getByRole('button', { name: 'Clear filters' }).click();
  await expect(page).not.toHaveURL(/undone=1/);
  await page.getByLabel('Saved filters').selectOption(`Undone in ${K}`);
  await expect(page).toHaveURL(/undone=1/);
  await expect(log.locator('.batch-row')).toHaveCount(2);
  await page.getByRole('button', { name: `Forget "Undone in ${K}"` }).click();
  await expect(page.getByLabel('Saved filters')).toHaveCount(0);

  // Every event, as before.
  await page.getByRole('radio', { name: 'Every event' }).click();
  await expect(page.getByLabel('Audit log').locator('.event[data-action="reverted"]')).toHaveCount(1);
  await page.getByRole('radio', { name: 'By batch' }).click();

  if (SHOTS) {
    // A little more history to look at.
    for (const [title, prio] of [['Book the hall', 'high'], ['Order chairs', 'low'], ['Send invites', 'urgent']]) {
      const n = await (await page.request.post(`/api/projects/${project.id}/tasks`, { data: { title }, headers })).json();
      await page.request.patch(`/api/tasks/${n.id}`, { data: { priority: prio, planned_end: today() }, headers });
    }
    await page.getByRole('button', { name: 'Clear filters' }).click();
    await expect(log.locator('.batch-row').first()).toBeVisible();
    await log.locator('.batch-row[data-action="updated"]', { hasText: 'Title' }).first().getByRole('button', { name: 'Details and revert' }).click();
    await page.mouse.move(2, 890);
    await page.evaluate(() => {
      let s: HTMLElement | null = document.querySelector('.view');
      while (s && !/(auto|scroll)/.test(getComputedStyle(s).overflowY)) s = s.parentElement;
      (s ?? (document.scrollingElement as HTMLElement)).scrollTop = 0;
    });
    for (const theme of ['light', 'dark'] as const) {
      await page.evaluate((th) => {
        document.documentElement.dataset.theme = th;
      }, theme);
      await page.waitForTimeout(150);
      await page.screenshot({ path: `${SHOTS}/audit-${theme}.png` });
    }
    await page.evaluate(() => {
      document.documentElement.dataset.theme = 'light';
    });
  }
});
