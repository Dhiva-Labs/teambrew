'use strict';
// Certificate pinning for "Join a team" windows of teams on the local
// network (plan 2.7, section 10, D12). Set only on a LAN team's session
// partition; teams on public servers keep Chromium's normal checks.
//
// A certificate is accepted only if the leaf verifies, through any
// intermediates the server sent (each a CA certificate and in date), up to
// the pinned CA key, is itself in date, is for TLS servers, and matches the
// host or IP. A root hash that matches is never enough on its own.
//
// The pin is the SHA-256 of the CA's SubjectPublicKeyInfo (DER), base64url,
// as the invite link's `ca=` carries it. The CA certificate is found in the
// chain the server sends (a LAN host sends leaf + CA), or in a copy stored
// at join time.

const crypto = require('node:crypto');
const net = require('node:net');

const SERVER_AUTH = '1.3.6.1.5.5.7.3.1';
const MAX_DEPTH = 6;

// Chromium net error codes the verify proc answers with.
const ACCEPT = 0;
const REJECT = -2;
const USE_CHROMIUM = -3;

function b64url(buf) {
  return Buffer.from(buf).toString('base64').replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function spkiSha256(x509) {
  return crypto.createHash('sha256').update(x509.publicKey.export({ type: 'spki', format: 'der' })).digest();
}

/** The pin of a certificate, base64url. */
function pinOf(x509) {
  return b64url(spkiSha256(x509));
}

function pinBytes(pin) {
  const s = String(pin).replace(/-/g, '+').replace(/_/g, '/');
  const b = Buffer.from(s + '='.repeat((4 - (s.length % 4)) % 4), 'base64');
  if (b.length !== 32) throw new Error('a CA pin is 32 bytes');
  return b;
}

function samePin(x509, pin) {
  const a = spkiSha256(x509);
  return a.length === pin.length && crypto.timingSafeEqual(a, pin);
}

function dateOf(x509, which) {
  const d = x509[which + 'Date'];
  return d instanceof Date ? d : new Date(x509[which]);
}

function inDate(x509, now) {
  return dateOf(x509, 'validFrom') <= now && now <= dateOf(x509, 'validTo');
}

function signedBy(child, issuer) {
  try {
    return child.checkIssued(issuer) && child.verify(issuer.publicKey);
  } catch {
    return false;
  }
}

function hostMatches(leaf, hostname) {
  const h = String(hostname || '').replace(/^\[|\]$/g, '');
  if (!h) return false;
  if (net.isIP(h)) return leaf.checkIP(h) !== undefined;
  return leaf.checkHost(h, { subject: 'never', wildcards: false }) !== undefined;
}

/**
 * Checks a presented chain against a pin.
 * @param {object} o
 * @param {crypto.X509Certificate[]} o.chain leaf first, then what the server sent
 * @param {string} o.hostname the host or IP the window connected to
 * @param {string} o.pin base64url SHA-256 of the CA's SPKI
 * @param {crypto.X509Certificate} [o.storedCa] a CA copy kept at join time
 * @param {Date} [o.now]
 * @returns {{ok: true, anchor: string} | {ok: false, reason: string}}
 */
function verifyPinned({ chain, hostname, pin, storedCa, now = new Date() }) {
  let want;
  try {
    want = pinBytes(pin);
  } catch (e) {
    return { ok: false, reason: e.message };
  }
  if (!Array.isArray(chain) || chain.length === 0) return { ok: false, reason: 'no certificate' };
  const leaf = chain[0];
  if (leaf.ca) return { ok: false, reason: 'the server certificate is a CA' };
  if (!inDate(leaf, now)) return { ok: false, reason: 'the server certificate is out of date' };
  if (Array.isArray(leaf.keyUsage) && !leaf.keyUsage.includes(SERVER_AUTH)) {
    return { ok: false, reason: 'the server certificate is not for TLS servers' };
  }
  if (!hostMatches(leaf, hostname)) return { ok: false, reason: `the certificate is not for ${hostname}` };

  const anchors = [storedCa, ...chain.slice(1)].filter((c) => c && samePin(c, want));
  const pool = chain.slice(1).filter((c) => !samePin(c, want));
  let current = leaf;
  const used = new Set();
  for (let depth = 0; depth <= MAX_DEPTH; depth++) {
    const anchor = anchors.find((a) => signedBy(current, a));
    if (anchor) {
      if (!anchor.ca) return { ok: false, reason: 'the pinned certificate is not a CA' };
      if (!inDate(anchor, now)) return { ok: false, reason: 'the pinned CA certificate is out of date' };
      return { ok: true, anchor: pinOf(anchor) };
    }
    const idx = pool.findIndex((c, i) => !used.has(i) && signedBy(current, c));
    if (idx < 0) return { ok: false, reason: 'the chain does not reach the pinned CA' };
    used.add(idx);
    const next = pool[idx];
    if (!next.ca) return { ok: false, reason: 'an intermediate is not a CA certificate' };
    if (!inDate(next, now)) return { ok: false, reason: 'an intermediate is out of date' };
    current = next;
  }
  return { ok: false, reason: 'the chain is too long' };
}

/** Electron's Certificate (data + issuerCert ...) to X509Certificates. */
function chainFromElectron(cert) {
  const out = [];
  const seen = new Set();
  let c = cert;
  while (c && out.length < MAX_DEPTH + 2) {
    if (!c.data || seen.has(c.data)) break;
    seen.add(c.data);
    out.push(new crypto.X509Certificate(c.data));
    c = c.issuerCert;
  }
  return out;
}

/**
 * A setCertificateVerifyProc callback for one team's session.
 * @param {{pin: string, storedCaPem?: string}} team
 * @param {(msg: string) => void} [log]
 */
function makeVerifyProc(team, log = () => {}) {
  const storedCa = team.storedCaPem ? new crypto.X509Certificate(team.storedCaPem) : undefined;
  return (request, callback) => {
    let result;
    try {
      result = verifyPinned({ chain: chainFromElectron(request.certificate), hostname: request.hostname, pin: team.pin, storedCa });
    } catch (e) {
      result = { ok: false, reason: String(e && e.message) };
    }
    if (!result.ok) log(`refused ${request.hostname}: ${result.reason}`);
    callback(result.ok ? ACCEPT : REJECT);
  };
}

/** Pins a LAN team's session (`session.fromPartition('persist:team-<id>')`). */
function pinTeamSession(session, team, log) {
  session.setCertificateVerifyProc(makeVerifyProc(team, log));
}

module.exports = {
  ACCEPT,
  REJECT,
  USE_CHROMIUM,
  pinOf,
  verifyPinned,
  chainFromElectron,
  makeVerifyProc,
  pinTeamSession,
};
