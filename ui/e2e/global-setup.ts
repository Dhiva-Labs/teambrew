import { spawn } from 'node:child_process';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createInterface } from 'node:readline';

// Starts `teambrew serve --desktop` the way the desktop window does: the
// secret goes in on stdin, and closing stdin stops it.
export default async function globalSetup() {
  const bin = process.env.TEAMBREW_BIN ?? resolve(dirname(fileURLToPath(import.meta.url)), '../../target/debug/teambrew');
  const dataDir = process.env.TEAMBREW_E2E_DATA ?? mkdtempSync(join(tmpdir(), 'teambrew-e2e-'));
  // A home of its own: Settings → Claude writes Claude's settings files under
  // HOME, so the app must never see the real one. No `claude` on PATH, and
  // none of this session's own Claude settings.
  const home = process.env.TEAMBREW_E2E_HOME ?? mkdtempSync(join(tmpdir(), 'teambrew-e2e-home-'));
  const env: NodeJS.ProcessEnv = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (!/^(CLAUDE|SNAP|XDG_CONFIG_HOME$|APPDATA$|USERPROFILE$)/.test(k)) env[k] = v;
  }
  Object.assign(env, { HOME: home, XDG_CONFIG_HOME: join(home, '.config'), APPDATA: join(home, 'AppData'), PATH: '/usr/bin:/bin' });
  const child = spawn(bin, ['serve', '--desktop', '--data-dir', dataDir, '--port', process.env.TEAMBREW_E2E_PORT!], {
    stdio: ['pipe', 'pipe', 'inherit'],
    env,
  });
  child.stdin.write(`${process.env.TEAMBREW_E2E_SECRET}\n`);
  const lines = createInterface({ input: child.stdout });
  await new Promise<void>((ok, fail) => {
    const timer = setTimeout(() => fail(new Error('teambrew did not get ready')), 15_000);
    lines.on('line', (l) => {
      const m = JSON.parse(l);
      if (m.event === 'ready') {
        clearTimeout(timer);
        ok();
      } else if (m.event === 'error') fail(new Error(m.message));
    });
    child.on('exit', (code) => fail(new Error(`teambrew exited (${code})`)));
  });
  process.env.TEAMBREW_E2E_DATA = dataDir;
  process.env.TEAMBREW_E2E_HOME = home;
  return async () => {
    child.stdin.end();
    await new Promise((r) => child.on('exit', r));
  };
}
