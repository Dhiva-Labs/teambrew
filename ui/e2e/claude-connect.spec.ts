import { existsSync, mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { expect, test, type Page } from '@playwright/test';

// One-click Claude on Settings → Claude. The first test is real: it connects
// the apps it finds under the throwaway home global-setup gives the app (never
// the real one) and checks the files. The rest mock the status answers to
// show every state, in both themes and at a narrow width, and save
// screenshots under screenshots/claude-connect/.

const HOME = process.env.TEAMBREW_E2E_HOME!;
const SHOTS = resolve(dirname(fileURLToPath(import.meta.url)), '../../screenshots/claude-connect');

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
  await expect(async () => {
    if (!(await shell.isVisible())) await page.goto('/');
    await expect(shell).toBeVisible({ timeout: 2_000 });
  }).toPass({ timeout: 15_000 });
}

async function openSection(page: Page, id: 'advanced' | 'other-ways') {
  const d = page.getByTestId(id);
  if ((await d.getAttribute('open')) === null) await d.locator('summary').first().click();
}

const JARGON = [/\bMCP\b/, /\bstdio\b/, /\btokens?\b/i, /\bJSON\b/];

async function noJargon(page: Page) {
  // What shows with every disclosure closed.
  const text = await page.locator('.cc-page').innerText();
  for (const w of JARGON) expect(text, `the main view says ${w}`).not.toMatch(w);
}

test.describe.configure({ mode: 'serial' });

test('one click connects every Claude app found, and Disconnect undoes it', async ({ page, browserName }) => {
  test.skip(browserName !== 'chromium', 'one browser changes the shared throwaway home');
  expect(HOME).toBeTruthy();
  await ensureSetup(page);
  const desktopFile = join(HOME, '.config/Claude/claude_desktop_config.json');
  const codeFile = join(HOME, '.claude.json');
  // Only the throwaway home is ever looked at.
  const before = await (await page.request.get('/api/ai/claude/clients')).json();
  expect(before.available).toBe(true);
  for (const c of before.clients) expect(c.config_path.startsWith(HOME), c.config_path).toBe(true);

  // Claude Desktop and Claude Code are here; VS Code is not.
  mkdirSync(dirname(desktopFile), { recursive: true });
  writeFileSync(codeFile, '{\n  "numStartups": 1,\n  "theme": "dark"\n}\n');
  await page.goto('/settings/claude');
  const hero = page.getByTestId('one-click');
  await expect(hero.getByRole('heading', { name: 'Found 2 Claude apps' })).toBeVisible();
  await noJargon(page);

  await hero.getByRole('button', { name: 'Connect Claude' }).click();
  const progress = hero.getByRole('list', { name: 'Progress' });
  await expect(progress.locator('li[data-client="claude-desktop"]')).toContainText('Done');
  await expect(progress.locator('li[data-client="claude-code"]')).toContainText('Done');
  await expect(hero.getByRole('heading', { name: 'Connected to Claude Desktop and Claude Code' })).toBeVisible();
  await expect(page.locator('article[data-client="claude-desktop"]')).toHaveAttribute('data-state', 'connected');

  const data = realpathSync(process.env.TEAMBREW_E2E_DATA!);
  const desk = JSON.parse(readFileSync(desktopFile, 'utf8'));
  expect(desk.mcpServers.teambrew.args).toEqual(['mcp', '--data-dir', data]);
  expect(desk.mcpServers.teambrew.env.TEAMBREW_TOKEN).toMatch(/^crw_[0-9a-f]{64}$/);
  const code = JSON.parse(readFileSync(codeFile, 'utf8'));
  expect(code.numStartups).toBe(1);
  expect(code.theme).toBe('dark');
  expect(code.mcpServers.teambrew.type).toBe('stdio');
  expect(existsSync(join(HOME, '.claude/skills/teambrew-plan-a-project/SKILL.md'))).toBe(true);
  expect(readFileSync(`${codeFile}.teambrew-backup`, 'utf8')).toContain('"numStartups": 1');
  // The secret is never on the page.
  await expect(page.getByText(desk.mcpServers.teambrew.env.TEAMBREW_TOKEN)).toHaveCount(0);

  // Each app has its own token, listed under Advanced.
  await openSection(page, 'advanced');
  const tokens = page.getByRole('region', { name: 'Personal tokens' });
  await expect(tokens.getByRole('row', { name: /Claude Desktop on / })).toBeVisible();
  await expect(tokens.getByRole('row', { name: /Claude Code on / })).toBeVisible();

  // Disconnect one from its card: it asks first.
  const card = page.locator('article[data-client="claude-desktop"]');
  await card.getByRole('button', { name: 'Disconnect Claude Desktop' }).click();
  await card.getByRole('group', { name: 'Disconnect Claude Desktop?' }).getByRole('button', { name: 'Disconnect' }).click();
  await expect(card).toHaveAttribute('data-state', 'available');
  expect(JSON.parse(readFileSync(desktopFile, 'utf8')).mcpServers.teambrew).toBeUndefined();
  await page.reload();
  await openSection(page, 'advanced');
  await expect(page.getByRole('region', { name: 'Personal tokens' }).getByRole('row', { name: /Claude Desktop on / })).toHaveCount(0);

  // Leave the home as it was for the other specs.
  const code2 = page.locator('article[data-client="claude-code"]');
  await code2.getByRole('button', { name: 'Disconnect Claude Code' }).click();
  await code2.getByRole('group').getByRole('button', { name: 'Disconnect' }).click();
  await expect(code2).toHaveAttribute('data-state', 'available');
  expect(existsSync(join(HOME, '.claude/skills/teambrew-plan-a-project'))).toBe(false);
  rmSync(join(HOME, '.config'), { recursive: true, force: true });
  rmSync(join(HOME, '.claude'), { recursive: true, force: true });
  rmSync(codeFile, { force: true });
  rmSync(`${codeFile}.teambrew-backup`, { force: true });
});

