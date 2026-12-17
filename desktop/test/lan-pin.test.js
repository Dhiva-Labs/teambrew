'use strict';
// The LAN pinning helper against fixed certificates made with openssl
// (test/fixtures/lan): a constrained CA, an intermediate, leaves for
// 192.168.1.20 and asha-laptop.local, and another team's CA and leaf.

const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');
const { X509Certificate } = require('node:crypto');

const { verifyPinned, makeVerifyProc, chainFromElectron, pinOf, ACCEPT, REJECT } = require('../src/lan-pin.js');

const dir = path.join(__dirname, 'fixtures', 'lan');
const read = (f) => fs.readFileSync(path.join(dir, f), 'utf8');
const x = (f) => new X509Certificate(read(f));

const ca = x('ca.pem');
const inter = x('inter.pem');
const leaf = x('leaf.pem');
const viaInter = x('leaf-via-inter.pem');
const otherCa = x('other-ca.pem');
const otherLeaf = x('leaf-other-ca.pem');
const PIN = read('ca.pin').trim();
const OTHER_PIN = read('other-ca.pin').trim();

test('the pin is the SHA-256 of the SPKI, as openssl computes it', () => {
  assert.strictEqual(pinOf(ca), PIN);
  assert.strictEqual(pinOf(otherCa), OTHER_PIN);
  // The Rust side's fixture: same hash in hex.
  const rust = path.join(__dirname, '..', '..', 'crates', 'core', 'tests', 'lan_fixtures');
  const hex = fs.readFileSync(path.join(rust, 'ca.spki.sha256'), 'utf8').trim();
  const b64 = pinOf(new X509Certificate(fs.readFileSync(path.join(rust, 'ca.pem'))));
  assert.strictEqual(Buffer.from(b64.replace(/-/g, '+').replace(/_/g, '/'), 'base64').toString('hex'), hex);
});

test('a good chain passes for the IP and the .local name', () => {
  for (const hostname of ['192.168.1.20', 'asha-laptop.local']) {
    const r = verifyPinned({ chain: [leaf, ca], hostname, pin: PIN });
    assert.deepStrictEqual(r, { ok: true, anchor: PIN }, hostname);
  }
});

test('through an intermediate, and with only a stored CA copy', () => {
  assert.ok(verifyPinned({ chain: [viaInter, inter, ca], hostname: '192.168.1.20', pin: PIN }).ok);
  assert.ok(verifyPinned({ chain: [viaInter, inter], hostname: '192.168.1.20', pin: PIN, storedCa: ca }).ok);
  assert.ok(verifyPinned({ chain: [leaf], hostname: '192.168.1.20', pin: PIN, storedCa: ca }).ok);
  // Without the intermediate the chain cannot reach the CA.
  const r = verifyPinned({ chain: [viaInter, ca], hostname: '192.168.1.20', pin: PIN });
  assert.strictEqual(r.ok, false);
  // A pin on the intermediate's key is accepted too, as the Rust verifier
  // does (crates/core/tests/lan_tls.rs): that key becomes the only anchor.
  const interPin = pinOf(inter);
  assert.deepStrictEqual(verifyPinned({ chain: [viaInter, inter, ca], hostname: '192.168.1.20', pin: interPin }), {
    ok: true,
    anchor: interPin,
  });
  // A pin on the leaf's own key anchors nothing.
  assert.strictEqual(verifyPinned({ chain: [viaInter, inter, ca], hostname: '192.168.1.20', pin: pinOf(viaInter) }).ok, false);
});

test('the wrong CA is refused, even when our CA is sent beside it', () => {
  assert.strictEqual(verifyPinned({ chain: [otherLeaf, otherCa], hostname: '192.168.1.20', pin: PIN }).ok, false);
  // A root hash match alone is not enough: our (public) CA plus their leaf.
  const r = verifyPinned({ chain: [otherLeaf, ca], hostname: '192.168.1.20', pin: PIN });
  assert.deepStrictEqual(r, { ok: false, reason: 'the chain does not reach the pinned CA' });
  // A stored copy that does not match the pin is ignored.
  assert.strictEqual(verifyPinned({ chain: [leaf], hostname: '192.168.1.20', pin: PIN, storedCa: otherCa }).ok, false);
  assert.strictEqual(verifyPinned({ chain: [leaf, ca], hostname: '192.168.1.20', pin: 'short' }).ok, false);
});

test('the wrong host is refused', () => {
  for (const hostname of ['192.168.1.21', 'other.local', 'example.com', '']) {
    const r = verifyPinned({ chain: [leaf, ca], hostname, pin: PIN });
    assert.strictEqual(r.ok, false, hostname);
  }
});

test('out-of-date certificates are refused', () => {
  const later = new Date(Date.UTC(2200, 0, 1));
  assert.match(verifyPinned({ chain: [leaf, ca], hostname: '192.168.1.20', pin: PIN, now: later }).reason, /out of date/);
  const earlier = new Date(Date.UTC(2000, 0, 1));
  assert.match(verifyPinned({ chain: [leaf, ca], hostname: '192.168.1.20', pin: PIN, now: earlier }).reason, /out of date/);
});

test('a CA presented as the leaf is refused', () => {
  assert.strictEqual(verifyPinned({ chain: [ca], hostname: '192.168.1.20', pin: PIN }).ok, false);
});

test('the Electron verify proc accepts and refuses', () => {
  const asElectron = (chain) => {
    let c;
    for (let i = chain.length - 1; i >= 0; i--) c = { data: chain[i].toString(), issuerCert: c };
    return c;
  };
  assert.strictEqual(chainFromElectron(asElectron([leaf, ca])).length, 2);
  const seen = [];
  const proc = makeVerifyProc({ pin: PIN }, (m) => seen.push(m));
  const run = (chain, hostname) => new Promise((resolve) => proc({ hostname, certificate: asElectron(chain) }, resolve));
  return (async () => {
    assert.strictEqual(await run([leaf, ca], '192.168.1.20'), ACCEPT);
    assert.strictEqual(await run([otherLeaf, otherCa], '192.168.1.20'), REJECT);
    assert.strictEqual(await run([leaf, ca], '10.0.0.9'), REJECT);
    assert.strictEqual(seen.length, 2);
    const stored = makeVerifyProc({ pin: PIN, storedCaPem: ca.toString() });
    const r = await new Promise((resolve) => stored({ hostname: '192.168.1.20', certificate: asElectron([leaf]) }, resolve));
    assert.strictEqual(r, ACCEPT);
  })();
});
