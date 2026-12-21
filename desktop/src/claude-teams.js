'use strict';
// One-click Claude for joined teams (Settings → Claude): teambrew asks this
// process, over its stdout, to make or revoke a Claude key on a team, and
// this process does it with the team window's own signed-in session, so the
// key is the person's, with their rights on the team. The answer goes back
// on teambrew's stdin. The page never sees the session or the request.
//
// Request:  {"event":"claude.team","id":..,"op":"mint","team_id":..,"name":..}
//           {"event":"claude.team","id":..,"op":"revoke","team_id":..,"token_id":..}
// Answer:   {"event":"reply","id":..,"ok":true,"token_id":..,"secret":..}
//           {"event":"reply","id":..,"ok":false,"error":"not_signed_in" | <message>}

const TOKEN_ID = /^[A-Za-z0-9-]{1,64}$/;

/**
 * @param {{ op: string, team_id: string, name?: string, token_id?: string }} msg
 * @param {{ teamSession(id: string): Promise<{ ses: any, origin: string }> }} deps
 */
async function answerClaudeTeam(msg, deps) {
  try {
    const { ses, origin } = await deps.teamSession(String(msg.team_id || ''));
    const cookies = await ses.cookies.get({ url: origin });
    if (!cookies.length) return { ok: false, error: 'not_signed_in' };
    // The session's cookies, sent as a same-origin request from the team's
    // own origin (the team server's CSRF rule).
    const headers = {
      'Content-Type': 'application/json',
      Accept: 'application/json',
      Origin: origin,
      Cookie: cookies.map((c) => `${c.name}=${c.value}`).join('; '),
    };
    let url;
    let body;
    if (msg.op === 'mint') {
      const name = String(msg.name || 'Claude').slice(0, 80);
      url = `${origin}/api/ai/tokens`;
      body = { name, access: 'read_write', channel: 'http', projects: null, expires_in_days: null };
    } else if (msg.op === 'revoke') {
      if (!TOKEN_ID.test(String(msg.token_id || ''))) return { ok: false, error: 'bad token id' };
      url = `${origin}/api/ai/tokens/${encodeURIComponent(msg.token_id)}/revoke`;
      body = {};
    } else {
      return { ok: false, error: `unknown op ${msg.op}` };
    }
    const res = await ses.fetch(url, { method: 'POST', headers, body: JSON.stringify(body), credentials: 'omit', redirect: 'error' });
    const text = await res.text();
    let data = null;
    try {
      data = text ? JSON.parse(text) : null;
    } catch {
      data = null;
    }
    if (res.status === 401) return { ok: false, error: 'not_signed_in' };
    // A revoked or gone token is already what was asked.
    if (msg.op === 'revoke' && res.status === 404) return { ok: true };
    if (!res.ok) return { ok: false, error: (data && data.error) || `The team answered ${res.status}.` };
    if (msg.op === 'revoke') return { ok: true };
    const id = data && data.token && data.token.id;
    const secret = data && data.secret;
    if (typeof id !== 'string' || typeof secret !== 'string') return { ok: false, error: 'The team did not send a key.' };
    return { ok: true, token_id: id, secret };
  } catch (e) {
    return { ok: false, error: String((e && e.message) || e) };
  }
}

module.exports = { answerClaudeTeam };
