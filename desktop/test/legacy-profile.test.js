'use strict';
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { migrateLegacyProfile } = require('../src/legacy-profile');

function tmp() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'teambrew-profile-test-'));
}

function oldProfile(parent) {
  const dir = path.join(parent, 'Crewline');
  fs.mkdirSync(path.join(dir, 'Partitions', 'team-1'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'Preferences'), '{"x":1}');
  fs.writeFileSync(path.join(dir, 'Partitions', 'team-1', 'Cookies'), 'c');
  return dir;
}

test('moves the old Crewline profile to the new folder once', () => {
  const parent = tmp();
  const old = oldProfile(parent);
  const neu = path.join(parent, 'Teambrew');
  assert.equal(migrateLegacyProfile(neu), 'renamed');
  assert.ok(!fs.existsSync(old));
  assert.equal(fs.readFileSync(path.join(neu, 'Preferences'), 'utf8'), '{"x":1}');
  assert.equal(fs.readFileSync(path.join(neu, 'Partitions', 'team-1', 'Cookies'), 'utf8'), 'c');
  // Later starts leave a new old folder alone.
  oldProfile(parent);
  assert.equal(migrateLegacyProfile(neu), 'nothing');
  assert.ok(fs.existsSync(path.join(old, 'Preferences')));
  fs.rmSync(parent, { recursive: true, force: true });
});

test('does nothing without an old profile', () => {
  const parent = tmp();
  const neu = path.join(parent, 'Teambrew');
  assert.equal(migrateLegacyProfile(neu), 'nothing');
  assert.ok(!fs.existsSync(neu));
  fs.rmSync(parent, { recursive: true, force: true });
});

test('waits while the old app holds its profile', { skip: process.platform === 'win32' }, () => {
  const parent = tmp();
  const old = oldProfile(parent);
  fs.symlinkSync(`${os.hostname()}-${process.pid}`, path.join(old, 'SingletonLock'));
  const neu = path.join(parent, 'Teambrew');
  assert.equal(migrateLegacyProfile(neu), 'busy');
  assert.ok(fs.existsSync(old) && !fs.existsSync(neu));
  // A stale lock (a process that has gone) does not stop the move.
  fs.unlinkSync(path.join(old, 'SingletonLock'));
  fs.symlinkSync(`${os.hostname()}-999999999`, path.join(old, 'SingletonLock'));
  assert.equal(migrateLegacyProfile(neu), 'renamed');
  fs.rmSync(parent, { recursive: true, force: true });
});
