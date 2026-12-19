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

  // Top "Back to Settings" pill works and leads to Settings with Profile banner & Connection cards.
  await page.getByRole('link', { name: 'Back to Settings' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Settings' })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Edit profile' })).toBeVisible();

  // Settings -> Calendar has top Back to Settings pill.
  await page.getByRole('link', { name: /Calendar feeds and Google Calendar/ }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Calendar' })).toBeVisible();
  await page.getByRole('link', { name: 'Back to Settings' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Settings' })).toBeVisible();

  // Command palette opens and navigates to Where this workspace lives.
  await page.getByRole('button', { name: 'Quick jump' }).click();
  const cmdDialog = page.getByRole('dialog', { name: 'Quick jump' });
  await expect(cmdDialog).toBeVisible();
  await cmdDialog.getByLabel('Search commands').fill('Where this workspace');
  await cmdDialog.getByRole('option', { name: /Where this workspace lives/ }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Where this workspace lives' })).toBeVisible();

  // Topbar Go back button returns to Settings.
  await page.getByRole('button', { name: 'Go back' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Settings' })).toBeVisible();

  // Restore original name so later tests see a clean state.
  await page.getByRole('link', { name: 'Edit profile' }).click();
  await page.getByLabel('Display name').fill(origName);
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect(page.getByRole('button', { name: `Profile menu for ${origName}` })).toBeVisible();
});