// ---------------------------------------------------------------- states

type S = Record<string, unknown>;
const LABEL: Record<string, string> = {
  'claude-desktop': 'Claude Desktop',
  'claude-code': 'Claude Code',
  vscode: 'VS Code',
  'vscode-insiders': 'VS Code Insiders',
  vscodium: 'VSCodium',
};
const IDS = Object.keys(LABEL);

function client(id: string, state: string, extra: S = {}): S {
  return {
    id,
    label: LABEL[id],
    installed: state !== 'not_found',
    state,
    config_path: `/home/asha/.config/${id}/settings.json`,
    entry:
      state === 'connected' || state === 'needs_reconnect'
        ? { name: 'teambrew', ours: true, command: '/usr/bin/teambrew', args: ['mcp'], why: state === 'needs_reconnect' ? 'Its access was turned off.' : null }
        : state === 'foreign'
          ? { name: 'teambrew', ours: false, command: 'npx', args: ['some-other-teambrew-server'], why: null }
          : null,
    other_entries: [],
    problem: state === 'problem' ? 'The file is not valid JSON (line 3), so Teambrew leaves it alone.' : null,
    skills: id === 'claude-code' ? { installed: state === 'connected' ? ['plan-a-project'] : [], outdated: [], foreign: [], missing: [] } : null,
    running: id === 'claude-desktop' ? true : null,
    restart_hint: null,
    get_url: 'https://claude.ai/download',
    uses_cli: false,
    ...extra,
  };
}

function clients(states: Record<string, string>, host = 'laptop', teams: S[] = [], teamKeys = false) {
  return {
    team_keys: teamKeys,
    available: true,
    os: 'linux',
    host,
    program: '/usr/bin/teambrew',
    data_dir: '/home/asha/.local/share/teambrew',
    entry_name: 'teambrew',
    clients: IDS.map((id) => client(id, states[id] ?? 'not_found')),
    teams,
  };
}

const LONG_TEAM = {
  id: 'team-1',
  name: 'Northwind Facilities and Workplace Operations Planning Team (EMEA and North America)',
  origin: 'https://office-planning-box-on-the-third-floor.northwind-facilities.internal:47300',
  reachable: false,
  entry_name: 'teambrew-northwind-facilities-and-workplac',
  clients: IDS.map((id) => client(id, id === 'claude-code' ? 'available' : id === 'claude-desktop' ? 'connected' : 'not_found')),
};

type Scenario = {
  name: string;
  status: unknown;
  connect?: (body: { client: string }) => unknown;
  server?: S;
  act?: (page: Page) => Promise<void>;
  /** A technical disclosure is open on purpose. */
  technical?: boolean;
};

