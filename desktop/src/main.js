'use strict';
// Crewline's desktop window: a thin shell with no app logic (plan, D12).
// It starts `crewline serve --desktop`, hands it a fresh launch secret on
// stdin, and adds that secret as a header only to requests for the app's
// own http://127.0.0.1:<port>. The page gets no Node.js, no preload and no
// messaging into this process.

const crypto = require('node:crypto');
const fs = require('node:fs');
const http = require('node:http');
const path = require('node:path');
const readline = require('node:readline');
const { spawn } = require('node:child_process');
const { app, BrowserWindow, Menu, dialog, nativeTheme, powerSaveBlocker, session, shell } = require('electron');
const { isAppOrigin, isExternalWebLink } = require('./origin');
const { createSharingController } = require('./sharing');
const { checkTeam, gestureGate, isTeamUrl, teamOpenRequest, withTeamCsp } = require('./teams');

const HEADER = 'X-Crewline-Launch';

function argument(name) {
  const prefix = `--${name}=`;
  const found = process.argv.find((a) => a.startsWith(prefix));
  return found ? found.slice(prefix.length) : null;
}

// An installed copy must not be drivable from outside.
if (app.isPackaged) {
  for (const name of ['remote-debugging-port', 'remote-debugging-pipe', 'remote-allow-origins', 'inspect', 'inspect-brk']) {
    app.commandLine.removeSwitch(name);
  }
}

// A separate Electron profile for tests and trials.
const profileDir = argument('profile-dir');
if (profileDir) app.setPath('userData', path.resolve(profileDir));

function crewlineBinary() {
  if (app.isPackaged) return path.join(process.resourcesPath, 'crewline');
  if (process.env.CREWLINE_BIN) return process.env.CREWLINE_BIN;
  const root = path.join(__dirname, '..', '..', 'target');
  const release = path.join(root, 'release', 'crewline');
  return fs.existsSync(release) ? release : path.join(root, 'debug', 'crewline');
}

let core = null; // the crewline child process
const coreLog = []; // its stderr lines, kept only for the dev spike driver
let port = null;
let secret = null;
let quitting = false;
const windows = new Set();
const sharing = createSharingController({
  powerSaveBlocker,
  showMessageBoxSync: (win, opts) => (win ? dialog.showMessageBoxSync(win, opts) : dialog.showMessageBoxSync(opts)),
});

/** Starts crewline and waits for its ready line. */
function startCore() {
  secret = crypto.randomBytes(32).toString('hex');
  const args = ['serve', '--desktop'];
  const dataDir = argument('data-dir');
  if (dataDir) args.push('--data-dir', path.resolve(dataDir));
  core = spawn(crewlineBinary(), args, { stdio: ['pipe', 'pipe', 'pipe'] });
  // The secret goes in on stdin, never in argv or the environment.
  core.stdin.write(`${secret}\n`);
  core.stderr.on('data', (d) => {
    process.stderr.write(d);
    if (process.env.CREWLINE_SPIKE_OUT) for (const l of String(d).split('\n')) if (l) coreLog.push(l);
  });
  const lines = readline.createInterface({ input: core.stdout });
  return new Promise((resolve, reject) => {
    lines.on('line', (line) => {
      let msg;
      try {
        msg = JSON.parse(line);
      } catch {
        return;
      }
      sharing.handleCoreMessage(msg);
      if (msg.event === 'ready') resolve(msg);
      else if (msg.event === 'error') reject(new Error(msg.message));
    });
    core.on('exit', (code, signal) => {
      reject(new Error(`crewline stopped before it was ready (${signal || code})`));
      if (!quitting) {
        dialog.showErrorBox('Crewline stopped', 'The Crewline program stopped unexpectedly. Your work up to the last change is saved.');
        app.quit();
      }
    });
  });
}

function stopCore() {
  if (!core || core.exitCode !== null) return;
  // Closing stdin is the signal to stop; kill only if it does not.
  core.stdin.end();
  const c = core;
  setTimeout(() => {
    if (c.exitCode === null) c.kill('SIGTERM');
  }, 3000).unref();
}

const PREFS = {
  sandbox: true,
  contextIsolation: true,
  nodeIntegration: false,
  nodeIntegrationInSubFrames: false,
  webSecurity: true,
  allowRunningInsecureContent: false,
  spellcheck: false,
  devTools: !app.isPackaged,
};

