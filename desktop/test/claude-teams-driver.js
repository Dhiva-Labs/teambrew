'use strict';
// A probe of one-click Claude for a joined team, in real Electron. Loaded
// only by an unpackaged app run with TEAMBREW_CLAUDE_PROBE_OUT set, against a
// throwaway team server at TEAMBREW_CLAUDE_PROBE_TEAM, signed in as
// TEAMBREW_CLAUDE_PROBE_EMAIL with the password in the file
// TEAMBREW_CLAUDE_PROBE_PASSWORD_FILE. Run it with a throwaway HOME: it
// connects and disconnects Claude Code there.
//
// It joins the team from the app's page, checks that connecting is refused
// as signed out, signs in to the team in the team's own partition, then
// connects Claude Code to the team from the page and checks that the key was
// made on the team as that person, and that Disconnect revokes it there.

const fs = require('node:fs');

module.exports = function claudeTeamsProbe({ app, win, prepareTeamSession }) {
  const out = { steps: [] };
  const origin = process.env.TEAMBREW_CLAUDE_PROBE_TEAM;
  const finish = () => {
    fs.writeFileSync(process.env.TEAMBREW_CLAUDE_PROBE_OUT, JSON.stringify(out, null, 2));
    app.quit();
  };
  const page = (js) => win.webContents.executeJavaScript(`(async () => { ${js} })()`);
  win.webContents.once('did-finish-load', async () => {
    try {
      const team = await page(`
        const h = { 'Content-Type': 'application/json' };
        await fetch('/api/moves/start', { method: 'POST', headers: h, body: JSON.stringify({ your_name: 'Probe', workspace_name: 'Probe workspace' }) });
        return (await fetch('/api/moves/teams', { method: 'POST', headers: h, body: JSON.stringify({ address: ${JSON.stringify(origin)}, name: 'Probe Team' }) })).json();
      `);
      out.team = team;
      const post = (path, body) => page(`
        const r = await fetch(${JSON.stringify(path)}, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: ${JSON.stringify(JSON.stringify(body))} });
        return r.json();
      `);
      const status = await page(`return (await fetch('/api/ai/claude/clients')).json();`);
      out.steps.push({ step: 'status', team_keys: status.team_keys, teams: status.teams.map((t) => t.name) });

      const signedOut = await post('/api/ai/claude/connect', { client: 'claude-code', team: team.id });
      out.steps.push({ step: 'connect while signed out', ok: signedOut.ok, error: signedOut.error });

      // Sign in to the team in its own partition, as its window would.
      const { ses } = await prepareTeamSession(team.id);
      const password = fs.readFileSync(process.env.TEAMBREW_CLAUDE_PROBE_PASSWORD_FILE, 'utf8').trim();
      const signin = await ses.fetch(`${origin}/api/auth/signin`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', Origin: origin },
        body: JSON.stringify({ email: process.env.TEAMBREW_CLAUDE_PROBE_EMAIL, password }),
        credentials: 'include',
      });
      out.steps.push({ step: 'sign in to the team', status: signin.status, cookies: (await ses.cookies.get({ url: origin })).length });

      const made = await post('/api/ai/claude/connect', { client: 'claude-code', team: team.id });
      out.steps.push({
        step: 'connect signed in',
        ok: made.ok,
        error: made.error,
        state: made.status && made.status.state,
        has_secret_in_answer: JSON.stringify(made).includes('crw_'),
      });
      const cfg = JSON.parse(fs.readFileSync(`${process.env.HOME}/.claude.json`, 'utf8'));
      const entry = cfg.mcpServers && cfg.mcpServers[made.outcome && made.outcome.entry_name];
      out.steps.push({
        step: 'entry written',
        name: made.outcome && made.outcome.entry_name,
        args: entry && entry.args,
        token_id: entry && entry.env.TEAMBREW_TOKEN_ID,
        token_shape: entry && /^crw_[0-9a-f]{64}$/.test(entry.env.TEAMBREW_TOKEN),
      });
      const cookieHeader = (await ses.cookies.get({ url: origin })).map((c) => `${c.name}=${c.value}`).join('; ');
      const list = async () => (await (await ses.fetch(`${origin}/api/ai/tokens`, { headers: { Cookie: cookieHeader, Origin: origin }, credentials: 'omit' })).json()).tokens;
      const before = (await list()).filter((t) => t.id === (entry && entry.env.TEAMBREW_TOKEN_ID));
      out.steps.push({ step: 'token on the team', found: before.map((t) => ({ name: t.name, channel: t.channel, access: t.access, revoked: !!t.revoked_at })) });

      const gone = await post('/api/ai/claude/disconnect', { client: 'claude-code', team: team.id });
      const after = (await list()).filter((t) => t.id === (entry && entry.env.TEAMBREW_TOKEN_ID));
      out.steps.push({ step: 'disconnect', ok: gone.ok, revoked_on_team: after.map((t) => !!t.revoked_at) });
    } catch (e) {
      out.error = String((e && e.stack) || e);
    }
    finish();
  });
};