const SCENARIOS: Scenario[] = [
  { name: 'none-found', status: clients({}) },
  { name: 'some-found', status: clients({ 'claude-desktop': 'available', 'claude-code': 'available' }) },
  {
    name: 'mixed',
    status: clients({ 'claude-desktop': 'connected', 'claude-code': 'needs_reconnect', vscode: 'available', vscodium: 'problem' }),
  },
  { name: 'already-connected', status: clients({ 'claude-desktop': 'connected', 'claude-code': 'connected', vscode: 'connected' }) },
  { name: 'foreign-entry', status: clients({ 'claude-desktop': 'foreign', 'claude-code': 'connected' }) },
  {
    name: 'write-failed',
    status: clients({ 'claude-desktop': 'available', 'claude-code': 'available' }),
    connect: (b) =>
      b.client === 'claude-desktop'
        ? { ok: false, error: { code: 'write_failed', message: 'Could not write /home/asha/.config/Claude/claude_desktop_config.json: Permission denied' }, status: client('claude-desktop', 'available') }
        : { ok: true, outcome: { id: b.client, label: LABEL[b.client], entry_name: 'teambrew', config_path: '/x', changed: true, backup: null, used_cli: true, skills: [], running: null, restart_hint: null, notes: [] }, status: client(b.client, 'connected') },
    act: async (page) => {
      await page.getByTestId('one-click').getByRole('button', { name: 'Connect Claude' }).click();
      await expect(page.getByTestId('one-click').getByRole('list', { name: 'Progress' })).toContainText('couldn’t save');
    },
  },
  {
    name: 'team-unreachable-long-names',
    status: clients({ 'claude-desktop': 'connected', 'claude-code': 'available' }, 'asha-thinkpad-x1-carbon-gen-12-office-desk-by-the-window', [LONG_TEAM]),
  },
  { name: 'problem-only', status: clients({ 'claude-desktop': 'problem' }) },
  {
    name: 'team-key-form',
    status: clients({ 'claude-desktop': 'connected', 'claude-code': 'available' }, 'laptop', [LONG_TEAM]),
    act: async (page) => {
      await page.locator('article[data-team="team-1"]').getByRole('button', { name: 'Reconnect', exact: true }).click();
      await expect(page.getByLabel('Key from the team')).toBeVisible();
    },
  },
  {
    name: 'details-open',
    status: clients({ 'claude-desktop': 'connected', 'claude-code': 'foreign' }),
    technical: true,
    act: async (page) => {
      for (const id of ['claude-desktop', 'claude-code']) await page.locator(`article[data-client="${id}"] summary`).click();
    },
  },
  {
    name: 'four-found',
    status: clients({ 'claude-desktop': 'available', 'claude-code': 'available', vscode: 'available', vscodium: 'available' }),
  },
  {
    name: 'team-sign-in',
    status: clients({ 'claude-desktop': 'connected', 'claude-code': 'connected' }, 'laptop', [{ ...LONG_TEAM, reachable: true, clients: IDS.map((id) => client(id, id === 'claude-code' || id === 'claude-desktop' ? 'available' : 'not_found')) }], true),
    connect: (b) => ({ ok: false, error: { code: 'needs_token', message: 'Sign in to the team first: open it, sign in, then connect again.' }, status: client(b.client, 'available') }),
    act: async (page) => {
      await page.getByTestId('one-click').getByRole('button', { name: 'Connect your team' }).click();
      await expect(page.locator('article[data-team="team-1"]')).toContainText('Sign in to');
    },
  },
  {
    name: 'browser-build',
    status: { available: false, reason: 'This page comes from a team server.' },
    server: {
      kind: 'server', program: null, package: null, data_dir: null, mcp_url: 'https://plan.northwind-facilities.example/mcp',
      public_url: 'https://plan.northwind-facilities.example', workspace: 'Northwind Facilities and Workplace Operations', version: '0.3.0', oauth: true, has_team_ca: false,
    },
  },
  {
    name: 'browser-build-lan',
    status: { available: false, reason: 'This page comes from a team server.' },
    server: {
      kind: 'server', program: null, package: null, data_dir: null, mcp_url: 'https://192.168.1.20:47300/mcp',
      public_url: null, workspace: 'Office', version: '0.3.0', oauth: false, has_team_ca: true,
    },
  },
];

async function mock(page: Page, sc: Scenario) {
  await page.route('**/api/ai/claude/clients', (r) => r.fulfill({ json: sc.status }));
  await page.route('**/api/ai/claude/connect', async (r) => {
    const body = r.request().postDataJSON();
    r.fulfill({ json: sc.connect ? sc.connect(body) : { ok: true, outcome: { id: body.client, label: LABEL[body.client], entry_name: 'teambrew', config_path: '/x', changed: true, backup: null, used_cli: false, skills: [], running: false, restart_hint: null, notes: [] }, status: client(body.client, 'connected') } });
  });
  if (sc.server) {
    const server = sc.server;
    await page.route('**/api/ai/connect', (r) => r.fulfill({ json: server }));
  }
}

