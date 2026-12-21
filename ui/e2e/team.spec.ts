import { expect, test, type Page } from '@playwright/test';

// The team slice: people, assigning, watchers, comments, notifications,
// My Work, the Board, List filters, live updates, audit and revert. Each
// browser makes its own projects and people.

// One letter per browser, and a digit per repeat (--repeat-each), so runs
// in one data folder never reuse a project key.
const B = (name: string, repeat = 0) =>
  (({ chromium: 'C', firefox: 'F', webkit: 'K' })[name] ?? 'X') + (repeat ? String(repeat) : '');

function day(offset: number): string {
  const d = new Date();
  d.setDate(d.getDate() + offset);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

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

async function addTask(page: Page, title: string) {
  await page.getByLabel('New task title').fill(title);
  await page.getByLabel('New task title').press('Enter');
  await expect(page.getByRole('link', { name: title, exact: true })).toBeVisible();
}

const tabs = (page: Page) => page.getByRole('navigation', { name: 'Project views' });
const history = (page: Page) => page.getByLabel(/^History of /);

test('people, assigning, watching and comments with mentions', async ({ page, browserName }, info) => {
  const b = B(browserName, info.repeatEachIndex);
  await ensureSetup(page);

  // People without sign-in.
  await page.getByRole('navigation', { name: 'Workspace' }).getByRole('link', { name: 'People' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'People' })).toBeVisible();
  await page.getByRole('button', { name: 'Add person' }).click();
  const form = page.getByRole('form', { name: 'Add a person' });
  await form.getByLabel('Name').fill(`Mei Chen ${b}`);
  await form.getByLabel('Email (optional)').fill(`mei-${b}@example.com`);
  await form.getByRole('button', { name: 'Add person' }).click();
  const list = page.getByRole('list', { name: 'People' });
  await expect(list).toContainText(`Mei Chen ${b}`);
  await expect(list).toContainText(`mei-${b}@example.com`);
  await page.getByRole('button', { name: `Edit Mei Chen ${b}` }).click();
  await page.getByRole('form', { name: `Edit Mei Chen ${b}` }).getByLabel('Name').fill(`Mei Chen-Li ${b}`);
  await page.getByRole('button', { name: 'Save' }).click();
  await expect(list).toContainText(`Mei Chen-Li ${b}`);
  await expect(list).toContainText('No sign-in');

  // Assign inline in the List.
  await newProject(page, `Team test ${b}`, `TM${b}`);
  await addTask(page, 'Wireframes');
  await addTask(page, 'Sitemap');
  await page.getByLabel(`Assignee of TM${b}-1`).selectOption({ label: `Mei Chen-Li ${b}` });
  await page.getByLabel(`Assignee of TM${b}-2`).selectOption({ label: 'Asha Rao' });

  // Filters live in the URL and survive a reload.
  await page.getByLabel('Filter by assignee').selectOption('me');
  await expect(page).toHaveURL(/assignee=me/);
  await expect(page.getByRole('link', { name: 'Sitemap', exact: true })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Wireframes', exact: true })).toHaveCount(0);
  await page.reload();
  await expect(page.getByLabel('Filter by assignee')).toHaveValue('me');
  await expect(page.getByRole('link', { name: 'Wireframes', exact: true })).toHaveCount(0);
  await page.getByRole('button', { name: 'Clear filters' }).click();
  await page.getByLabel('Search tasks').fill('wire');
  await expect(page).toHaveURL(/q=wire/);
  await expect(page.getByRole('link', { name: 'Sitemap', exact: true })).toHaveCount(0);
  // The List tab link drops the query, and the filters follow it.
  await tabs(page).getByRole('link', { name: 'List', exact: true }).click();
  await expect(page.getByLabel('Search tasks')).toHaveValue('');
  await expect(page.getByRole('link', { name: 'Sitemap', exact: true })).toBeVisible();

  // The task page: assignee, watchers and History naming them.
  await page.getByRole('link', { name: 'Wireframes', exact: true }).click();
  await expect(page.getByLabel('Assignee', { exact: true })).toHaveValue(/.+/);
  await page.getByRole('button', { name: 'Watch', exact: true }).click();
  await expect(page.getByRole('list', { name: 'Watchers' })).toContainText('Asha Rao');
  await page.getByLabel('Add a watcher').selectOption({ label: `Mei Chen-Li ${b}` });
  await expect(page.getByRole('list', { name: 'Watchers' })).toContainText(`Mei Chen-Li ${b}`);
  await expect(history(page).locator('.change', { hasText: 'Assignee' }).first()).toContainText(`Mei Chen-Li ${b}`);
  await expect(history(page).locator('.change', { hasText: 'Watchers' }).first()).toContainText(`Mei Chen-Li ${b}`);

  // A comment with markdown and a mention picked from the list.
  const box = page.getByRole('combobox', { name: 'Add a comment' });
  await box.fill('');
  await box.pressSequentially(`@Mei Chen-Li ${b}`);
  await expect(page.getByRole('listbox', { name: 'People to mention' }).getByRole('option', { name: `Mei Chen-Li ${b}` })).toBeVisible();
  await box.press('Enter');
  await box.pressSequentially('the **sitemap** is in, see [the brief](https://example.com/brief) <img src=x onerror=alert(1)> [x](javascript:alert(1)) [d](data:text/html,hi) [https://inner.example](https://example.com/outer)');
  await page.getByRole('button', { name: 'Comment', exact: true }).click();
  const comments = page.locator('.comment-list');
  await expect(comments.locator('strong')).toHaveText('sitemap');
  await expect(comments.locator('.mention')).toHaveText(`@Mei Chen-Li ${b}`);
  const link = comments.getByRole('link', { name: 'the brief' });
  await expect(link).toHaveAttribute('rel', 'noopener noreferrer nofollow');
  await expect(link).toHaveAttribute('href', 'https://example.com/brief');
  await expect(comments.locator('img')).toHaveCount(0);
  await expect(comments).toContainText('<img src=x onerror=alert(1)>');
  // Only http, https and mailto links: other schemes stay plain text, and a
  // link's text never holds another link.
  await expect(comments.locator('a')).toHaveCount(2);
  await expect(comments.locator('a a')).toHaveCount(0);
  await expect(comments.getByRole('link', { name: 'https://inner.example' })).toHaveAttribute('href', 'https://example.com/outer');
  await expect(comments).toContainText('[x](javascript:alert(1))');
  await expect(comments).toContainText('[d](data:text/html,hi)');
  await expect(page.getByRole('heading', { name: /Comments/ })).toContainText('1');
});

test('notifications, My Work and the Board', async ({ page, browserName }, info) => {
  const b = B(browserName, info.repeatEachIndex);
  await ensureSetup(page);
  await newProject(page, `Board test ${b}`, `TB${b}`);
  await addTask(page, 'Sign the lease');
  await addTask(page, 'Book movers');
  await addTask(page, 'Pack the studio');

  // Due tomorrow, assigned to me: a reminder in the bell.
  await page.getByRole('link', { name: 'Book movers', exact: true }).click();
  await page.getByLabel('Assignee', { exact: true }).selectOption({ label: 'Asha Rao' });
  await page.getByLabel('Deadline', { exact: true }).fill(day(1));
  await page.getByLabel('Deadline', { exact: true }).blur();
  const bell = page.getByRole('button', { name: /^Notifications/ });
  await expect(bell).toHaveAccessibleName(/unread/);
  await bell.click();
  const panel = page.getByRole('region', { name: 'Notifications' });
  await expect(panel).toContainText(`TB${b}-2 Book movers is due tomorrow`);
  // Each kind can be turned off.
  await panel.getByRole('button', { name: 'Choose which notifications you get' }).click();
  const overdue = panel.getByLabel('A task of yours is overdue');
  await expect(overdue).toBeChecked();
  await overdue.uncheck();
  await expect(overdue).not.toBeChecked();
  await overdue.check();
  await panel.getByRole('button', { name: 'Mark all read' }).click();
  await expect(bell).toHaveAccessibleName('Notifications');
  await page.keyboard.press('Escape');

  // An overdue one too, then My Work groups them.
  await page.goto(`/t/TB${b}-1`);
  await page.getByLabel('Assignee', { exact: true }).selectOption({ label: 'Asha Rao' });
  await page.getByLabel('Deadline', { exact: true }).fill(day(-2));
  await page.getByLabel('Deadline', { exact: true }).blur();
  await expect(history(page).locator('.change', { hasText: 'Deadline' }).first()).toBeVisible();
  await page.getByRole('navigation', { name: 'Workspace' }).getByRole('link', { name: 'My Work' }).click();
  const overdueGroup = page.getByRole('region', { name: 'Overdue' });
  await expect(overdueGroup).toContainText('Sign the lease');
  await expect(overdueGroup).toContainText('2 days overdue');
  await expect(page.getByRole('region', { name: /^(This week|Later)$/ }).filter({ hasText: 'Book movers' })).toHaveCount(1);

  // The Board: keyboard moves, then a drag.
  await page.goto(`/p/TB${b}`);
  await tabs(page).getByRole('link', { name: 'Board', exact: true }).click();
  const col = (name: string) => page.getByRole('region', { name: new RegExp(`^${name}`) });
  await expect(col('Planned')).toContainText('Pack the studio');
  const card = page.getByRole('listitem', { name: new RegExp(`^TB${b}-3 Pack the studio`) });
  await card.focus();
  await page.keyboard.press('Shift+ArrowRight');
  await expect(col('In progress')).toContainText('Pack the studio');
  await expect(page.getByRole('status').filter({ hasText: 'Moved' })).toContainText(`Moved TB${b}-3 to In progress`);
  await expect(page.getByRole('listitem', { name: new RegExp(`^TB${b}-3 Pack the studio`) })).toBeFocused();
  // Reorder within Planned: Book movers (second) goes to the top.
  const planned = col('Planned').getByRole('listitem');
  await expect(planned.first()).toHaveAccessibleName(new RegExp(`^TB${b}-1 `));
  await page.getByRole('listitem', { name: new RegExp(`^TB${b}-2 Book movers`) }).focus();
  await page.keyboard.press('Shift+ArrowUp');
  await expect(planned.first()).toHaveAccessibleName(new RegExp(`^TB${b}-2 `));
  // Drag Sign the lease to Done.
  await page.getByRole('listitem', { name: new RegExp(`^TB${b}-1 Sign the lease`) }).dragTo(col('Done').locator('ol'));
  await expect(col('Done')).toContainText('Sign the lease');
  // Done tasks leave My Work.
  await page.goto('/my-work');
  await expect(page.getByRole('main')).not.toContainText('Sign the lease');
});

test('revert with the later-change warning, the audit page and export', async ({ page, browserName }, info) => {
  const b = B(browserName, info.repeatEachIndex);
  await ensureSetup(page);
  await newProject(page, `Revert test ${b}`, `RV${b}`);
  await addTask(page, 'Brand review');
  await page.getByRole('link', { name: 'Brand review', exact: true }).click();

  // One event reverted.
  await page.getByRole('combobox', { name: /^Priority/ }).selectOption('high');
  const prio = history(page).locator('.event', { hasText: 'Priority' }).first();
  await expect(prio).toContainText('High');
  await prio.getByRole('button', { name: /^Revert event \d+$/ }).click();
  await expect(page.getByRole('combobox', { name: /^Priority/ })).toHaveValue('normal');
  await expect(history(page).locator('.event[data-action="reverted"]')).toHaveCount(1);

  // A later change: warned first, then "Revert anyway".
  const title = page.getByLabel('Title', { exact: true });
  await title.fill('Brand review, round 1');
  await title.press('Enter');
  await expect(history(page).locator('.change', { hasText: 'Brand review, round 1' })).toHaveCount(1);
  await title.fill('Brand review, round 2');
  await title.press('Enter');
  await expect(history(page).locator('.change', { hasText: 'Brand review, round 2' })).toHaveCount(1);
  const seq = await history(page).locator('.event', { hasText: 'Brand review, round 1' }).filter({ hasNotText: 'round 2' }).getAttribute('data-seq');
  const first = history(page).locator(`.event[data-seq="${seq}"]`);
  await first.getByRole('button', { name: /^Revert event/ }).click();
  const warn = first.getByRole('alert');
  await expect(warn).toContainText('Title has changed since this event');
  await expect(warn).toContainText('Brand review, round 2');
  await warn.getByRole('button', { name: 'Cancel' }).click();
  await expect(title).toHaveValue('Brand review, round 2');
  await first.getByRole('button', { name: /^Revert event/ }).click();
  await first.getByRole('button', { name: 'Revert anyway' }).click();
  await expect(title).toHaveValue('Brand review');

  // Delete, then revert the delete from History.
  await page.getByRole('button', { name: 'Delete task' }).click();
  await expect(page.getByRole('button', { name: 'Restore task' })).toBeVisible();
  await history(page).locator('.event[data-action="deleted"]').getByRole('button', { name: /^Revert event/ }).click();
  await expect(page.getByRole('button', { name: 'Delete task' })).toBeVisible();

  // The audit page, filtered, with reverts and export.
  await page.getByRole('navigation', { name: 'Workspace' }).getByRole('link', { name: 'Audit' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Audit' })).toBeVisible();
  await page.getByLabel('Filter by project').selectOption({ label: `RV${b} Revert test ${b}` });
  await expect(page).toHaveURL(/project=/);
  const log = page.getByLabel('Audit log');
  await expect(log.locator('.event[data-action="reverted"]').first()).toBeVisible();
  await expect(log.locator('.event[data-action="created"]')).toHaveCount(2); // the project and the task
  await page.getByLabel('Filter by type').selectOption('task');
  await expect(log.locator('.event[data-action="created"]')).toHaveCount(1);
  const [csv] = await Promise.all([page.waitForEvent('download'), page.getByRole('button', { name: 'Export CSV' }).click()]);
  expect(csv.suggestedFilename()).toBe('crewline-log.csv');
  const [jl] = await Promise.all([page.waitForEvent('download'), page.getByRole('button', { name: 'Export JSON lines' }).click()]);
  expect(jl.suggestedFilename()).toBe('crewline-log.jsonl');
  const res = await page.request.get(`/api/events/export?format=csv&type=task`);
  expect(res.headers()['content-type']).toContain('text/csv');
  expect(await res.text()).toContain('"reverted"');
  // A failed export says so and saves nothing.
  await page.route('**/api/events/export**', (r) =>
    r.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ error: 'The workspace is not ready' }) }),
  );
  let saved = false;
  const onDownload = () => {
    saved = true;
  };
  page.on('download', onDownload);
  await page.getByRole('button', { name: 'Export CSV' }).click();
  await expect(page.getByRole('alert')).toContainText('The export failed: The workspace is not ready');
  page.off('download', onDownload);
  expect(saved).toBe(false);
  await page.unroute('**/api/events/export**');
  await page.getByLabel('Made by AI').check();
  await expect(page.getByText('No events match these filters.')).toBeVisible();

  // The project's Activity feed has the same filters: by field here.
  await page.goto(`/p/RV${b}/activity`);
  const feed = page.getByLabel(`Revert test ${b} activity`);
  await expect(feed.locator('.event[data-action="created"]').first()).toBeVisible();
  await page.getByLabel('Filter by field').selectOption('priority');
  await expect(page).toHaveURL(/\/activity\?field=priority/);
  await expect(feed.locator('.event')).toHaveCount(3); // created, set high, reverted
  await expect(feed.locator('.event[data-action="updated"]')).toContainText('High');
  await page.reload();
  await expect(page.getByLabel('Filter by field')).toHaveValue('priority');
  await expect(feed.locator('.event')).toHaveCount(3);
});

