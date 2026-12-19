'use strict';
// The rules for "Join a team" windows (plan, 2.3 and section 10), kept
// apart from Electron so they can be tested on their own:
// - one persistent session partition per team, apart from the desktop
//   workspace and from every other team
// - each window may load only its team's origin: https, or plain http on
//   this computer's loopback (a server on the same machine)
// - no preload, no Node.js, no launch secret
// The page asks for a team window by opening the app's own
// /api/moves/teams/<id>/open; the shell turns that into the team's window,
// after asking the app (with the secret) which origin the team has.

const { isAppOrigin } = require('./origin');

const OPEN_PATH = /^\/api\/moves\/teams\/([a-z0-9-]{1,64})\/open$/;
const ID = /^[a-z0-9-]{1,64}$/;
const CA_PIN = /^[A-Za-z0-9_-]{43}$/;
const LOOPBACK = new Set(['127.0.0.1', 'localhost', '[::1]']);

/** Extracts a Crewline LAN/server invite URL from CLI argv, if any. */
function inviteLinkFromArgv(argv) {
  if (!Array.isArray(argv)) return null;
  for (const raw of argv) {
    if (typeof raw !== 'string') continue;
    const val = raw.startsWith('--open-invite=') ? raw.slice('--open-invite='.length) : raw;
    if (!val.startsWith('https://')) continue;
    try {
      const u = new URL(val);
      if (u.pathname === '/invite' && u.hash.length > 1) {
        const frag = new URLSearchParams(u.hash.slice(1));
        if ((frag.has('ca') && frag.has('id')) || frag.has('token')) {
          return val;
        }
      }
    } catch {
      // ignore non-URL args
    }
  }
  return null;
}

/** The team id when `url` is the app asking to open a joined team, else null. */
function teamOpenRequest(url, port) {
  if (!isAppOrigin(url, port)) return null;
  const u = new URL(url);
  if (u.search || u.hash) return null;
  const m = OPEN_PATH.exec(u.pathname);
  return m ? m[1] : null;
}

/** A team's origin, checked again here, or null. */
function teamOrigin(value) {
  let u;
  try {
    u = new URL(value);
  } catch {
    return null;
  }
  if (u.username || u.password) return null;
  if (u.protocol === 'https:') return u.origin;
  if (u.protocol === 'http:' && LOOPBACK.has(u.hostname)) return u.origin;
  return null;
}

/** Is `url` on the team's own origin? Parsed, never matched as a string. */
function isTeamUrl(url, origin) {
  let u;
  try {
    u = new URL(url);
  } catch {
    return false;
  }
  return !u.username && !u.password && u.origin === origin && teamOrigin(origin) === origin;
}

/** The persistent session partition of a team. */
function partitionFor(id) {
  if (!ID.test(String(id))) throw new Error('bad team id');
  return `persist:team-${id}`;
}

/** Checks the app's answer about a team before any window opens. Plain
 * http on loopback is for development and tests: an installed app opens
 * teams over https only (plan, section 10). */
function checkTeam(info, id, { allowLoopbackHttp = false } = {}) {
  if (!info || info.id !== id) return null;
  const origin = teamOrigin(info.origin);
  if (!origin || origin !== info.origin) return null;
  if (origin.startsWith('http:') && !allowLoopbackHttp) return null;
  if (!isTeamUrl(info.url, origin)) return null;
  let caPin = null;
  if (info.ca_pin !== undefined && info.ca_pin !== null) {
    if (typeof info.ca_pin !== 'string' || !CA_PIN.test(info.ca_pin)) return null;
    caPin = info.ca_pin;
  }
  return {
    id,
    origin,
    url: info.url,
    name: String(info.name || origin).slice(0, 80),
    partition: partitionFor(id),
    ca_pin: caPin,
  };
}

/** A content security policy added to every team page, on top of the
 * server's own: browsers apply both, so it can only tighten. */
const TEAM_CSP =
  "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; " +
  "connect-src 'self'; manifest-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

/** Response headers with the team CSP added (never replacing the server's). */
function withTeamCsp(headers) {
  const out = { ...headers };
  const key = Object.keys(out).find((k) => k.toLowerCase() === 'content-security-policy');
  const existing = key ? [].concat(out[key]) : [];
  if (key) delete out[key];
  out['Content-Security-Policy'] = [...existing, TEAM_CSP];
  return out;
}

/** Input types that count as the person acting on the page. */
const GESTURES = new Set(['mouseDown', 'mouseUp', 'keyDown', 'rawKeyDown', 'char', 'touchStart', 'gestureTap']);

/** A team page is remote content: it may open the system browser only
 * right after the person clicked or typed, and once per gesture, so a
 * script cannot open tab after tab on its own. */
function gestureGate({ windowMs = 1500, now = Date.now } = {}) {
  let last = 0;
  return {
    note(type) {
      if (GESTURES.has(type)) last = now();
    },
    take() {
      const ok = last > 0 && now() - last <= windowMs;
      last = 0;
      return ok;
    },
  };
}

module.exports = { teamOpenRequest, teamOrigin, isTeamUrl, partitionFor, checkTeam, withTeamCsp, TEAM_CSP, gestureGate, inviteLinkFromArgv };
