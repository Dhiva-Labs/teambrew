import { expect, test, type Page } from '@playwright/test';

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

/** A project to open views in (made once per run). */
async function ensureProject(page: Page): Promise<string> {
  const origin = new URL(page.url()).origin;
  const list = (await (await page.request.get('/api/projects')).json()) as { key: string }[];
  if (!list.some((p) => p.key === 'HLP')) {
    const res = await page.request.post('/api/projects', { data: { key: 'HLP', name: 'Help tour' }, headers: { Origin: origin } });
    expect(res.ok()).toBeTruthy();
  }
  return 'HLP';
}

test('Help centre: opens from the sidebar, the profile menu and F1, and search finds an article', async ({ page }) => {
  await ensureSetup(page);

  // The sidebar link.
  await page.getByRole('navigation', { name: 'Workspace' }).getByRole('link', { name: /^Help/ }).click();
  await expect(page).toHaveURL(/\/help$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Help centre' })).toBeVisible();
  await expect(page.getByRole('link', { name: /Getting started/ })).toBeVisible();

  // Search finds an article by a word in its body, and opens it.
  const search = page.getByRole('searchbox', { name: 'Search help' });
  await search.fill('restic');
  const results = page.getByRole('list', { name: 'Search results' });
  await expect(results.getByRole('link', { name: /Backups and restore/ })).toBeVisible();
  await results.getByRole('link', { name: /Backups and restore/ }).click();
  await expect(page).toHaveURL(/\/help\/backups-and-restore$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Backups and restore' })).toBeVisible();
  await expect(page.locator('.topbar-crumbs')).toContainText('Backups and restore');

  // Nothing matches: a plain message, not an empty page.
  await search.fill('zzqx nothing');
  await expect(page.getByText('No article matches "zzqx nothing".')).toBeVisible();

  // Links between articles stay in the app; a direct visit works too.
  await page.goto('/help/faq');
  await expect(page.getByRole('heading', { level: 1, name: 'Frequently asked questions' })).toBeVisible();
  await page.locator('.help-article-body').getByRole('link', { name: 'History, Audit and undo' }).first().click();
  await expect(page).toHaveURL(/\/help\/history-and-undo$/);

  // Unbuilt features are marked.
  await page.goto('/help/whats-new');
  await expect(page.locator('.help-soon').first()).toHaveText('Coming soon');

  // The shortcuts article is the live list.
  await page.goto('/help/keyboard-shortcuts');
  await expect(page.locator('.help-article-body')).toContainText('Quick jump to any project, page, or action');

  // The profile menu, and F1 from anywhere.
  await page.goto('/my-work');
  await page.getByRole('button', { name: /^Profile menu for/ }).click();
  await page.getByRole('menuitem', { name: /Help centre/ }).click();
  await expect(page).toHaveURL(/\/help$/);
  await page.goto('/people');
  await page.locator('body').press('F1');
  await expect(page).toHaveURL(/\/help$/);

  // Ctrl+K finds articles too.
  await page.goto('/my-work');
  await page.locator('body').press('Control+k');
  await page.getByRole('textbox', { name: 'Search commands' }).fill('Help: calendar');
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/\/help\/calendar-feeds$/);
});

test('Every article renders cleanly: no markup left over', async ({ page }) => {
  await ensureSetup(page);
  await page.goto('/help');
  const library = page.locator('.help-groups');
  await expect(library).toBeVisible();
  const leftover = /`|\{\{|\}\}|\[\[|\]\(|\*\*/;
  expect(await library.innerText()).not.toMatch(leftover);
  const slugs = await page.locator('.help-card').evaluateAll((as) => as.map((a) => (a as HTMLAnchorElement).pathname));
  expect(slugs.length).toBeGreaterThanOrEqual(20);
  for (const path of slugs) {
    await page.goto(path);
    const body = page.locator('.help-article');
    await expect(body.getByRole('heading', { level: 1 })).toBeVisible();
    const text = await body.innerText();
    expect(text, path).not.toMatch(leftover);
    expect(text, path).not.toMatch(/^\s*[-*] /m);
  }
});

test('Contextual help: the ? button opens the article for the page in a side panel', async ({ page }) => {
  await ensureSetup(page);
  const key = await ensureProject(page);

  const cases: [string, string][] = [
    [`/p/${key}/board`, 'Board, List, Timeline and Calendar'],
    [`/p/${key}/timeline`, 'Dependencies and auto-schedule'],
    ['/people', 'People and assigning'],
    ['/reports', 'Reports and exports'],
    ['/settings/backups', 'Backups and restore'],
    ['/settings/claude', 'Connecting Claude'],
    ['/settings/access', 'Roles and permissions'],
  ];
  for (const [path, title] of cases) {
    await page.goto(path);
    await page.getByRole('button', { name: 'Help for this page' }).click();
    const panel = page.getByRole('dialog', { name: title });
    await expect(panel).toBeVisible();
    await expect(page.getByRole('button', { name: 'Close help' })).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(panel).toBeHidden();
    await expect(page.getByRole('button', { name: 'Help for this page' })).toBeFocused();
  }

  // A link to another article swaps the panel; an in-app link closes it and goes there.
  await page.goto('/people');
  await page.getByRole('button', { name: 'Help for this page' }).click();
  const panel = page.getByRole('dialog', { name: 'People and assigning' });
  await panel.getByRole('link', { name: 'Roles and permissions' }).first().click();
  await expect(page.getByRole('dialog', { name: 'Roles and permissions' })).toBeVisible();
  await page.getByRole('dialog', { name: 'Roles and permissions' }).getByRole('link', { name: 'Settings → People & access' }).first().click();
  await expect(page).toHaveURL(/\/settings\/access$/);
  await expect(page.getByRole('dialog', { name: 'Roles and permissions' })).toBeHidden();

  // Esc on a task page closes the panel only; it doesn't also leave the task.
  const origin = new URL(page.url()).origin;
  const project = ((await (await page.request.get('/api/projects')).json()) as { id: string; key: string }[]).find((p) => p.key === key)!;
  const made = await page.request.post(`/api/projects/${project.id}/tasks`, { data: { title: 'Read the help' }, headers: { Origin: origin } });
  expect(made.ok()).toBeTruthy();
  const task = (await made.json()) as { key: string };
  await page.goto(`/t/${task.key}`);
  await page.getByRole('button', { name: 'Help for this page' }).click();
  await expect(page.getByRole('dialog', { name: 'Projects and tasks' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog', { name: 'Projects and tasks' })).toBeHidden();
  await expect(page).toHaveURL(new RegExp(`/t/${task.key}$`));

  // Shift+F1 opens the panel from the keyboard.
  await page.goto('/my-work');
  await page.locator('body').press('Shift+F1');
  await expect(page.getByRole('dialog', { name: 'My Work and notifications' })).toBeVisible();
});

test('Tips: one per screen, dismissed for good, and the Settings switch', async ({ page }) => {
  await ensureSetup(page);
  await page.evaluate(() => {
    localStorage.removeItem('crewline.help.tipsSeen');
    localStorage.removeItem('crewline.help.tipsOff');
  });
  const tip = page.getByRole('note', { name: 'Tip' });

  // My Work shows its tip; Got it dismisses it, and it stays dismissed after a reload.
  await page.goto('/my-work');
  await expect(tip).toContainText('My Work lists your open tasks');
  await expect(tip).toHaveCount(1);
  await tip.getByRole('button', { name: 'Got it' }).click();
  await expect(tip).toBeHidden();
  await page.reload();
  await expect(page.getByRole('heading', { level: 1, name: 'My Work' })).toBeVisible();
  await expect(tip).toBeHidden();

  // Leaving a screen counts as having seen its tip.
  await page.goto('/people');
  await expect(tip).toContainText('Add the people you plan for');
  await page.getByRole('navigation', { name: 'Workspace' }).getByRole('link', { name: 'Reports' }).click();
  await expect(tip).toContainText('Last week');
  await page.getByRole('navigation', { name: 'Workspace' }).getByRole('link', { name: 'People' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'People' })).toBeVisible();
  await expect(tip).toBeHidden();

  // "Don't show tips" turns them all off, and Settings shows the switch off.
  await page.goto('/workload');
  await tip.getByRole('button', { name: "Don't show tips" }).click();
  await expect(tip).toBeHidden();
  await page.goto('/portfolio');
  await expect(page.getByRole('heading', { level: 1, name: 'Portfolio' })).toBeVisible();
  await expect(tip).toBeHidden();
  await page.goto('/settings/appearance');
  const show = page.getByRole('checkbox', { name: /Show tips/ });
  await expect(show).not.toBeChecked();

  // Show all tips again brings them back.
  await page.getByRole('button', { name: 'Show all tips again' }).click();
  await expect(show).toBeChecked();
  await page.goto('/my-work');
  await expect(tip).toContainText('My Work lists your open tasks');
});
