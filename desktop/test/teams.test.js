'use strict';
const test = require('node:test');
const assert = require('node:assert');
const { teamOpenRequest, teamOrigin, isTeamUrl, partitionFor, checkTeam, withTeamCsp, TEAM_CSP, gestureGate, inviteLinkFromArgv } = require('../src/teams');

const ID = '01a285a4-d7fa-7432-86f7-9fb1337f2e72';

test('only the app itself can ask for a team window', () => {
  assert.equal(teamOpenRequest(`http://127.0.0.1:4100/api/moves/teams/${ID}/open`, 4100), ID);
  for (const url of [
    `http://127.0.0.1:4101/api/moves/teams/${ID}/open`,
    `http://localhost:4100/api/moves/teams/${ID}/open`,
    `https://evil.example/api/moves/teams/${ID}/open`,
    `http://127.0.0.1:4100/api/moves/teams/${ID}/open?json=1`,
    `http://127.0.0.1:4100/api/moves/teams/${ID}/open#x`,
    'http://127.0.0.1:4100/api/moves/teams/../open',
    'http://127.0.0.1:4100/api/moves/teams/UPPER/open',
    `http://127.0.0.1:4100/api/moves/teams/${ID}/open/extra`,
    'http://127.0.0.1:4100/p/WEB',
  ]) {
    assert.equal(teamOpenRequest(url, 4100), null, url);
  }
});

test('a team is https, or plain http only on this computer', () => {
  assert.equal(teamOrigin('https://plan.example.com/x'), 'https://plan.example.com');
  assert.equal(teamOrigin('https://plan.example.com:443/'), 'https://plan.example.com');
  assert.equal(teamOrigin('http://127.0.0.1:27128/'), 'http://127.0.0.1:27128');
  assert.equal(teamOrigin('http://localhost:8080'), 'http://localhost:8080');
  for (const bad of ['http://plan.example.com', 'ftp://x.example', 'file:///etc/passwd', 'javascript:alert(1)',
    'https://u:p@plan.example.com', 'not a url', 'http://127.0.0.2/']) {
    assert.equal(teamOrigin(bad), null, bad);
  }
});

test('a team window stays on its own origin', () => {
  const o = 'https://plan.example.com';
  assert.ok(isTeamUrl('https://plan.example.com/', o));
  assert.ok(isTeamUrl('https://plan.example.com/p/WEB?x=1#y', o));
  for (const url of ['https://plan.example.com.evil.example/', 'http://plan.example.com/', 'https://plan.example.com:8443/',
    'https://evil.example/?https://plan.example.com', 'https://user@plan.example.com/', 'about:blank']) {
    assert.equal(isTeamUrl(url, o), false, url);
  }
  // An origin that is not a team origin never matches.
  assert.equal(isTeamUrl('http://plan.example.com/', 'http://plan.example.com'), false);
});

test('each team has its own persistent partition', () => {
  assert.equal(partitionFor(ID), `persist:team-${ID}`);
  assert.throws(() => partitionFor('../default'));
  assert.throws(() => partitionFor(''));
});

test("the app's answer is checked before a window opens", () => {
  const good = { id: ID, name: 'Acme', origin: 'https://plan.example.com', url: 'https://plan.example.com/invite#token=a' };
  assert.deepEqual(checkTeam(good, ID), { ...good, partition: `persist:team-${ID}`, ca_pin: null });
  const pin = 'A'.repeat(43);
  assert.deepEqual(checkTeam({ ...good, ca_pin: pin }, ID), { ...good, partition: `persist:team-${ID}`, ca_pin: pin });
  assert.equal(checkTeam({ ...good, ca_pin: 'not-a-valid-pin' }, ID), null);
  assert.equal(checkTeam({ ...good, id: 'other' }, ID), null);
  assert.equal(checkTeam({ ...good, url: 'https://evil.example/' }, ID), null);
  assert.equal(checkTeam({ ...good, origin: 'http://plan.example.com', url: 'http://plan.example.com/' }, ID), null);
  assert.equal(checkTeam({ ...good, origin: 'https://plan.example.com/' }, ID), null);
  assert.equal(checkTeam(null, ID), null);
  // Plain http on loopback only where the shell allows it (not in an installed app).
  const local = { id: ID, name: 'Here', origin: 'http://127.0.0.1:27128', url: 'http://127.0.0.1:27128/' };
  assert.equal(checkTeam(local, ID), null);
  assert.equal(checkTeam(local, ID, { allowLoopbackHttp: true }).origin, 'http://127.0.0.1:27128');
});

test("the team CSP is added beside the server's own, never replacing it", () => {
  const h = withTeamCsp({ 'content-security-policy': ["default-src 'none'"], 'x-other': ['1'] });
  assert.deepEqual(h['Content-Security-Policy'], ["default-src 'none'", TEAM_CSP]);
  assert.equal(h['content-security-policy'], undefined);
  assert.deepEqual(h['x-other'], ['1']);
  assert.deepEqual(withTeamCsp({})['Content-Security-Policy'], [TEAM_CSP]);
  assert.match(TEAM_CSP, /script-src 'self'/);
  assert.match(TEAM_CSP, /frame-ancestors 'none'/);
});

test('a team page opens the system browser only after a click, once per click', () => {
  let t = 1000;
  const g = gestureGate({ windowMs: 1500, now: () => t });
  assert.equal(g.take(), false, 'no gesture yet');
  g.note('mouseMove');
  assert.equal(g.take(), false, 'moving the mouse is not a gesture');
  g.note('mouseDown');
  t += 200;
  assert.equal(g.take(), true);
  assert.equal(g.take(), false, 'one click opens one tab');
  g.note('keyDown');
  t += 5000;
  assert.equal(g.take(), false, 'too long after the key press');
});

test('inviteLinkFromArgv detects LAN and server invite URLs', () => {
  const lan = 'https://192.168.1.5:47300/invite#t=abc&ca=' + 'A'.repeat(43) + '&id=inst-1';
  assert.equal(inviteLinkFromArgv(['electron', '.', lan]), lan);
  assert.equal(inviteLinkFromArgv(['electron', `--open-invite=${lan}`]), lan);
  assert.equal(inviteLinkFromArgv(['electron', '.', 'http://192.168.1.5/invite#t=abc']), null);
  assert.equal(inviteLinkFromArgv(['electron', '.', 'https://192.168.1.5/p/WEB']), null);
});