test('live updates reach other windows without a reload', async ({ page, context, browserName }, info) => {
  const b = B(browserName, info.repeatEachIndex);
  await ensureSetup(page);
  await newProject(page, `Live test ${b}`, `LV${b}`);
  const other = await context.newPage();
  await other.goto(`/p/LV${b}`);
  await expect(other.getByRole('heading', { level: 1, name: `Live test ${b}` })).toBeVisible();
  await expect(other.getByText('No tasks yet.')).toBeVisible();
  // A change in this window...
  await addTask(page, 'Seen elsewhere');
  await expect(other.getByRole('link', { name: 'Seen elsewhere', exact: true })).toBeVisible();
  // ...and one from outside any window (the API, as another client would).
  const project = await (await page.request.get(`/api/projects/LV${b}`)).json();
  const origin = new URL(page.url()).origin;
  const res = await page.request.post(`/api/projects/${project.id}/tasks`, { data: { title: 'From the API' }, headers: { Origin: origin } });
  expect(res.ok()).toBeTruthy();
  await expect(other.getByRole('link', { name: 'From the API', exact: true })).toBeVisible();
  await expect(page.getByRole('link', { name: 'From the API', exact: true })).toBeVisible();
  // The stream says not to buffer it.
  const head = await page.evaluate(async () => {
    const ctl = new AbortController();
    const r = await fetch('/api/events/live', { signal: ctl.signal });
    const h = r.headers.get('x-accel-buffering');
    ctl.abort();
    return h;
  });
  expect(head).toBe('no');
  await other.close();
});

