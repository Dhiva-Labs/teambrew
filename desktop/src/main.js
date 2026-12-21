'use strict';
// Teambrew's desktop window: a thin shell with no app logic (plan, D12).
// It starts `teambrew serve --desktop`, hands it a fresh launch secret on
// stdin, and adds that secret as a header only to requests for the app's
// own http://127.0.0.1:<port>. The page gets no Node.js, no preload and no
// messaging into this process.

const crypto = require('node:crypto');
const fs = require('node:fs');
const http = require('node:http');
const path = require('node:path');
const readline = require('node:readline');
const { spawn } = require('node:child_process');
const os = require('node:os');
const { app, BrowserWindow, Menu, dialog, nativeTheme, powerSaveBlocker, session, shell } = require('electron');
const { isAppOrigin, isExternalWebLink } = require('./origin');
const { pinTeamSession } = require('./lan-pin');
const { createSharingController } = require('./sharing');
const { migrateLegacyProfile } = require('./legacy-profile');
const { checkTeam, gestureGate, inviteLinkFromArgv, isTeamUrl, teamOpenRequest, withTeamCsp } = require('./teams');
const { answerClaudeTeam } = require('./claude-teams');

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

// The first start after the rename from Crewline moves the old Electron
// profile to this one (legacy-profile.js). While the old app still runs
// with it, nothing moves and this start stops at once, using a throwaway
// profile so that the real new one is not made empty.
let legacyProfile = 'nothing';
if (!profileDir) {
  try {
    legacyProfile = migrateLegacyProfile(app.getPath('userData'));
  } catch (e) {
    process.stderr.write(`teambrew: could not move the old Crewline profile: ${e.message}\n`);
  }
  if (legacyProfile === 'busy') app.setPath('userData', fs.mkdtempSync(path.join(os.tmpdir(), 'teambrew-wait-')));
}

// The bundled program: `teambrew` on Linux, `teambrew.exe` on Windows.
const CORE_NAME = process.platform === 'win32' ? 'teambrew.exe' : 'teambrew';

function teambrewBinary() {
  if (app.isPackaged) return path.join(process.resourcesPath, CORE_NAME);
  const bin = process.env.TEAMBREW_BIN || process.env.CREWLINE_BIN; // CREWLINE_BIN: the old name
  if (bin) return bin;
  const root = path.join(__dirname, '..', '..', 'target');
  const release = path.join(root, 'release', CORE_NAME);
  return fs.existsSync(release) ? release : path.join(root, 'debug', CORE_NAME);
}

/**
 * The environment for teambrew: everything this app has, with the Google
 * client variables only when they hold a value (an empty one would hide a
 * bundled google-client.json).
 */
function googleClientEnv(env) {
  const out = { ...env };
  for (const k of ['TEAMBREW_GOOGLE_CLIENT_ID', 'TEAMBREW_GOOGLE_CLIENT_SECRET', 'CREWLINE_GOOGLE_CLIENT_ID', 'CREWLINE_GOOGLE_CLIENT_SECRET']) {
    if (typeof out[k] === 'string' && out[k].trim() === '') delete out[k];
  }
  return out;
}

let core = null; // the teambrew child process
const coreLog = []; // its stderr lines, kept only for the dev spike driver
let port = null;
let secret = null;
let quitting = false;
const windows = new Set();
const copyViews = new Map(); // copy-view port -> { secret, url, teamId }
const copyViewWindows = new Map(); // teamId -> BrowserWindow
const sharing = createSharingController({
  powerSaveBlocker,
  showMessageBoxSync: (win, opts) => (win ? dialog.showMessageBoxSync(win, opts) : dialog.showMessageBoxSync(opts)),
});

