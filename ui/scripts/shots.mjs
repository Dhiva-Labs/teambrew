// Screenshots of the main M0 screens, in light and dark, with sample data.
// Usage: node scripts/shots.mjs <out-dir>   (needs target/debug/crewline)
import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { mkdtempSync, mkdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { chromium } from '@playwright/test';

const out = resolve(process.argv[2] ?? 'shots');
mkdirSync(out, { recursive: true });
const secret = randomBytes(32).toString('hex');
const dataDir = mkdtempSync(join(tmpdir(), 'crewline-shots-'));
const bin = process.env.CREWLINE_BIN ?? resolve('../target/debug/crewline');
const core = spawn(bin, ['serve', '--desktop', '--data-dir', dataDir], { stdio: ['pipe', 'pipe', 'inherit'] });
core.stdin.write(`${secret}\n`);
const ready = await new Promise((ok, fail) => {
  createInterface({ input: core.stdout }).on('line', (l) => {
    const m = JSON.parse(l);
    if (m.event === 'ready') ok(m);
    else fail(new Error(m.message));
  });
});
const base = ready.url.replace(/\/$/, '');
const H = { 'x-crewline-launch': secret, 'content-type': 'application/json', origin: base };
const call = async (method, path, body) => {
  const r = await fetch(base + path, { method, headers: H, body: body ? JSON.stringify(body) : undefined });
  if (!r.ok) throw new Error(`${method} ${path}: ${r.status} ${await r.text()}`);
  return r.json();
};

await call('POST', '/api/setup', { your_name: 'Asha Rao', workspace_name: 'Northwind Studio', timezone: 'Europe/London' });
const web = await call('POST', '/api/projects', { key: 'WEB', name: 'Website relaunch', colour: '#3A63C9' });
const app = await call('POST', '/api/projects', { key: 'APP', name: 'Mobile app', colour: '#E59A5B' });
const ops = await call('POST', '/api/projects', { key: 'OPS', name: 'Office move', colour: '#23756B' });
await call('POST', '/api/projects', { key: 'BRD', name: 'Brand refresh', colour: '#B9A2EA' });
const copy = await call('POST', `/api/projects/${web.id}/labels`, { name: 'Copy' });
const design = await call('POST', `/api/projects/${web.id}/labels`, { name: 'Design', colour: '#CBDDF0' });
const T = async (p, title, f = {}) => call('POST', `/api/projects/${p.id}/tasks`, { title, ...f });
const P = (t, f) => call('PATCH', `/api/tasks/${t.id}`, f);
const audit = await T(web, 'Content audit', { planned_start: '2026-12-07', planned_end: '2026-12-11' });
await P(audit, { status: 'done', completed_at: '2026-12-11' });
const sitemap = await T(web, 'Sitemap and page list', { planned_start: '2026-12-09', planned_end: '2026-12-15' });
await P(sitemap, { status: 'done', completed_at: '2026-12-16' });
const wire = await T(web, 'Wireframes', { planned_start: '2026-12-14', planned_end: '2026-12-18', labels: [design.id] });
await P(wire, { status: 'in_progress', actual_start: '2026-12-14', progress: 40 });
await P(wire, { planned_end: '2026-12-23', progress: 60, priority: 'high' });
await T(web, 'Home page wireframe', { parent_id: wire.id, planned_start: '2026-12-14', planned_end: '2026-12-16' });
await T(web, 'Article page wireframe', { parent_id: wire.id, planned_start: '2026-12-17', planned_end: '2026-12-21' });
const cw = await T(web, 'Copywriting', { planned_start: '2026-12-21', planned_end: '2027-01-08', labels: [copy.id] });
await P(cw, { status: 'in_progress', progress: 20 });
await T(web, 'Visual design', { planned_start: '2027-01-04', planned_end: '2027-01-15', deadline: '2027-01-15', labels: [design.id] });
await T(web, 'Content migration', { planned_start: '2027-01-11', planned_end: '2027-01-22' });
const lease = await T(web, 'Sign the lease', { deadline: '2026-12-15' });
await call('POST', `/api/tasks/${lease.id}/move`, { project_id: ops.id });
await T(web, 'Build templates', { planned_start: '2027-01-18', planned_end: '2027-01-26' });
await T(web, 'Launch', { milestone: true, planned_start: '2027-01-29', planned_end: '2027-01-29', deadline: '2027-01-29' });
await T(app, 'Beta build', { planned_start: '2026-12-10', planned_end: '2026-12-18', deadline: '2026-12-18' });
await T(ops, 'Pack the studio', { planned_start: '2026-12-21', planned_end: '2026-12-23' });

const browser = await chromium.launch();
for (const theme of ['light', 'dark']) {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, extraHTTPHeaders: { 'x-crewline-launch': secret }, colorScheme: theme });
  const page = await ctx.newPage();
  const shot = async (path, name) => {
    await page.goto(base + path);
    await page.waitForLoadState('networkidle');
    await page.waitForTimeout(300);
    await page.screenshot({ path: join(out, `${name}-${theme}.png`), fullPage: true });
  };
  await shot('/p/WEB', 'list');
  await shot('/t/WEB-3', 'task-history');
  await shot('/p/WEB/activity', 'activity');
  if (theme === 'light') {
    await shot('/p/OPS/activity', 'activity-ops');
    await shot('/p/WEB/settings', 'project-settings');
  }
  await ctx.close();
}
await browser.close();
core.stdin.end();
console.log(`screenshots in ${out}; data in ${dataDir}`);
