'use strict';
const test = require('node:test');
const assert = require('node:assert');
const { isAppOrigin, isExternalWebLink } = require('../src/origin');

test('only the exact app origin gets the secret', () => {
  assert.ok(isAppOrigin('http://127.0.0.1:4100/', 4100));
  assert.ok(isAppOrigin('http://127.0.0.1:4100/api/live?x=1', 4100));
  for (const url of [
    'http://localhost:4100/',
    'http://127.0.0.1:4101/',
    'https://127.0.0.1:4100/',
    'http://127.0.0.1/',
    'http://127.0.0.1.evil.example:4100/',
    'http://user:pw@127.0.0.1:4100/',
    'http://[::1]:4100/',
    'ws://127.0.0.1:4100/',
    'file:///etc/passwd',
    'not a url',
  ]) {
    assert.equal(isAppOrigin(url, 4100), false, url);
  }
});

test('the hex form of 127.0.0.1 is normalised by the URL parser, and still the same host', () => {
  // WHATWG URL turns 0x7f.0.0.1 into 127.0.0.1, which is the same address.
  assert.equal(new URL('http://0x7f.0.0.1:4100/').hostname, '127.0.0.1');
});

test('only web links open in the system browser', () => {
  assert.ok(isExternalWebLink('https://dhivalabs.com/'));
  assert.ok(!isExternalWebLink('file:///etc/passwd'));
  assert.ok(!isExternalWebLink('javascript:alert(1)'));
  assert.ok(!isExternalWebLink('smb://server/share'));
});