/** Nothing sticks out sideways: not the page, not a card, not a line. */
async function checkLayout(page: Page) {
  const problems = await page.evaluate(() => {
    const out: string[] = [];
    if (document.documentElement.scrollWidth > window.innerWidth + 1) out.push(`page scrolls sideways (${document.documentElement.scrollWidth} > ${window.innerWidth})`);
    const page = document.querySelector('.cc-page');
    const pr = page?.getBoundingClientRect();
    for (const el of document.querySelectorAll<HTMLElement>('.cc-page .cc-card, .cc-page .cc-hero, .cc-page details.cc-more, .cc-page .cc-progress li')) {
      if (el.scrollWidth > el.clientWidth + 1) out.push(`${el.className} overflows (${el.scrollWidth} > ${el.clientWidth})`);
      const r = el.getBoundingClientRect();
      if (pr && (r.right > pr.right + 1 || r.left < pr.left - 1)) out.push(`${el.className} leaves the page column`);
    }
    for (const el of document.querySelectorAll<HTMLElement>('.cc-page h2, .cc-page h3, .cc-page p, .cc-page .btn')) {
      // Tables scroll sideways in their own wrapper, by design.
      if (el.closest('.table-wrap') || el.closest('details:not([open]) > :not(summary)')) continue;
      const r = el.getBoundingClientRect();
      const box = el.closest('.cc-card, .cc-hero, .panel')?.getBoundingClientRect();
      if (box && r.width > 0 && r.right > box.right + 1) out.push(`"${el.textContent?.slice(0, 30)}" sticks out of its box`);
    }
    // Every line of the progress list keeps room for its message.
    for (const el of document.querySelectorAll<HTMLElement>('.cc-progress li > span:not(.cc-dot)')) {
      if (el.getBoundingClientRect().width < 120) out.push(`a progress message is squeezed to ${Math.round(el.getBoundingClientRect().width)}px`);
    }
    // No empty gaps inside a panel: its content fills it, less its padding.
    for (const el of document.querySelectorAll<HTMLElement>('.cc-page > .panel, .cc-page > section, .cc-hero, .cc-card')) {
      const kids = [...el.children].map((k) => k.getBoundingClientRect()).filter((r) => r.height > 0);
      if (!kids.length) continue;
      const extent = Math.max(...kids.map((r) => r.bottom)) - Math.min(...kids.map((r) => r.top));
      const slack = el.getBoundingClientRect().height - extent;
      // Cards in one row share a height; allow them the row's difference.
      const limit = 64;
      if (slack > limit) out.push(`${el.className} has an empty gap of ${Math.round(slack)}px`);
    }
    return out;
  });
  expect(problems).toEqual([]);
}

for (const theme of ['light', 'dark'] as const) {
  // 760px is the desktop window's smallest width (desktop/src/main.js).
  for (const width of [1280, 760]) {
    test(`every state reads well: ${theme}, ${width}px`, async ({ page, browserName }) => {
      test.setTimeout(120_000);
      await ensureSetup(page);
      await page.setViewportSize({ width, height: 900 });
      await page.addInitScript((t) => localStorage.setItem('teambrew.theme', t), theme);
      mkdirSync(SHOTS, { recursive: true });
      for (const sc of SCENARIOS) {
        await page.unrouteAll({ behavior: 'ignoreErrors' });
        await mock(page, sc);
        await page.goto('/settings/claude');
        await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
        const hero = sc.server ? page.getByTestId('server-hero') : page.getByTestId('one-click');
        await expect(hero).toBeVisible();
        if (sc.act) await sc.act(page);
        await page.screenshot({ path: join(SHOTS, `${browserName}-${theme}-${width}-${sc.name}.png`), fullPage: true });
        if (!sc.technical) await noJargon(page);
        await checkLayout(page);
      }
    });
  }
}