function background() {
  return nativeTheme.shouldUseDarkColors ? '#1a1917' : '#f6f4ef';
}

function createWindow(url) {
  const win = new BrowserWindow({
    width: 1360,
    height: 880,
    minWidth: 760,
    minHeight: 520,
    title: 'Crewline',
    backgroundColor: background(),
    show: false,
    autoHideMenuBar: true,
    webPreferences: PREFS,
  });
  windows.add(win);
  win.on('close', (event) => {
    if (!sharing.confirmStopAndQuit(win, { remainingWindows: windows.size })) {
      event.preventDefault();
    }
  });
  win.on('closed', () => windows.delete(win));
  win.once('ready-to-show', () => win.show());
  if (url) win.loadURL(url);
  return win;
}

// "Join a team" windows: one persistent partition per team (plan, 2.3 and
// section 10). Each team's session may reach only that team's origin, and
// never gets the launch secret.
const teamSessions = new Map(); // Session -> { id, origin }
const teamWindows = new Map(); // team id -> BrowserWindow

/** The team a web contents belongs to, or null for the app's own windows. */
function teamOf(contents) {
  return teamSessions.get(contents.session) || null;
}

/** Asks the app (with the secret) about a team; only the shell can. */
function askCore(pathname) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      { host: '127.0.0.1', port, path: pathname, method: 'GET', headers: { [HEADER]: secret, Accept: 'application/json' } },
      (res) => {
        let body = '';
        res.setEncoding('utf8');
        res.on('data', (d) => {
          body += d;
          if (body.length > 65536) req.destroy(new Error('answer too long'));
        });
        res.on('end', () => {
          try {
            const data = JSON.parse(body);
            if (res.statusCode !== 200) reject(new Error(data.error || `HTTP ${res.statusCode}`));
            else resolve(data);
          } catch (e) {
            reject(e);
          }
        });
      },
    );
    req.on('error', reject);
    req.end();
  });
}

function hardenTeamSession(ses, origin) {
  ses.setPermissionRequestHandler((_c, _p, cb) => cb(false));
  ses.setPermissionCheckHandler(() => false);
  ses.webRequest.onBeforeRequest((details, cb) => {
    cb({ cancel: !(isTeamUrl(details.url, origin) || details.url.startsWith('devtools://')) });
  });
  ses.webRequest.onBeforeSendHeaders((details, cb) => {
    const headers = details.requestHeaders;
    for (const k of Object.keys(headers)) if (k.toLowerCase() === HEADER.toLowerCase()) delete headers[k];
    cb({ requestHeaders: headers });
  });
  ses.webRequest.onHeadersReceived((details, cb) => {
    const frame = details.resourceType === 'mainFrame' || details.resourceType === 'subFrame';
    cb({ responseHeaders: frame ? withTeamCsp(details.responseHeaders || {}) : details.responseHeaders });
  });
}

async function openTeamWindow(id) {
  let team;
  try {
    const answer = await askCore(`/api/moves/teams/${encodeURIComponent(id)}/open?json=1`);
    team = checkTeam(answer, id, { allowLoopbackHttp: !app.isPackaged });
  } catch (e) {
    dialog.showErrorBox('Could not open the team', String(e.message || e));
    return;
  }
  if (!team) {
    dialog.showErrorBox('Could not open the team', 'That team\'s address is not one Crewline opens. Join it again with its https:// address.');
    return;
  }
  const open = teamWindows.get(id);
  if (open && !open.isDestroyed()) {
    if (team.url !== `${team.origin}/`) open.loadURL(team.url);
    if (open.isMinimized()) open.restore();
    open.focus();
    return;
  }
  const ses = session.fromPartition(team.partition);
  if (!teamSessions.has(ses)) {
    hardenTeamSession(ses, team.origin);
    teamSessions.set(ses, { id, origin: team.origin });
  }
  const win = new BrowserWindow({
    width: 1280,
    height: 860,
    minWidth: 760,
    minHeight: 520,
    title: team.name,
    backgroundColor: background(),
    autoHideMenuBar: true,
    webPreferences: { ...PREFS, partition: team.partition },
  });
  teamWindows.set(id, win);
  windows.add(win);
  win.on('closed', () => {
    windows.delete(win);
    if (teamWindows.get(id) === win) teamWindows.delete(id);
  });
  win.loadURL(team.url);
}

