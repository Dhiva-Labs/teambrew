import { expect, test, type Page } from '@playwright/test';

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

test('profile menu, profile editing, top back navigation, and command palette', async ({ page }) => {
  await ensureSetup(page);

  // Open Profile menu from topbar and go to Edit profile.
  await page.getByRole('button', { name: /Profile menu for/ }).click();
  await expect(page.getByRole('menu', { name: 'Account menu' })).toBeVisible();
  await page.getByRole('menuitem', { name: 'Edit profile' }).click();

  await expect(page.getByRole('heading', { level: 1, name: 'My Profile' })).toBeVisible();

  // Edit name, email, and avatar colour.
  const nameInput = page.getByLabel('Display name');
  const origName = await nameInput.inputValue();
  await nameInput.fill('Asha R. Patel');
  await page.getByLabel('Email address').fill('asha@northwind.test');
  await page.getByRole('button', { name: 'Save changes' }).click();

  await expect(page.getByRole('status').filter({ hasText: 'Profile updated' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Profile menu for Asha R. Patel' })).toBeVisible();

  // Profile is a section of Settings, with the same sub-navigation as the rest.
  await expect(page).toHaveURL(/\/settings\/profile$/);
  const nav = page.getByRole('navigation', { name: 'Settings' });
  await expect(nav.getByRole('link', { name: 'Profile' })).toHaveAttribute('aria-current', 'page');

  // Connections: Google Calendar is a card here, not a page of its own.
  await nav.getByRole('link', { name: 'Connections' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Connections' })).toBeVisible();
  await expect(page.getByRole('region', { name: 'Google Calendar' })).toBeVisible();

  // Command palette opens and navigates to Where this workspace lives.
  await page.getByRole('button', { name: 'Quick jump' }).click();
  const cmdDialog = page.getByRole('dialog', { name: 'Quick jump' });
  await expect(cmdDialog).toBeVisible();
  await cmdDialog.getByLabel('Search commands').fill('Where this workspace');
  await cmdDialog.getByRole('option', { name: /Where this workspace lives/ }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Where this workspace lives' })).toBeVisible();

  // Topbar Go back button returns to Connections.
  await page.getByRole('button', { name: 'Go back' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Connections' })).toBeVisible();

  // Restore original name so later tests see a clean state.
  await nav.getByRole('link', { name: 'Profile' }).click();
  await page.getByLabel('Display name').fill(origName);
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect(page.getByRole('button', { name: `Profile menu for ${origName}` })).toBeVisible();
});