test('a task History reverts its whole batch, other tasks included', async ({ page, browserName }, info) => {
  const b = B(browserName, info.repeatEachIndex);
  await ensureSetup(page);
  await newProject(page, `Batch test ${b}`, `BT${b}`);
  await addTask(page, 'Pricing page');
  await page.getByRole('link', { name: 'Pricing page', exact: true }).click();
  await page.getByLabel('New subtask title').fill('Pricing table');
  await page.getByRole('button', { name: 'Add subtask' }).click();
  await expect(page.getByRole('link', { name: 'Pricing table', exact: true })).toBeVisible();

  // Deleting the parent deletes the subtask in the same batch. The parent's
  // History shows only its own event, and says what else the batch did.
  await page.getByRole('button', { name: 'Delete task and its subtasks' }).click();
  await expect(page.getByRole('button', { name: 'Restore task' })).toBeVisible();
  const deleted = history(page).locator('.event[data-action="deleted"]');
  await expect(deleted.locator('.same-batch')).toContainText(`BT${b}-2`);
  await expect(deleted.locator('.same-batch')).toContainText('Pricing table');
  await deleted.getByRole('button', { name: 'Revert batch' }).click();
  await expect(page.getByRole('button', { name: 'Delete task and its subtasks' })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Pricing table', exact: true })).toBeVisible();
  // Two restored events, in one new batch; the log was only added to.
  const restored = history(page).locator('.event[data-action="restored"]');
  await expect(restored).toHaveCount(1);
  await expect(restored.locator('.same-batch')).toContainText('Pricing table');
  await expect(history(page).locator('.event[data-action="deleted"]')).toHaveCount(1);

  // Undoing the parent's creation would delete the subtask made after it:
  // named first, and nothing changes on Cancel.
  const created = history(page).locator('.event[data-action="created"]');
  await created.getByRole('button', { name: /^Revert event \d+$/ }).click();
  const warn = created.getByRole('alert');
  await expect(warn).toContainText(`BT${b}-2 Pricing table is a subtask of this task`);
  await expect(warn).toContainText('Reverting deletes it too.');
  await warn.getByRole('button', { name: 'Cancel' }).click();
  await expect(page.getByRole('link', { name: 'Pricing table', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Delete task and its subtasks' })).toBeVisible();
});

test('older log pages stay when anything changes', async ({ page, browserName }, info) => {
  const b = B(browserName, info.repeatEachIndex);
  await ensureSetup(page);
  await newProject(page, `Log test ${b}`, `LG${b}`);
  const project = await (await page.request.get(`/api/projects/LG${b}`)).json();
  const origin = new URL(page.url()).origin;
  const post = async (title: string) => {
    const res = await page.request.post(`/api/projects/${project.id}/tasks`, { data: { title }, headers: { Origin: origin } });
    expect(res.ok()).toBeTruthy();
  };
  for (let i = 1; i <= 105; i++) await post(`Row ${i}`);
  await page.goto(`/p/LG${b}/activity`);
  const feed = page.getByLabel(`Log test ${b} activity`);
  const rows = feed.locator('.event');
  await expect(rows).toHaveCount(100);
  await page.getByRole('button', { name: 'Show older events' }).click();
  await expect(rows).toHaveCount(106); // the project and 105 tasks
  await expect(page.getByRole('button', { name: 'Show older events' })).toHaveCount(0);
  // A change from outside this window: it arrives on top, and the older
  // pages are still there.
  await post('Late arrival');
  await expect(feed.locator('.event', { hasText: 'Late arrival' })).toBeVisible();
  await expect(rows).toHaveCount(107);
});

test.describe('the log in a time zone whose day is not UTC\'s', () => {
  // Kiritimati (UTC+14) is a day ahead of UTC from 10:00 UTC; UTC-12 is a
  // day behind before 12:00 UTC. Either way the browser's today is not UTC's.
  test.use({ timezoneId: new Date().getUTCHours() >= 10 ? 'Pacific/Kiritimati' : 'Etc/GMT+12' });

  test('From and To are the days the log is grouped under', async ({ page, browserName }, info) => {
    const b = B(browserName, info.repeatEachIndex);
    await ensureSetup(page);
    await newProject(page, `Day test ${b}`, `DY${b}`);
    const [today, yesterday] = await page.evaluate(() => {
      const iso = (d: Date) =>
        `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
      const d = new Date();
      return [iso(d), iso(new Date(d.getFullYear(), d.getMonth(), d.getDate() - 1))];
    });
    expect(today).not.toBe(new Date().toISOString().slice(0, 10));
    await page.goto(`/p/DY${b}/activity`);
    const feed = page.getByLabel(`Day test ${b} activity`);
    await expect(feed.locator('.event[data-action="created"]')).toHaveCount(1);
    await page.getByLabel('From date').fill(today);
    await page.getByLabel('To date').fill(today);
    await expect(page).toHaveURL(new RegExp(`from=${today}&to=${today}`));
    await expect(feed.locator('.event[data-action="created"]')).toHaveCount(1);
    await page.getByLabel('From date').fill(yesterday);
    await page.getByLabel('To date').fill(yesterday);
    await expect(page.getByText('No events match these filters.')).toBeVisible();
  });
});

test('a notification kind turned off sends nothing until it is on again', async ({ page, browserName }, info) => {
  const b = B(browserName, info.repeatEachIndex);
  await ensureSetup(page);
  await newProject(page, `Quiet test ${b}`, `QT${b}`);
  await addTask(page, 'File the receipts');
  const bell = page.getByRole('button', { name: /^Notifications/ });
  const panel = page.getByRole('region', { name: 'Notifications' });
  await bell.click();
  await panel.getByRole('button', { name: 'Choose which notifications you get' }).click();
  await panel.getByLabel('A task of yours is overdue').uncheck();
  await expect(panel.getByLabel('A task of yours is overdue')).not.toBeChecked();
  await page.keyboard.press('Escape');

  await page.getByRole('link', { name: 'File the receipts', exact: true }).click();
  await page.getByLabel('Assignee', { exact: true }).selectOption({ label: 'Asha Rao' });
  await page.getByLabel('Deadline', { exact: true }).fill(day(-3));
  await page.getByLabel('Deadline', { exact: true }).blur();
  await expect(history(page).locator('.change', { hasText: 'Deadline' }).first()).toBeVisible();
  const overdue = `QT${b}-1 File the receipts is overdue`;
  // The pump has seen the change once the API answers with it; give it a beat.
  await page.waitForTimeout(600);
  const quiet = await (await page.request.get('/api/notifications?limit=200')).json();
  expect(quiet.map((n: { task_key: string; kind: string }) => `${n.task_key} ${n.kind}`)).not.toContain(`QT${b}-1 overdue`);

  // On again: the reminder comes at the next look.
  await bell.click();
  // The settings stay open from before.
  await expect(panel.getByRole('button', { name: 'Hide notification settings' })).toBeVisible();
  await panel.getByLabel('A task of yours is overdue').check();
  await page.keyboard.press('Escape');
  await page.getByRole('combobox', { name: /^Priority/ }).selectOption('high');
  await bell.click();
  await expect(panel).toContainText(overdue);
});

test('a removed person keeps their tasks, flagged to reassign; the Board filters too', async ({ page, browserName }, info) => {
  const b = B(browserName, info.repeatEachIndex);
  await ensureSetup(page);
  await page.getByRole('navigation', { name: 'Workspace' }).getByRole('link', { name: 'People' }).click();
  await page.getByRole('button', { name: 'Add person' }).click();
  await page.getByRole('form', { name: 'Add a person' }).getByLabel('Name').fill(`Ravi Kumar ${b}`);
  await page.getByRole('form', { name: 'Add a person' }).getByRole('button', { name: 'Add person' }).click();
  await expect(page.getByRole('list', { name: 'People' })).toContainText(`Ravi Kumar ${b}`);

  await newProject(page, `Filter test ${b}`, `FT${b}`);
  await addTask(page, 'Order the desks');
  await addTask(page, 'Plan the seating');
  await page.getByLabel(`Assignee of FT${b}-1`).selectOption({ label: `Ravi Kumar ${b}` });
  await page.getByLabel(`Assignee of FT${b}-2`).selectOption({ label: 'Asha Rao' });

  // Removed: the task stays Ravi's, and the List says to reassign it.
  await page.getByRole('navigation', { name: 'Workspace' }).getByRole('link', { name: 'People' }).click();
  await page.getByRole('button', { name: `Remove Ravi Kumar ${b}` }).click();
  await expect(page.getByRole('list', { name: 'People' })).not.toContainText(`Ravi Kumar ${b}`);
  await page.goto(`/p/FT${b}`);
  const row = page.getByRole('row', { name: new RegExp(`FT${b}-1`) });
  await expect(page.getByLabel(`Assignee of FT${b}-1`)).toHaveValue(/.+/);
  await expect(row).toContainText(`Ravi Kumar ${b} (removed)`);
  await expect(row.getByText('Reassign', { exact: true })).toBeVisible();

  // The Board takes the same filters, kept in the URL.
  await tabs(page).getByRole('link', { name: 'Board', exact: true }).click();
  await page.getByLabel('Filter by assignee').selectOption('me');
  await expect(page).toHaveURL(/\/board\?assignee=me/);
  await expect(page.getByRole('main')).toContainText('Plan the seating');
  await expect(page.getByRole('main')).not.toContainText('Order the desks');
  await page.reload();
  await expect(page.getByLabel('Filter by assignee')).toHaveValue('me');
  await expect(page.getByRole('main')).not.toContainText('Order the desks');
  await page.getByRole('button', { name: 'Clear filters' }).click();
  await expect(page.getByRole('listitem', { name: new RegExp(`^FT${b}-1 Order the desks`) })).toContainText('Reassign');

  // Brought back, the flag goes.
  await page.goto('/people');
  await page.getByLabel('Show removed people').check();
  await page.getByRole('button', { name: `Bring back Ravi Kumar ${b}` }).click();
  await page.goto(`/p/FT${b}`);
  await expect(page.getByRole('row', { name: new RegExp(`FT${b}-1`) }).getByText('Reassign', { exact: true })).toHaveCount(0);
});
