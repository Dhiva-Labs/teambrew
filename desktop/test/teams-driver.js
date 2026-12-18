'use strict';
// A probe of the "Join a team" window in real Electron. Loaded only by an
// unpackaged app run with CREWLINE_TEAMS_PROBE_OUT set (desktop/test/README
// in the commit message has the command). It starts a stand-in team server
// on CREWLINE_TEAMS_PROBE_PORT, joins it from the app's page, and checks the
// team window: its own partition, only its origin, no launch secret, the
// added CSP, navigation kept in, and cookies apart from the app's.

const fs = require('node:fs');
const http = require('node:http');
const { BrowserWindow, shell } = require('electron');

module.exports = function teamsProbe({ app, win, session }) {
  const out = { steps: [] };
  const teamPort = Number(process.env.CREWLINE_TEAMS_PROBE_PORT || 47127);
  const seen = [];
  const server = http.createServer((req, res) => {
    seen.push({ url: req.url, launch: req.headers['x-crewline-launch'] || null });
    res.writeHead(200, { 'content-type': 'text/html', 'set-cookie': 'team=1; Path=/' });
    res.end('<!doctype html><title>Probe team</title><h1>Probe team</h1>');
  });
  const opened = [];
  shell.openExternal = async (url) => {
    opened.push(url);
  };
  const finish = () => {
    out.team_requests = seen;
    out.opened_externally = opened;
    fs.writeFileSync(process.env.CREWLINE_TEAMS_PROBE_OUT, JSON.stringify(out, null, 2));
    server.close();
    if (!process.env.CREWLINE_TEAMS_PROBE_STAY) app.quit();
  };
  server.listen(teamPort, '127.0.0.1', () => {
    win.webContents.once('did-finish-load', async () => {
      try {
        const id = await win.webContents.executeJavaScript(`(async () => {
          const j = (r) => r.json();
          const h = { 'Content-Type': 'application/json' };
          await fetch('/api/moves/start', { method: 'POST', headers: h, body: JSON.stringify({ your_name: 'Probe', workspace_name: 'Probe workspace' }) }).then(j);
          const t = await fetch('/api/moves/teams', { method: 'POST', headers: h, body: JSON.stringify({ address: 'http://127.0.0.1:${teamPort}/welcome', name: 'Probe team' }) }).then(j);
          return t.id;
        })()`);
        out.team_id = id;
        const created = new Promise((resolve) => app.once('browser-window-created', (_e, w) => resolve(w)));
        await win.webContents.executeJavaScript(`window.open('/api/moves/teams/${id}/open', '_blank', 'noopener'); true`);
        const tw = await created;
        await new Promise((r) => tw.webContents.once('did-finish-load', r));
        const tc = tw.webContents;
        out.team_url = tc.getURL();
        out.separate_session = tc.session !== win.webContents.session;
        out.persistent_partition = tc.session === session.fromPartition(`persist:team-${id}`);
        out.prefs = {
          sandbox: tc.getLastWebPreferences().sandbox,
          node: tc.getLastWebPreferences().nodeIntegration,
          isolation: tc.getLastWebPreferences().contextIsolation,
        };
        out.page = await tc.executeJavaScript(`(async () => {
          const r = {};
          r.title = document.title;
          r.require = typeof require;
          try { eval('1'); r.eval = 'ran'; } catch (e) { r.eval = 'blocked'; }
          try { await fetch('/x'); r.own_origin = 'reached'; } catch { r.own_origin = 'blocked'; }
          try { await fetch('${win.webContents.getURL()}api/state'); r.app = 'reached'; } catch { r.app = 'blocked'; }
          try { await fetch('https://example.com/'); r.elsewhere = 'reached'; } catch { r.elsewhere = 'blocked'; }
          return r;
        })()`);
        out.team_cookies = (await tc.session.cookies.get({})).map((c) => c.name);
        out.app_cookies = (await win.webContents.session.cookies.get({})).map((c) => c.name);
        // Leaving the team's origin is refused, and web links go to the system browser.
        await tc.executeJavaScript(`location.href = 'https://example.com/elsewhere'; true`);
        await new Promise((r) => setTimeout(r, 500));
        out.after_navigation = tc.getURL();
        // Opening the same team again reuses its window.
        await win.webContents.executeJavaScript(`window.open('/api/moves/teams/${id}/open', '_blank', 'noopener'); true`);
        await new Promise((r) => setTimeout(r, 800));
        out.windows = BrowserWindow.getAllWindows().length;
        // "Save a copy…" after Move to a server: the download carries the
        // launch secret like every request to the app's own address.
        const name = await win.webContents.executeJavaScript(`fetch('/api/moves/export', { method: 'POST',
          headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({}) }).then((r) => r.json()).then((r) => r.file_name)`);
        const saveTo = require('node:path').join(require('node:os').tmpdir(), `teams-probe-${process.pid}.tar`);
        const done = new Promise((resolve) => {
          session.defaultSession.once('will-download', (_e, item) => {
            item.setSavePath(saveTo);
            item.once('done', (_e2, state) => resolve(state));
          });
        });
        const link = JSON.stringify(`/api/moves/exports/${name}`);
        await win.webContents.executeJavaScript(`(() => { const a = document.createElement('a');
          a.href = ${link}; a.download = ${JSON.stringify(name)}; document.body.append(a); a.click(); a.remove(); return true; })()`);
        out.download_state = await done;
        const head = fs.readFileSync(saveTo).subarray(0, 512).toString('latin1');
        out.download_is_bundle = head.startsWith('manifest.json');
        fs.rmSync(saveTo, { force: true });
        out.steps.push('done');
      } catch (e) {
        out.error = String(e && e.stack ? e.stack : e);
      }
      finish();
    });
  });
};
