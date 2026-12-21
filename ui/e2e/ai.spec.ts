import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { dirname, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { expect, test, type Page } from '@playwright/test';

// M3's "You try it", in this window: make a token on the Connect Claude
// screen, let a scripted Claude change tasks through the real `teambrew mcp`
// over stdio, find the changes in History with the AI badge, then revoke the
// token and see the next call refused.

const bin = process.env.TEAMBREW_BIN ?? resolve(dirname(fileURLToPath(import.meta.url)), '../../target/debug/teambrew');

/** A scripted MCP client driving `teambrew mcp` as Claude does. */
class Claude {
  child: ChildProcessWithoutNullStreams;
  waiting = new Map<number, (v: any) => void>();
  next = 1;
  constructor(token: string) {
    this.child = spawn(bin, ['mcp', '--data-dir', process.env.TEAMBREW_E2E_DATA!], {
      env: { ...process.env, TEAMBREW_TOKEN: token },
    });
    createInterface({ input: this.child.stdout }).on('line', (l) => {
      const m = JSON.parse(l);
      this.waiting.get(m.id)?.(m);
    });
  }
  request(method: string, params: unknown): Promise<any> {
    const id = this.next++;
    this.child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    return new Promise((ok) => this.waiting.set(id, ok));
  }
  async start() {
    await this.request('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'e2e', version: '1' } });
    this.child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) + '\n');
  }
  async tool(name: string, args: unknown): Promise<{ text: string; error: boolean }> {
    const r = await this.request('tools/call', { name, arguments: args });
    return { text: r.result.content[0].text, error: !!r.result.isError };
  }
  stop() {
    this.child.stdin.end();
  }
}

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

async function newProject(page: Page, name: string, key: string) {
  await page.goto('/');
  await page.getByRole('button', { name: 'New project' }).first().click();
  const dialog = page.getByRole('dialog', { name: 'New project' });
  await dialog.getByLabel('Name').fill(name);
  await dialog.getByLabel(/^Key/).fill(key);
  await dialog.getByRole('button', { name: 'Create project' }).click();
  await expect(page.getByRole('heading', { level: 1, name })).toBeVisible();
}

/** Opens a collapsed section of the Connect Claude screen. */
async function openSection(page: Page, id: 'advanced' | 'other-ways') {
  const d = page.getByTestId(id);
  if ((await d.getAttribute('open')) === null) await d.locator('summary').first().click();
}

async function makeToken(page: Page, name: string, access: 'Read-only' | 'Read-write') {
  await page.goto('/settings/claude');
  await openSection(page, 'advanced');
  const panel = page.getByRole('region', { name: 'Personal tokens' });
  await panel.getByLabel('Name').fill(name);
  await panel.getByRole('radio', { name: access }).check();
  await panel.getByRole('button', { name: 'Create token' }).click();
  const once = panel.getByRole('status').filter({ hasText: 'only time the token is shown' });
  await expect(once).toBeVisible();
  const secret = (await once.getByLabel('the new token', { exact: true }).innerText()).trim();
  expect(secret).toMatch(/^crw_[0-9a-f]{64}$/);
  // The command with the token filled in, with absolute paths.
  await expect(once.getByLabel('the Claude Code command with the token', { exact: true })).toContainText(`TEAMBREW_TOKEN=${secret} -- /`);
  await once.getByRole('button', { name: 'I have copied it' }).click();
  await expect(once).toBeHidden();
  return secret;
}