function hardenContents(contents) {
  const team = () => teamOf(contents);
  // Team pages are remote: they reach the system browser only on a click or key press.
  const gesture = gestureGate();
  contents.on('input-event', (_event, input) => gesture.note(input.type));
  const openOutside = (url) => {
    if (!isExternalWebLink(url)) return;
    if (team() && !gesture.take()) return;
    shell.openExternal(url);
  };
  contents.on('will-navigate', (event, url) => {
    const t = team();
    if (t ? !isTeamUrl(url, t.origin) : !isAppOrigin(url, port)) {
      event.preventDefault();
      openOutside(url);
    }
  });
  contents.on('will-redirect', (event, url) => {
    const t = team();
    if (t ? !isTeamUrl(url, t.origin) : !isAppOrigin(url, port)) event.preventDefault();
  });
  contents.on('will-attach-webview', (event) => event.preventDefault());
  contents.setWindowOpenHandler(({ url }) => {
    const t = team();
    if (t) {
      if (isTeamUrl(url, t.origin)) {
        // A new window of the team: same partition, same rules.
        return {
          action: 'allow',
          overrideBrowserWindowOptions: {
            width: 1100,
            height: 800,
            backgroundColor: background(),
            autoHideMenuBar: true,
            webPreferences: { ...PREFS, partition: `persist:team-${t.id}` },
          },
        };
      }
      openOutside(url);
      return { action: 'deny' };
    }
    const teamId = teamOpenRequest(url, port);
    if (teamId) {
      openTeamWindow(teamId);
      return { action: 'deny' };
    }
    if (isAppOrigin(url, port)) {
      // A new window of the app: same session, same rules, same header.
      return {
        action: 'allow',
        overrideBrowserWindowOptions: {
          width: 1100,
          height: 800,
          title: 'Crewline',
          backgroundColor: background(),
          autoHideMenuBar: true,
          webPreferences: PREFS,
        },
      };
    }
    if (isExternalWebLink(url)) shell.openExternal(url);
    return { action: 'deny' };
  });
}

function main() {
  if (!app.requestSingleInstanceLock()) {
    app.quit();
    return;
  }
  app.enableSandbox();
  Menu.setApplicationMenu(null);
  app.on('web-contents-created', (_e, contents) => {
    hardenContents(contents);
    contents.on('did-create-window', (win) => {
      windows.add(win);
      win.on('closed', () => windows.delete(win));
    });
  });
  app.on('second-instance', () => {
    const win = [...windows][0];
    if (win) {
      if (win.isMinimized()) win.restore();
      win.focus();
    }
  });

  app.whenReady().then(async () => {
    const ses = session.defaultSession;
    ses.setPermissionRequestHandler((_c, _p, cb) => cb(false));
    ses.setPermissionCheckHandler(() => false);
    // The window may reach only the app's own address.
    ses.webRequest.onBeforeRequest((details, cb) => {
      const ok = port !== null && (isAppOrigin(details.url, port) || details.url.startsWith('devtools://'));
      cb({ cancel: !ok });
    });
    // The secret goes only to the app's own address. Any copy of the header
    // set by the page itself is dropped first.
    ses.webRequest.onBeforeSendHeaders((details, cb) => {
      const headers = details.requestHeaders;
      for (const k of Object.keys(headers)) if (k.toLowerCase() === HEADER.toLowerCase()) delete headers[k];
      if (port !== null && isAppOrigin(details.url, port)) headers[HEADER] = secret;
      cb({ requestHeaders: headers });
    });

    let ready;
    try {
      ready = await startCore();
    } catch (e) {
      dialog.showErrorBox('Crewline could not start', String(e.message || e));
      quitting = true;
      app.quit();
      return;
    }
    port = ready.port;
    const win = createWindow(ready.url);
    if (!app.isPackaged && process.env.CREWLINE_SPIKE_OUT) {
      require('../test/spike-driver')({ app, win, ready, coreLog, corePid: core.pid });
    }
    if (!app.isPackaged && process.env.CREWLINE_TEAMS_PROBE_OUT) {
      require('../test/teams-driver')({ app, win, session });
    }
  });

  app.on('window-all-closed', () => {
    sharing.dispose();
    quitting = true;
    stopCore();
    app.quit();
  });
  app.on('before-quit', (event) => {
    if (!sharing.confirmStopAndQuit([...windows][0] || null, { remainingWindows: 1 })) {
      event.preventDefault();
      return;
    }
    sharing.dispose();
    quitting = true;
    stopCore();
  });
}

main();