/** Starts teambrew and waits for its ready line. */
function startCore() {
  secret = crypto.randomBytes(32).toString('hex');
  const args = ['serve', '--desktop'];
  const dataDir = argument('data-dir');
  if (dataDir) args.push('--data-dir', path.resolve(dataDir));
  // The environment passes through, so TEAMBREW_GOOGLE_CLIENT_ID and
  // TEAMBREW_GOOGLE_CLIENT_SECRET (a bundled Google client, docs/GOOGLE.md)
  // reach teambrew. A packaged build also finds google-client.json beside it.
  // windowsHide: teambrew.exe is a console program; no console window opens.
  core = spawn(teambrewBinary(), args, {
    stdio: ['pipe', 'pipe', 'pipe'],
    env: googleClientEnv(process.env),
    windowsHide: true,
  });
  // The secret goes in on stdin, never in argv or the environment.
  core.stdin.write(`${secret}\n`);
  core.stderr.on('data', (d) => {
    process.stderr.write(d);
    if (process.env.TEAMBREW_SPIKE_OUT) for (const l of String(d).split('\n')) if (l) coreLog.push(l);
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
      if (msg.event === 'sync.view' && typeof msg.port === 'number' && typeof msg.secret === 'string') {
        openCopyViewWindow(msg);
      }
      if (msg.event === 'claude.team' && typeof msg.id === 'string') {
        // Settings → Claude: a Claude key on a joined team, made with the
        // team window's sign-in (claude-teams.js). Answered on stdin.
        answerClaudeTeam(msg, { teamSession: prepareTeamSession }).then((answer) => {
          if (core && core.exitCode === null) core.stdin.write(`${JSON.stringify({ event: 'reply', id: msg.id, ...answer })}\n`);
        });
      }
      if (msg.event === 'ready') {
        // What this window can do for teambrew (api/window.rs).
        core.stdin.write(`${JSON.stringify({ event: 'window.hello', can: ['claude.team'] })}\n`);
        resolve(msg);
      }
      else if (msg.event === 'error') reject(new Error(msg.message));
    });
    core.on('exit', (code, signal) => {
      reject(new Error(`teambrew stopped before it was ready (${signal || code})`));
      if (!quitting) {
        dialog.showErrorBox('Teambrew stopped', 'The Teambrew program stopped unexpectedly. Your work up to the last change is saved.');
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
    title: 'Teambrew',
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

function openCopyViewWindow(msg) {
  const viewPort = msg.port;
  const viewUrl = `http://127.0.0.1:${viewPort}/`;
  copyViews.set(viewPort, { secret: msg.secret, url: viewUrl, teamId: msg.team_id });
  const existing = copyViewWindows.get(msg.team_id);
  if (existing && !existing.isDestroyed()) {
    if (existing.isMinimized()) existing.restore();
    existing.focus();
    return;
  }
  const win = createWindow(viewUrl);
  copyViewWindows.set(msg.team_id, win);
  win.on('closed', () => {
    if (copyViewWindows.get(msg.team_id) === win) copyViewWindows.delete(msg.team_id);
    copyViews.delete(viewPort);
  });
}

function isLocalOrigin(url) {
  return (port !== null && isAppOrigin(url, port)) || copyViewPortForUrl(url) !== null;
}

function copyViewPortForUrl(url) {
  for (const vp of copyViews.keys()) {
    if (isAppOrigin(url, vp)) return vp;
  }
  return null;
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
function askCore(pathname, method = 'GET', payload = null) {
  return new Promise((resolve, reject) => {
    const body = payload !== null ? JSON.stringify(payload) : null;
    const headers = { [HEADER]: secret, Accept: 'application/json' };
    if (body !== null) {
      headers['Content-Type'] = 'application/json';
      headers['Content-Length'] = Buffer.byteLength(body);
    }
    const req = http.request(
      { host: '127.0.0.1', port, path: pathname, method, headers },
      (res) => {
        let out = '';
        res.setEncoding('utf8');
        res.on('data', (d) => {
          out += d;
          if (out.length > 65536) req.destroy(new Error('answer too long'));
        });
        res.on('end', () => {
          try {
            const data = out ? JSON.parse(out) : {};
            if (res.statusCode !== 200) reject(new Error(data.error || `HTTP ${res.statusCode}`));
            else resolve(data);
          } catch (e) {
            reject(e);
          }
        });
      },
    );
    req.on('error', reject);
    if (body !== null) req.write(body);
    req.end();
  });
}

function hardenTeamSession(ses) {
  ses.setPermissionRequestHandler((_c, _p, cb) => cb(false));
  ses.setPermissionCheckHandler(() => false);
  ses.webRequest.onBeforeRequest((details, cb) => {
    const cur = teamSessions.get(ses);
    const ok = cur && (isTeamUrl(details.url, cur.origin) || details.url.startsWith('devtools://'));
    cb({ cancel: !ok });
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

async function openInviteUrl(inviteUrl) {
  if (!inviteUrl || port === null) return;
  try {
    const u = new URL(inviteUrl);
    const frag = u.hash.length > 1 ? new URLSearchParams(u.hash.slice(1)) : new URLSearchParams();
    const isLan = frag.has('ca') && frag.has('id');
    const win = [...windows][0] || null;
    const choice = dialog.showMessageBoxSync(win, {
      type: 'question',
      buttons: ['Cancel', 'Join and open'],
      defaultId: 1,
      cancelId: 0,
      title: 'Join team from invite link?',
      message: `Join the Teambrew team at ${u.host}?`,
      detail: isLan
        ? 'Teambrew will verify the pinned team certificate from this invite link before connecting.'
        : 'The team will open in its own window with its own sign-in.',
    });
    if (choice !== 1) return;
    const endpoint = isLan ? '/api/lan/join' : '/api/moves/teams';
    const body = isLan ? { invite_link: inviteUrl } : { address: inviteUrl };
    const team = await askCore(endpoint, 'POST', body);
    if (team && team.id) await openTeamWindow(team.id);
  } catch (e) {
    dialog.showErrorBox('Could not open invite link', String(e.message || e));
  }
}

/** A joined team's own session, set up as its window has it (its origin
 * only, no launch secret, its pinned CA), with no window opened. */
async function prepareTeamSession(id) {
  const answer = await askCore(`/api/moves/teams/${encodeURIComponent(id)}/open?json=1`);
  const team = checkTeam(answer, id, { allowLoopbackHttp: !app.isPackaged });
  if (!team) throw new Error('That team\'s address is not one Teambrew opens.');
  return { ses: setUpTeamSession(id, team), origin: team.origin, team };
}

function setUpTeamSession(id, team) {
  const ses = session.fromPartition(team.partition);
  const firstSetup = !teamSessions.has(ses);
  teamSessions.set(ses, { id, origin: team.origin, ca_pin: team.ca_pin });
  if (firstSetup) {
    hardenTeamSession(ses);
  }
  if (team.ca_pin) {
    // LAN teams pin strictly to their team CA in their own partition: system
    // roots are never trusted here (plan 2.7, section 10).
    pinTeamSession(ses, { pin: team.ca_pin }, (msg) => process.stderr.write(`teambrew: team ${id}: ${msg}\n`));
  }
  return ses;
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
    dialog.showErrorBox('Could not open the team', 'That team\'s address is not one Teambrew opens. Join it again with its https:// address.');
    return;
  }
  setUpTeamSession(id, team);
  const open = teamWindows.get(id);
  if (open && !open.isDestroyed()) {
    if (team.url !== `${team.origin}/` || open.webContents.getURL() !== team.url) open.loadURL(team.url);
    if (open.isMinimized()) open.restore();
    open.focus();
    return;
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
    if (t ? !isTeamUrl(url, t.origin) : !isLocalOrigin(url)) {
      event.preventDefault();
      openOutside(url);
    }
  });
  contents.on('will-redirect', (event, url) => {
    const t = team();
    if (t ? !isTeamUrl(url, t.origin) : !isLocalOrigin(url)) event.preventDefault();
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
    if (isLocalOrigin(url)) {
      // A new window of the app or copy view: same session, same rules, same header.
      return {
        action: 'allow',
        overrideBrowserWindowOptions: {
          width: 1100,
          height: 800,
          title: 'Teambrew',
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
  if (legacyProfile === 'busy') {
    app.whenReady().then(() => {
      dialog.showErrorBox(
        'Close Crewline first',
        'The old Crewline app is still open. Close it, then start Teambrew again: Teambrew moves your work over the first time it starts.',
      );
      app.quit();
    });
    return;
  }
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
  app.on('second-instance', (_event, argv) => {
    const win = [...windows][0];
    if (win) {
      if (win.isMinimized()) win.restore();
      win.focus();
    }
    const inv = inviteLinkFromArgv(argv);
    if (inv) openInviteUrl(inv);
  });

  app.whenReady().then(async () => {
    const ses = session.defaultSession;
    ses.setPermissionRequestHandler((_c, _p, cb) => cb(false));
    ses.setPermissionCheckHandler(() => false);
    // The window may reach only the app's own address or a local offline copy view.
    ses.webRequest.onBeforeRequest((details, cb) => {
      const ok =
        (port !== null && isAppOrigin(details.url, port)) ||
        copyViewPortForUrl(details.url) !== null ||
        details.url.startsWith('devtools://');
      cb({ cancel: !ok });
    });
    // Each loopback listener gets ONLY its own per-launch secret.
    ses.webRequest.onBeforeSendHeaders((details, cb) => {
      const headers = details.requestHeaders;
      for (const k of Object.keys(headers)) if (k.toLowerCase() === HEADER.toLowerCase()) delete headers[k];
      if (port !== null && isAppOrigin(details.url, port)) {
        headers[HEADER] = secret;
      } else {
        const vp = copyViewPortForUrl(details.url);
        if (vp !== null) headers[HEADER] = copyViews.get(vp).secret;
      }
      cb({ requestHeaders: headers });
    });

    let ready;
    try {
      ready = await startCore();
    } catch (e) {
      dialog.showErrorBox('Teambrew could not start', String(e.message || e));
      quitting = true;
      app.quit();
      return;
    }
    port = ready.port;
    const win = createWindow(ready.url);
    const initialInvite = inviteLinkFromArgv(process.argv);
    if (initialInvite) openInviteUrl(initialInvite);
    if (!app.isPackaged && process.env.TEAMBREW_SPIKE_OUT) {
      require('../test/spike-driver')({ app, win, ready, coreLog, corePid: core.pid });
    }
    if (!app.isPackaged && process.env.TEAMBREW_CLAUDE_PROBE_OUT) {
      require('../test/claude-teams-driver')({ app, win, prepareTeamSession });
    }
    if (!app.isPackaged && process.env.TEAMBREW_TEAMS_PROBE_OUT) {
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
