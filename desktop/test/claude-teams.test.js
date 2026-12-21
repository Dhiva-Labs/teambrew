'use strict';
const test = require('node:test');
const assert = require('node:assert');
const { answerClaudeTeam } = require('../src/claude-teams');

function fakeSession({ cookies = [{ name: 'tb_session', value: 's1' }], answer = { status: 200, body: {} } } = {}) {
  const calls = [];
  return {
    calls,
    cookies: { get: async () => cookies },
    fetch: async (url, opts) => {
      calls.push({ url, opts });
      const a = typeof answer === 'function' ? answer(url, opts) : answer;
      return { status: a.status, ok: a.status >= 200 && a.status < 300, text: async () => JSON.stringify(a.body) };
    },
  };
}

const deps = (ses) => ({ teamSession: async (id) => (id === 't1' ? { ses, origin: 'https://team.example' } : Promise.reject(new Error('no such team'))) });

test('mint posts as the signed-in person, from the team origin', async () => {
  const ses = fakeSession({ answer: { status: 200, body: { token: { id: 'tok-1' }, secret: 'crw_x' } } });
  const r = await answerClaudeTeam({ op: 'mint', team_id: 't1', name: 'Claude Code on laptop' }, deps(ses));
  assert.deepStrictEqual(r, { ok: true, token_id: 'tok-1', secret: 'crw_x' });
  const c = ses.calls[0];
  assert.strictEqual(c.url, 'https://team.example/api/ai/tokens');
  assert.strictEqual(c.opts.headers.Origin, 'https://team.example');
  assert.strictEqual(c.opts.headers.Cookie, 'tb_session=s1');
  assert.deepStrictEqual(JSON.parse(c.opts.body), { name: 'Claude Code on laptop', access: 'read_write', channel: 'http', projects: null, expires_in_days: null });
});

test('signed out: no cookies, or a 401, says so', async () => {
  assert.deepStrictEqual(await answerClaudeTeam({ op: 'mint', team_id: 't1', name: 'x' }, deps(fakeSession({ cookies: [] }))), { ok: false, error: 'not_signed_in' });
  const r = await answerClaudeTeam({ op: 'mint', team_id: 't1', name: 'x' }, deps(fakeSession({ answer: { status: 401, body: { error: 'Sign in' } } })));
  assert.deepStrictEqual(r, { ok: false, error: 'not_signed_in' });
});

test('revoke: only well-formed ids, and a gone token is fine', async () => {
  const ses = fakeSession({ answer: { status: 404, body: { error: 'not found' } } });
  assert.deepStrictEqual(await answerClaudeTeam({ op: 'revoke', team_id: 't1', token_id: 'abc-1' }, deps(ses)), { ok: true });
  assert.strictEqual(ses.calls[0].url, 'https://team.example/api/ai/tokens/abc-1/revoke');
  assert.strictEqual((await answerClaudeTeam({ op: 'revoke', team_id: 't1', token_id: '../x' }, deps(ses))).ok, false);
});

test('errors are answers, never throws', async () => {
  assert.strictEqual((await answerClaudeTeam({ op: 'mint', team_id: 'nope' }, deps(fakeSession()))).error, 'no such team');
  assert.strictEqual((await answerClaudeTeam({ op: 'steal', team_id: 't1' }, deps(fakeSession()))).ok, false);
  const r = await answerClaudeTeam({ op: 'mint', team_id: 't1' }, deps(fakeSession({ answer: { status: 403, body: { error: 'Only an active person can make tokens.' } } })));
  assert.deepStrictEqual(r, { ok: false, error: 'Only an active person can make tokens.' });
});
