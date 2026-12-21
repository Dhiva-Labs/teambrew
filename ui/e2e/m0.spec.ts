import { expect, request, test, type Page } from '@playwright/test';

// M0's "You try it": make a project and a few tasks, and see every change
// in History, with old and new values. Each browser makes its own projects.

const B = (name: string) => ({ chromium: 'C', firefox: 'F', webkit: 'K' })[name] ?? 'X';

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

async function newProject(page: Page, name: string, key: string) {
  await page.getByRole('button', { name: 'New project' }).first().click();
  const dialog = page.getByRole('dialog', { name: 'New project' });
  await dialog.getByLabel('Name').fill(name);
  await dialog.getByLabel(/^Key/).fill(key);
  await dialog.getByRole('button', { name: 'Create project' }).click();
  await expect(page.getByRole('heading', { level: 1, name })).toBeVisible();
}

const tabs = (page: Page) => page.getByRole('navigation', { name: 'Project views' });

async function addTask(page: Page, title: string) {
  await page.getByLabel('New task title').fill(title);
  await page.getByLabel('New task title').press('Enter');
  await expect(page.getByRole('link', { name: title, exact: true })).toBeVisible();
}

test('projects, tasks and every change in History', async ({ page, browserName }) => {
  const b = B(browserName);
  await ensureSetup(page);
  await newProject(page, `Website relaunch ${b}`, `WEB${b}`);
  await addTask(page, 'Content audit');
  await addTask(page, 'Wireframes');

  // Open the task and change it.
  await page.getByRole('link', { name: 'Content audit', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'History' })).toBeVisible();
  const title = page.getByLabel('Title', { exact: true });
  await title.fill('Content audit, every page');
  await title.press('Enter');
  await page.getByLabel('Planned start', { exact: true }).fill('2026-12-07');
  await page.getByLabel('Planned start', { exact: true }).blur();
  await page.getByLabel('Planned end', { exact: true }).fill('2026-12-11');
  await page.getByLabel('Planned end', { exact: true }).blur();
  await page.getByRole('combobox', { name: /^Status/ }).selectOption('done');

  // History shows each change with old and new values.
  const history = page.getByLabel(/^History of /);
  await expect(history.locator('.change', { hasText: 'Title' }).filter({ hasText: 'Content audit, every page' })).toContainText('Content audit');
  await expect(history.locator('.change', { hasText: 'Status' }).filter({ hasText: 'Done' })).toContainText('Planned');
  await expect(history.locator('.change', { hasText: 'Planned end' }).first()).toContainText('11 Dec');
  await expect(history.locator('.change', { hasText: 'Finished' }).first()).toContainText('none');
  await expect(history.locator('.event[data-action="created"]')).toHaveCount(1);

  // A subtask.
  await page.getByLabel('New subtask title').fill('List every page');
  await page.getByRole('button', { name: 'Add subtask' }).click();
  await expect(page.getByRole('region', { name: 'Subtasks' }).getByRole('link', { name: 'List every page' })).toBeVisible();

  // Labels: add one in project settings, then put it on the task.
  await page.getByRole('link', { name: `Website relaunch ${b}` }).first().click();
  await tabs(page).getByRole('link', { name: 'Settings', exact: true }).click();
  await page.getByLabel('New label name').fill('Copy');
  await page.getByRole('button', { name: 'Add label' }).click();
  await expect(page.locator('.label-list')).toContainText('Copy');
  await tabs(page).getByRole('link', { name: 'List', exact: true }).click();
  await page.getByRole('link', { name: 'Content audit, every page' }).click();
  await page.getByRole('button', { name: 'Copy' }).click();
  await expect(page.getByLabel(/^History of /).locator('.change', { hasText: 'Labels' }).first()).toContainText('Copy');

  // The list shows the result date against the plan.
  await page.keyboard.press('Escape');
  const row = page.getByRole('row', { name: /Content audit, every page/ });
  await expect(row).toContainText('11 Dec');
  await expect(page.getByRole('row', { name: /List every page/ })).toBeVisible();

  // A second project, and a move between them shows in both feeds.
  await newProject(page, `Office move ${b}`, `OPS${b}`);
  await page.getByRole('link', { name: `Website relaunch ${b}` }).first().click();
  await page.getByRole('link', { name: 'Wireframes', exact: true }).click();
  await page.getByLabel('Move to another project').selectOption({ label: `OPS${b} Office move ${b}` });
  await page.getByRole('button', { name: /^Move/ }).click();
  await expect(page.locator('.task-title-row')).toContainText(`OPS${b}-1`);
  await page.getByRole('link', { name: 'Project activity' }).click();
  await expect(page.locator('.event[data-action="moved"]')).toHaveCount(1);
  await page.getByRole('link', { name: `Website relaunch ${b}` }).first().click();
  await tabs(page).getByRole('link', { name: 'Activity', exact: true }).click();
  await expect(page.locator('.event[data-action="left_project"]')).toHaveCount(1);
  await expect(page.locator('.event[data-action="created"]').first()).toBeVisible();

  // Delete and restore are logged too.
  await tabs(page).getByRole('link', { name: 'List', exact: true }).click();
  await page.getByRole('link', { name: 'List every page' }).click();
  await page.getByRole('button', { name: 'Delete task' }).click();
  await expect(page.getByRole('button', { name: 'Restore task' })).toBeVisible();
  await page.getByRole('button', { name: 'Restore task' }).click();
  await expect(page.getByLabel(/^History of /).locator('.event[data-action="restored"]')).toHaveCount(1);
  await expect(page.getByLabel(/^History of /).locator('.event[data-action="deleted"]')).toHaveCount(1);
});

test('themes and the first keyboard shortcuts', async ({ page, browserName }) => {
  const b = B(browserName);
  await ensureSetup(page);
  await page.goto(`/p/WEB${b}`);
  await expect(page.getByRole('heading', { level: 1, name: `Website relaunch ${b}` })).toBeVisible();
  const before = await page.locator('html').getAttribute('data-theme');
  await page.locator('body').press('Shift+T');
  await expect(page.locator('html')).not.toHaveAttribute('data-theme', before ?? '');
  await page.locator('body').press('?');
  await expect(page.getByRole('dialog', { name: 'Keyboard shortcuts' })).toBeVisible();
  await page.keyboard.press('Escape');
  await page.locator('body').press('n');
  await expect(page.getByLabel('New task title')).toBeFocused();
  await page.locator('body').click({ position: { x: 5, y: 5 } });
  await page.locator('body').press('g');
  await page.locator('body').press('a');
  await expect(page).toHaveURL(new RegExp(`/p/WEB${b}/activity$`));
});

test('the listener refuses callers without the launch secret', async ({ baseURL }) => {
  const bare = await request.newContext({ baseURL, extraHTTPHeaders: {} });
  expect((await bare.get('/api/state')).status()).toBe(401);
  expect((await bare.get('/')).status()).toBe(401);
  expect((await bare.get('/healthz')).status()).toBe(200);
  const secret = { 'x-crewline-launch': process.env.CREWLINE_E2E_SECRET! };
  const evil = await request.newContext({ baseURL, extraHTTPHeaders: { ...secret, Origin: 'http://evil.example' } });
  expect((await evil.get('/api/state')).status()).toBe(403);
  const port = new URL(baseURL!).port;
  const rebind = await request.newContext({ baseURL: `http://localhost:${port}`, extraHTTPHeaders: secret });
  expect((await rebind.get('/api/state')).status()).toBe(421);
});