test('states: what each one says and offers', async ({ page }) => {
  await ensureSetup(page);
  const at = async (name: string) => {
    const sc = SCENARIOS.find((s) => s.name === name)!;
    await page.unrouteAll({ behavior: 'ignoreErrors' });
    await mock(page, sc);
    await page.goto('/settings/claude');
  };
  const hero = page.getByTestId('one-click');

  await at('none-found');
  await expect(hero.getByRole('heading', { name: 'No Claude apps found on this computer' })).toBeVisible();
  await expect(hero.getByRole('link', { name: 'Get Claude Desktop' })).toBeVisible();
  await expect(hero.getByRole('button', { name: 'Connect Claude' })).toHaveCount(0);
  await expect(hero.getByRole('button', { name: 'Check again' })).toBeVisible();

  await at('already-connected');
  await expect(hero.getByRole('heading', { name: 'Connected to all 3 of your Claude apps' })).toBeVisible();
  await expect(hero.getByRole('button', { name: 'Connect Claude' })).toHaveCount(0);

  await at('problem-only');
  await expect(hero).toContainText('Teambrew can’t change Claude Desktop by itself');

  await at('four-found');
  await expect(hero.getByRole('heading', { name: 'Found 4 Claude apps' })).toBeVisible();
  await expect(hero).toContainText('One click sets up all 4');
  await expect(hero.getByRole('button', { name: 'Connect Claude' })).toBeVisible();

  await at('team-sign-in');
  await expect(hero.getByRole('heading', { name: 'Connected to Claude Desktop and Claude Code' })).toBeVisible();
  await expect(hero).toContainText('A team you’ve joined isn’t connected yet.');
  await hero.getByRole('button', { name: 'Connect your team' }).click();
  const signTeam = page.locator('article[data-team="team-1"]');
  await expect(signTeam.getByRole('button', { name: /to sign in$/ })).toBeVisible();
  await signTeam.getByRole('button', { name: 'Paste a key instead' }).click();
  await expect(signTeam.getByLabel('Key from the team')).toBeVisible();

  await at('mixed');
  await expect(hero.getByRole('button', { name: 'Connect the other 2' })).toBeVisible();
  await expect(page.locator('article[data-client="claude-code"]').getByRole('button', { name: 'Reconnect' })).toBeVisible();
  await expect(page.locator('article[data-client="vscodium"]')).toContainText('can’t read its settings file');

  await at('foreign-entry');
  const foreign = page.locator('article[data-client="claude-desktop"]');
  await expect(foreign).toContainText('didn’t add');
  await expect(hero).toContainText('needs your OK');
  let replaced = false;
  await page.route('**/api/ai/claude/connect', async (r) => {
    replaced = r.request().postDataJSON().replace === true;
    r.fulfill({ json: { ok: true, outcome: { id: 'claude-desktop', label: 'Claude Desktop', entry_name: 'teambrew', config_path: '/x', changed: true, backup: '/x.teambrew-backup', used_cli: false, skills: [], running: true, restart_hint: null, notes: [] }, status: client('claude-desktop', 'connected') } });
  });
  await foreign.getByRole('button', { name: 'Replace it' }).click();
  await expect(foreign).toHaveAttribute('data-state', 'connected');
  await expect(foreign).toContainText('Quit and reopen Claude Desktop');
  expect(replaced).toBe(true);

  await at('write-failed');
  await hero.getByRole('button', { name: 'Connect Claude' }).click();
  const row = hero.getByRole('list', { name: 'Progress' }).locator('li[data-client="claude-desktop"]');
  await expect(row).toContainText('couldn’t save Claude Desktop’s settings');
  await expect(row.getByRole('button', { name: 'Retry' })).toBeVisible();
  await expect(hero.getByRole('list', { name: 'Progress' }).locator('li[data-client="claude-code"]')).toContainText('Done');
  // The technical reason is behind Details.
  const card = page.locator('article[data-client="claude-desktop"]');
  await expect(card.getByText(/Permission denied/)).toBeHidden();
  await card.getByText('Details', { exact: true }).click();
  await expect(card.getByText(/Permission denied/)).toBeVisible();
  await expect(card.getByRole('button', { name: 'Retry' })).toHaveCount(1);

  await at('team-unreachable-long-names');
  const team = page.locator('article[data-team="team-1"]');
  await expect(team).toContainText('can’t reach this team right now');
  await team.getByRole('button', { name: 'Reconnect', exact: true }).click();
  await expect(team.getByLabel('Key from the team')).toBeVisible();

  await at('browser-build');
  const sh = page.getByTestId('server-hero');
  await expect(sh).toContainText('install the Teambrew app on your computer');
  await expect(sh.getByLabel('the Claude Code command for this team', { exact: true })).toHaveText(
    'claude mcp add --transport http teambrew-northwind-facilities-and-workplace https://plan.northwind-facilities.example/mcp',
  );
  await expect(page.getByRole('region', { name: 'claude.ai and the Claude mobile app' }).getByLabel('the custom connector address', { exact: true })).toHaveText(
    'https://plan.northwind-facilities.example/mcp',
  );
  await expect(page.getByTestId('one-click')).toHaveCount(0);

  await at('browser-build-lan');
  await expect(page.getByTestId('server-hero')).toContainText('private certificate');
  await expect(page.getByRole('region', { name: 'claude.ai and the Claude mobile app' })).toContainText('can’t reach it');
});
