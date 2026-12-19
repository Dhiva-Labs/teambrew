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
  await expect(shell).toBeVisible();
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
