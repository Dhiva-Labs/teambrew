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

const SECTIONS: [string, string, string][] = [
  ['Profile', 'profile', 'My Profile'],
  ['Appearance', 'appearance', 'Appearance'],
  ['Notifications', 'notifications', 'Notifications'],
  ['Keyboard shortcuts', 'shortcuts', 'Keyboard shortcuts'],
  ['Workspace', 'workspace', 'Workspace'],
  ['Holidays', 'holidays', 'Holidays and working days'],
  ['Connections', 'connections', 'Connections'],
  ['Where it lives', 'where', 'Where this workspace lives'],
  ['People & access', 'access', 'People and access'],
  ['Backups & data', 'backups', 'Backups and data'],
  ['Claude', 'claude', 'Connect Claude'],
  ['Advanced', 'advanced', 'Advanced'],
];

test('Settings: a sub-navigation, one section at a time, deep links and the keyboard', async ({ page }) => {
  await ensureSetup(page);
  await page.getByRole('navigation', { name: 'Workspace' }).getByRole('link', { name: 'Settings' }).click();
  await expect(page).toHaveURL(/\/settings\/profile$/);
  const nav = page.getByRole('navigation', { name: 'Settings' });

  // Every section is one click away, at its own address, under the same navigation.
  for (const [link, path, title] of SECTIONS) {
    await nav.getByRole('link', { name: new RegExp(`^${link.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}`) }).click();
    await expect(page).toHaveURL(new RegExp(`/settings/${path}$`));
    await expect(page.getByRole('heading', { level: 1, name: title })).toBeVisible();
    await expect(nav.getByRole('link', { name: new RegExp(`^${link.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}`) })).toHaveAttribute('aria-current', 'page');
    await expect(page.locator('.topbar-crumbs')).toContainText(title === 'My Profile' ? 'Profile' : title);
  }

  // A deep link opens its section; old addresses land in their new home.
  await page.goto('/settings/holidays');
  await expect(page.getByRole('heading', { level: 1, name: 'Holidays and working days' })).toBeVisible();
  await page.goto('/settings/sharing');
  await expect(page.getByRole('heading', { level: 1, name: 'Connections' })).toBeVisible();
  await expect(page.getByRole('region', { name: 'Sharing on my network' }).getByRole('button', { name: 'Hide details for Sharing on my network' })).toBeVisible();
  await page.goto('/where');
  await expect(page).toHaveURL(/\/settings\/where$/);

  // Up and Down move through the sections.
  await page.goto('/settings/appearance');
  await nav.getByRole('link', { name: 'Appearance' }).focus();
  await page.keyboard.press('ArrowDown');
  await expect(nav.getByRole('link', { name: 'Notifications' })).toBeFocused();
  await page.keyboard.press('End');
  await expect(nav.getByRole('link', { name: 'Advanced' })).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('heading', { level: 1, name: 'Advanced' })).toBeVisible();

  // Appearance: the theme cards set the theme.
  await page.goto('/settings/appearance');
  await page.getByRole('radio', { name: /^Dark/ }).click();
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
  await page.getByRole('radio', { name: /^Light/ }).click();
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');
  await page.getByRole('radio', { name: /^Same as this computer/ }).click();

  // Keyboard shortcuts: grouped, and searchable.
  await page.goto('/settings/shortcuts');
  await expect(page.getByRole('region', { name: 'Moving around' })).toBeVisible();
  await page.getByLabel('Search shortcuts').fill('project');
  await expect(page.getByRole('region', { name: 'Anywhere' })).toContainText('Quick jump to any project');
  await expect(page.getByRole('region', { name: 'Tasks and the List' })).toContainText('New task in this project');
  await expect(page.getByRole('row', { name: /Next \/ previous task/ })).toHaveCount(0);

  // Connections: each card has a status pill and one primary action.
  await page.goto('/settings/connections');
  for (const name of ['Google Calendar', 'Google Drive', 'Calendar feeds (.ics)', 'Sharing on my network', 'Team server and sync', 'Connect Claude']) {
    const card = page.getByRole('region', { name, exact: true });
    await expect(card).toBeVisible();
    await expect(card.locator('.conn-pill')).toHaveCount(1);
  }
  const team = page.getByRole('region', { name: 'Team server and sync', exact: true });
  await team.getByRole('button', { name: 'More actions for Team server and sync' }).click();
  await team.getByRole('menuitem', { name: 'Join a team…' }).click();
  await expect(page.getByRole('dialog')).toBeVisible();
  await page.keyboard.press('Escape');

  // A narrow window: the sub-navigation becomes a row, and nothing spills sideways.
  await page.setViewportSize({ width: 760, height: 800 });
  await page.goto('/settings/connections');
  await expect(nav).toBeVisible();
  const spill = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(spill).toBeLessThanOrEqual(0);
});

test('Settings: the owner renames the workspace, sets its timezone, and sets their own', async ({ page }) => {
  await ensureSetup(page);
  await page.goto('/settings/workspace');
  const form = page.getByRole('form', { name: 'Workspace name and timezone' });
  const name = form.getByLabel('Workspace name');
  const before = await name.inputValue();
  const tzBefore = await form.getByLabel('Workspace timezone').inputValue();
  const save = form.getByRole('button', { name: 'Save workspace' });
  await expect(save).toBeDisabled();

  await name.fill('Northwind Studio Renamed');
  await form.getByLabel('Workspace timezone').selectOption('America/New_York');
  await save.click();
  await expect(page.getByText('Workspace updated')).toBeVisible();
  await expect(form.getByLabel('Workspace name')).toHaveValue('Northwind Studio Renamed');
  await expect(form.getByLabel('Workspace timezone')).toHaveValue('America/New_York');

  // The person's own timezone, on Profile.
  await page.goto('/settings/profile');
  const mine = page.getByLabel('Your timezone');
  await expect(mine).toBeEnabled();
  await mine.selectOption('Europe/Berlin');
  await page.getByRole('button', { name: 'Save timezone' }).click();
  await expect(page.getByText('Timezone updated')).toBeVisible();
  await page.reload();
  await expect(page.getByLabel('Your timezone')).toHaveValue('Europe/Berlin');
  await page.getByLabel('Your timezone').selectOption('');
  await page.getByRole('button', { name: 'Save timezone' }).click();
  await expect(page.getByText('Timezone updated')).toBeVisible();

  // Put the workspace back for the other specs.
  await page.goto('/settings/workspace');
  await form.getByLabel('Workspace name').fill(before);
  await form.getByLabel('Workspace timezone').selectOption(tzBefore);
  await form.getByRole('button', { name: 'Save workspace' }).click();
  await expect(form.getByLabel('Workspace name')).toHaveValue(before);
});
