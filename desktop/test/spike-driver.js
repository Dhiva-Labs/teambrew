'use strict';
// Spike 1 (plan, M0): does the window's secret header reach every request,
// live updates and new windows? Loaded only by an unpackaged app run with
// TEAMBREW_SPIKE_OUT set, and TEAMBREW_LOG_REQUESTS=1 so teambrew logs
// every request it serves with whether the secret came with it.

const fs = require('node:fs');
const { BrowserWindow } = require('electron');

const PAGE_PROBE = `(async () => {
  const out = {};
  const state = await fetch('/api/state');
  out.fetch_state = state.status;
  const s = await state.json();
  if (s.state === 'setup') {
    const r = await fetch('/api/setup', { method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ your_name: 'Spike', workspace_name: 'Spike workspace' }) });
    out.post_setup = r.status;
  }
  const p = await fetch('/api/projects', { method: 'POST', headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ key: 'SPK' + Math.floor(Math.random() * 900 + 100), name: 'Spike project' }) });
  out.post_project = p.status;
  out.project_key = (await p.json()).key;
  out.live = await new Promise((resolve) => {
    const es = new EventSource('/api/live');
    const t = setTimeout(() => { es.close(); resolve('timeout'); }, 5000);
    es.addEventListener('head', (e) => { clearTimeout(t); es.close(); resolve('head ' + e.data); });
    es.onerror = () => { clearTimeout(t); es.close(); resolve('error'); };
  });
  try {
    await fetch('http://localhost:' + location.port + '/api/state');
    out.localhost = 'reached';
  } catch { out.localhost = 'blocked'; }
  try {
    await fetch('http://127.0.0.1:' + (Number(location.port) + 1) + '/');
    out.other_port = 'reached';
  } catch { out.other_port = 'blocked'; }
  return out;
})()`;

const CHILD_PROBE = `(async () => {
  const r = await fetch('/api/state');
  const live = await new Promise((resolve) => {
    const es = new EventSource('/api/live');
    const t = setTimeout(() => { es.close(); resolve('timeout'); }, 5000);
    es.addEventListener('head', (e) => { clearTimeout(t); es.close(); resolve('head ' + e.data); });
    es.onerror = () => { clearTimeout(t); es.close(); resolve('error'); };
  });
  return { fetch_state: r.status, live, title: document.title, has_root: !!document.getElementById('root') };
})()`;

module.exports = function spike({ app, win, ready, coreLog, corePid }) {
  const out = { ready, core_pid: corePid };
  win.webContents.once('did-finish-load', async () => {
    try {
      out.document = await win.webContents.executeJavaScript('document.getElementById("root") !== null');
      out.main = await win.webContents.executeJavaScript(PAGE_PROBE);
      // A new window of the app, opened by the page itself.
      const opened = new Promise((resolve) => app.once('browser-window-created', (_e, w) => resolve(w)));
      await win.webContents.executeJavaScript(`window.open('/settings', '_blank', 'width=900,height=700'); true`);
      const child = await opened;
      await new Promise((r) => child.webContents.once('did-finish-load', r));
      out.child_url = child.webContents.getURL();
      out.child = await child.webContents.executeJavaScript(CHILD_PROBE);
      out.child_same_session = child.webContents.session === win.webContents.session;
      await new Promise((r) => setTimeout(r, 300));
      const served = coreLog.filter((l) => l.startsWith('teambrew: served'));
      out.served = served.length;
      out.served_without_secret = served.filter((l) => l.endsWith('secret=false'));
      out.refused = coreLog.filter((l) => l.startsWith('teambrew: refused'));
      out.kinds = {
        document: served.some((l) => / GET \/ secret=true$/.test(l) || / GET \/settings secret=true$/.test(l)),
        script_or_css: served.some((l) => / GET \/assets\/.*\.(js|css) secret=true$/.test(l)),
        font: served.some((l) => / GET \/assets\/.*\.woff2? secret=true$/.test(l)),
        fetch_get: served.some((l) => / GET \/api\/state secret=true$/.test(l)),
        fetch_post: served.some((l) => / POST \/api\/projects secret=true$/.test(l)),
        event_source: served.filter((l) => / GET \/api\/live secret=true$/.test(l)).length,
        new_window_document: served.some((l) => / GET \/settings secret=true$/.test(l)),
      };
      out.log = coreLog;
    } catch (e) {
      out.error = String(e && e.stack ? e.stack : e);
    }
    fs.writeFileSync(process.env.TEAMBREW_SPIKE_OUT, JSON.stringify(out, null, 2));
    if (!process.env.TEAMBREW_SPIKE_STAY) app.quit();
  });
};
