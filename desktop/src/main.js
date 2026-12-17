'use strict';
// Crewline's desktop window: a thin shell with no app logic (plan, D12).
// It starts `crewline serve --desktop`, hands it a fresh launch secret on
// stdin, and adds that secret as a header only to requests for the app's
// own http://127.0.0.1:<port>. The page gets no Node.js, no preload and no
// messaging into this process.

const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const readline = require('node:readline');
const { spawn } = require('node:child_process');
const { app, BrowserWindow, Menu, dialog, nativeTheme, session, shell } = require('electron');
const { isAppOrigin, isExternalWebLink } = require('./origin');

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
  win.on('closed', () => windows.delete(win));
  win.once('ready-to-show', () => win.show());
  if (url) win.loadURL(url);
  return win;
}

function hardenContents(contents) {
  contents.on('will-navigate', (event, url) => {
    if (!isAppOrigin(url, port)) {
      event.preventDefault();
      if (isExternalWebLink(url)) shell.openExternal(url);
    }
  });
  contents.on('will-redirect', (event, url) => {
    if (!isAppOrigin(url, port)) event.preventDefault();
  });
  contents.on('will-attach-webview', (event) => event.preventDefault());
  contents.setWindowOpenHandler(({ url }) => {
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
  });

  app.on('window-all-closed', () => {
    quitting = true;
    stopCore();
    app.quit();
  });
  app.on('before-quit', () => {
    quitting = true;
    stopCore();
  });
}

main();