test('Connect Claude: commands, reach table and tokens', async ({ page, browserName }) => {
  test.skip(browserName !== 'chromium', 'the MCP process is shared; one browser drives it');
  await ensureSetup(page);
  await page.getByRole('link', { name: 'Settings' }).first().click();
  await page.getByRole('navigation', { name: 'Settings' }).getByRole('link', { name: 'Connections' }).click();
  await page.getByRole('region', { name: 'Connect Claude' }).getByRole('link', { name: 'Set up…' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Connect Claude' })).toBeVisible();
  await expect(page.locator('.ai-view .page-header p')).toContainText('Northwind Studio · Kept on this computer');

  // The reach table marks this workspace's column; Yes only where verified.
  await openSection(page, 'advanced');
  await openSection(page, 'other-ways');
  const reach = page.getByRole('table').filter({ hasText: 'Claude app' });
  await expect(reach.getByRole('columnheader', { name: /This workspace/ })).toContainText('Just this computer');
  await expect(reach.getByRole('row', { name: /claude\.ai web and mobile/ })).toContainText('No');
  await expect(reach.getByRole('row', { name: /Claude Desktop, local servers/ })).not.toContainText(/\bYes\b/);

  // The exact commands, with the program's absolute path and the data folder.
  const stdio = page.getByRole('region', { name: 'Set it up yourself' });
  const cmd = stdio.getByLabel('the Claude Code stdio command', { exact: true });
  await expect(cmd).toContainText('claude mcp add --transport stdio teambrew --env TEAMBREW_TOKEN=… -- /');
  await expect(cmd).toContainText(` mcp --data-dir ${process.env.TEAMBREW_E2E_DATA}`);
  await expect(stdio.getByLabel('the Claude Desktop config', { exact: true })).toContainText('"mcpServers"');
  await expect(page.getByRole('region', { name: "A project's shared .mcp.json" })).toContainText('${TEAMBREW_TOKEN}');
  await expect(page.getByRole('region', { name: 'claude.ai and the Claude mobile app' })).toContainText('connect from Anthropic’s servers');

  // The Claude Code plugin: the two commands, with no token in them, and
  // the data folder to paste when Claude Code asks for it.
  const plugin = stdio.getByTestId('claude-plugin');
  await expect(plugin.getByLabel('the add marketplace command', { exact: true })).toHaveText('claude plugin marketplace add Dhiva-Labs/claude-plugins');
  await expect(plugin.getByLabel('the plugin install command', { exact: true })).toHaveText('claude plugin install teambrew@dhiva-labs');
  await expect(plugin).toContainText(`${process.env.TEAMBREW_E2E_DATA}`);
  await expect(plugin).not.toContainText('crw_');
  // Built-in help: the skills and what to ask.
  const tips = page.getByRole('region', { name: 'How to use Teambrew from Claude' });
  await expect(tips.getByRole('listitem').filter({ hasText: '/teambrew-weekly-status-report' })).toBeVisible();
  await expect(tips).toContainText('Everything can be undone');

  // An empty state, then a token made and shown once.
  const panel = page.getByRole('region', { name: 'Personal tokens' });
  await expect(panel.getByRole('radio', { name: 'stdio' })).toBeChecked();
  const secret = await makeToken(page, 'E2E reader', 'Read-only');
  const row = panel.getByRole('row', { name: /E2E reader/ });
  await expect(row).toContainText('Read-only');
  await expect(row).toContainText('stdio');
  await expect(row).toContainText('Never');
  // The secret is not on the page any more.
  await expect(page.getByText(secret)).toHaveCount(0);

  // Keyboard: revoking asks first, and Cancel keeps it.
  await row.getByRole('button', { name: 'Revoke E2E reader' }).focus();
  await page.keyboard.press('Enter');
  await row.getByRole('button', { name: 'Cancel' }).click();
  await expect(row).toBeVisible();

  // An http token made on the desktop: nothing here takes one, and the
  // shown-once text says so instead of pointing at the stdio command.
  await panel.getByLabel('Name').fill('E2E http');
  await panel.getByRole('radio', { name: /^http/ }).check();
  await panel.getByRole('button', { name: 'Create token' }).click();
  const once = panel.getByRole('status').filter({ hasText: 'only time the token is shown' });
  await expect(once).toContainText('Nothing on this computer takes an http token');
  await expect(once).not.toContainText('for the command above');
  await expect(once.getByLabel('the Claude Code command with the token', { exact: true })).toHaveCount(0);
  await once.getByRole('button', { name: 'I have copied it' }).click();
  await expect(panel.getByRole('row', { name: /E2E http/ })).toContainText('http');

  // Dark theme renders the page too.
  await page.evaluate(() => document.documentElement.setAttribute('data-theme', 'dark'));
  await expect(page.locator('.ai-badge').first()).toBeVisible();
  await page.evaluate(() => document.documentElement.setAttribute('data-theme', 'light'));
});

test('Install in Claude Desktop makes a stdio token and shows it once', async ({ page, browserName }) => {
  test.setTimeout(120_000);
  test.skip(browserName !== 'chromium', 'the MCP process is shared; one browser drives it');
  await ensureSetup(page);
  await page.goto('/settings/claude');
  await openSection(page, 'other-ways');
  await openSection(page, 'advanced');
  const stdio = page.getByRole('region', { name: 'Set it up yourself' });
  await stdio.getByRole('radio', { name: 'Read-only' }).check();
  await stdio.getByRole('button', { name: 'Install in Claude Desktop' }).click();
  const once = stdio.getByRole('status').filter({ hasText: 'Paste this token into Claude Desktop' });
  // The bundle wraps the whole teambrew binary (large in a debug build).
  await expect(once).toBeVisible({ timeout: 90_000 });
  const secret = (await once.getByLabel('the Claude Desktop stdio token', { exact: true }).textContent())?.trim() ?? '';
  expect(secret).toMatch(/^crw_/);
  await once.getByRole('button', { name: 'I have copied it' }).click();
  await expect(page.getByText(secret)).toHaveCount(0);
  const row = page.getByRole('region', { name: 'Personal tokens' }).getByRole('row', { name: /Claude Desktop \(read-only\)/ });
  await expect(row).toContainText('stdio');
});

test('Claude over stdio changes tasks, History shows the AI badge, revoke stops it', async ({ page, browserName }) => {
  test.skip(browserName !== 'chromium', 'the MCP process is shared; one browser drives it');
  await ensureSetup(page);
  await newProject(page, 'AI launch', 'AIL');
  const secret = await makeToken(page, 'Claude on laptop', 'Read-write');

  const claude = new Claude(secret);
  try {
    await claude.start();
    const made = await claude.tool('create_task', {
      project: 'AIL',
      title: 'Write the launch post',
      assignee: 'me',
      planned_start: '2027-01-11',
      planned_end: '2027-01-12',
    });
    expect(made.error, made.text).toBe(false);
    const key = JSON.parse(made.text).task.key as string;
    expect((await claude.tool('set_status', { task: key, status: 'In progress' })).error).toBe(false);
    for (let n = 0; n < 6; n++) await claude.tool('create_task', { project: 'AIL', title: `Step ${n}`, planned_start: '2027-01-20', planned_end: '2027-01-21' });
    // More than 5 tasks: a preview first, then one batch.
    const preview = JSON.parse((await claude.tool('shift_project', { project: 'AIL', days: 7 })).text);
    expect(preview.needs_confirmation).toBe(true);
    const applied = JSON.parse((await claude.tool('shift_project', { confirm_id: preview.confirm_id })).text);
    expect(applied.tasks_changed).toBe(7);
    // Search finds it by a word.
    expect((await claude.tool('search_tasks', { query: 'launch' })).text).toContain(key);

    // The app shows the change in the List and in History, with the AI badge.
    await page.goto('/p/AIL');
    await page.getByRole('link', { name: 'Write the launch post', exact: true }).click();
    const history = page.getByLabel(/^History of /);
    const ai = history.locator('.event', { has: page.locator('.ai-badge') });
    await expect(ai.first()).toBeVisible();
    await expect(ai.first().locator('.ai-badge')).toHaveAttribute('title', /Claude on laptop/);
    await expect(ai.first()).toContainText('via MCP');
    await expect(history.locator('.change', { hasText: 'Planned start' }).first()).toContainText('18 Jan');
    // And in the project's Activity feed, the batch of seven together.
    await page.goto('/p/AIL/activity');
    await expect(page.locator('.batch').filter({ hasText: '7 events in one batch' }).locator('.ai-badge').first()).toBeVisible();

    // Revoking the token in the window stops the next call.
    await page.goto('/settings/claude');
    await openSection(page, 'advanced');
    const row = page.getByRole('region', { name: 'Personal tokens' }).getByRole('row', { name: /Claude on laptop/ });
    await row.getByRole('button', { name: 'Revoke Claude on laptop' }).click();
    await row.getByRole('button', { name: 'Revoke', exact: true }).click();
    await expect(row).toBeHidden();
    await expect(page.getByText(/Revoked tokens/)).toBeVisible();
    const refused = await claude.tool('list_projects', {});
    expect(refused.error).toBe(true);
    expect(refused.text).toContain('revoked');
  } finally {
    claude.stop();
  }
});
