// /admin#keys: Keys and ownership (docs/OFFICE-SERVER.md). The team CA
// and instance key of an office LAN box, the admin key, the key exchange
// in use, and handing over ownership. Every change asks for the password
// again, and the authenticator code when two-factor sign-in is on.
import { useEffect, useState } from 'react';
import { errorText, server, type Me, type UserRow } from './client';

type Keys = {
  lan_box: boolean;
  public_url: string;
  can_change: boolean;
  ca: { fingerprint: string; sha256: string; not_after: string; certificate_sha256: string } | null;
  instance_key: string | null;
  key_exchange: string[];
  admin_key: { recovery_until: string | null };
};

type Action = 'admin-key' | 'rotate-ca' | 'rotate-instance-key' | 'transfer';

const ACTIONS: Record<Action, { title: string; warn: string; button: string }> = {
  'admin-key': {
    title: 'Make a new admin key',
    warn: 'The admin key is your way back in if you lose your password or authenticator: it resets the owner’s password and clears two-factor sign-in. It works once, for 7 days. Any older admin key stops working now. Keep it somewhere safe, away from this computer.',
    button: 'Make the new admin key',
  },
  'rotate-ca': {
    title: 'Rotate the team certificate (CA)',
    warn: 'Every teammate’s app stops trusting this server until they check the new fingerprint and join again. Send them a new invite link afterwards. The server restarts to use the new certificate (systemd starts it again on its own; if you run it by hand, start it again).',
    button: 'Rotate the team CA',
  },
  'rotate-instance-key': {
    title: 'Rotate the instance key',
    warn: 'Teammates’ apps no longer recognise this server until they join again with a new invite link. The server restarts to use the new key.',
    button: 'Rotate the instance key',
  },
  transfer: {
    title: 'Hand over ownership',
    warn: 'They become the owner, with every right you have now. You stay on as an admin. Only they can hand it back.',
    button: 'Hand over ownership',
  },
};

function ConfirmBox({ action, me, people, onDone, onCancel }: {
  action: Action;
  me: Me;
  people: UserRow[];
  onDone: (result: Record<string, unknown>) => void;
  onCancel: () => void;
}) {
  const [password, setPassword] = useState('');
  const [code, setCode] = useState('');
  const [to, setTo] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const a = ACTIONS[action];
  const candidates = people.filter((p) => p.id !== me.user.id && p.can_sign_in && !p.disabled && p.role !== 'guest');
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const body = { password, code: code.trim() || undefined };
      const r = action === 'transfer'
        ? await server.post<Record<string, unknown>>('/api/admin/transfer-owner', { ...body, user_id: to })
        : await server.post<Record<string, unknown>>(`/api/admin/keys/${action}`, body);
      onDone(r);
    } catch (err) {
      setError(errorText(err));
      setBusy(false);
    }
  };
  return (
    <form className="srv-form" onSubmit={submit} aria-label={a.title}>
      <h3>{a.title}</h3>
      <p className="srv-note">{a.warn}</p>
      {action === 'transfer' && (
        <label className="field">
          <span>New owner</span>
          <select required value={to} onChange={(e) => setTo(e.target.value)}>
            <option value="">Choose someone…</option>
            {candidates.map((p) => <option key={p.id} value={p.id}>{p.name}{p.email ? ` (${p.email})` : ''}</option>)}
          </select>
        </label>
      )}
      <label className="field">
        <span>Your password</span>
        <input type="password" required autoFocus value={password} onChange={(e) => setPassword(e.target.value)} autoComplete="current-password" />
      </label>
      {me.two_factor && (
        <label className="field">
          <span>Code from your authenticator app</span>
          <input required inputMode="numeric" value={code} onChange={(e) => setCode(e.target.value)} autoComplete="one-time-code" />
        </label>
      )}
      {error && <p className="error-text" role="alert">{error}</p>}
      <div className="row">
        <button type="button" className="btn" onClick={onCancel} disabled={busy}>Cancel</button>
        <button type="submit" className="btn danger" disabled={busy}>{a.button}</button>
      </div>
    </form>
  );
}

export function KeysPanel({ me }: { me: Me }) {
  const [keys, setKeys] = useState<Keys | null>(null);
  const [people, setPeople] = useState<UserRow[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [action, setAction] = useState<Action | null>(null);
  const [result, setResult] = useState<{ action: Action; data: Record<string, unknown> } | null>(null);
  const [tick, setTick] = useState(0);
  useEffect(() => {
    server.get<Keys>('/api/admin/keys').then(setKeys).catch((e) => setError(errorText(e)));
    server.get<UserRow[]>('/api/admin/users').then(setPeople).catch(() => setPeople([]));
  }, [tick]);
  if (error) return <p className="error-text" role="alert">{error}</p>;
  if (!keys) return <p className="muted">Loading…</p>;
  const owner = keys.can_change;
  const done = (data: Record<string, unknown>) => {
    if (action) setResult({ action, data });
    setAction(null);
    setTick((t) => t + 1);
  };
  return (
    <>
      <section className="panel form" aria-labelledby="h-keys">
        <h2 id="h-keys">Keys</h2>
        <dl className="facts">
          <dt>Address</dt><dd className="mono">{keys.public_url}</dd>
          {keys.ca && (
            <>
              <dt>Team CA fingerprint</dt><dd className="mono">{keys.ca.fingerprint}</dd>
              <dt>CA certificate SHA-256 (what browsers show)</dt><dd className="mono small">{keys.ca.certificate_sha256.toUpperCase().match(/../g)?.join(':')}</dd>
              <dt>CA valid until</dt><dd>{keys.ca.not_after}</dd>
            </>
          )}
          {keys.instance_key && (<><dt>Instance key</dt><dd className="mono small">{keys.instance_key}</dd></>)}
          <dt>Key exchange offered</dt><dd className="mono small">{keys.key_exchange.join(', ')}</dd>
          <dt>Admin key</dt>
          <dd>{keys.admin_key.recovery_until ? `One is waiting, valid until ${keys.admin_key.recovery_until}.` : 'None waiting. The one that set up this server was used.'}</dd>
        </dl>
        <p className="muted small">
          Teammates compare the team CA fingerprint when they join. Passwords are stored with Argon2id and keys as SHA-256
          hashes; the connection uses the hybrid post-quantum key exchange X25519MLKEM768 when both ends support it.
        </p>
        {!owner && <p className="muted small">Only the owner changes keys and ownership.</p>}
        {owner && !action && (
          <div className="row wrap">
            <button type="button" className="btn" onClick={() => { setResult(null); setAction('admin-key'); }}>Make a new admin key…</button>
            {keys.lan_box && <button type="button" className="btn" onClick={() => { setResult(null); setAction('rotate-ca'); }}>Rotate the team CA…</button>}
            {keys.lan_box && <button type="button" className="btn" onClick={() => { setResult(null); setAction('rotate-instance-key'); }}>Rotate the instance key…</button>}
          </div>
        )}
        {owner && action && action !== 'transfer' && (
          <ConfirmBox action={action} me={me} people={people} onDone={done} onCancel={() => setAction(null)} />
        )}
        {result?.action === 'admin-key' && (
          <div className="srv-note ok" role="status">
            <p>Your new admin key (shown once, valid until {String(result.data.expires_at)}):</p>
            <p><code className="mono" aria-label="Admin key">{String(result.data.key)}</code></p>
            <p className="small">Use it at <code>{String(result.data.link)}</code>. Store it offline; it works once.</p>
          </div>
        )}
        {(result?.action === 'rotate-ca' || result?.action === 'rotate-instance-key') && (
          <div className="srv-note ok" role="status">
            <p>
              Done.{result.data.fingerprint ? <> The new team CA fingerprint is <strong className="mono">{String(result.data.fingerprint)}</strong>: write it down.</> : ''}{' '}
              The server is restarting, and every app pinned to the old key, this window included, stops reaching it.
            </p>
            <ol className="small">
              <li>In the desktop app, remove this team from the list (Settings, Where it lives, Remove).</li>
              <li>Join a team, type <span className="mono">{keys.public_url.replace(/^https:\/\//, '')}</span>, and check that the fingerprint shown matches the new one above.</li>
              <li>Sign in again, then make a new invite link for each teammate (old invite links no longer work), or tell them the new fingerprint so they can do the same.</li>
            </ol>
          </div>
        )}
      </section>
      <section className="panel form" aria-labelledby="h-ownership">
        <h2 id="h-ownership">Ownership</h2>
        <p className="muted small">
          There is always exactly one owner, who can’t be demoted or disabled. You can have as many admins as you like:
          make someone an admin in People and roles. To leave, hand over ownership first.
        </p>
        {owner && action !== 'transfer' && (
          <button type="button" className="btn" onClick={() => { setResult(null); setAction('transfer'); }}>Hand over ownership…</button>
        )}
        {owner && action === 'transfer' && (
          <ConfirmBox action="transfer" me={me} people={people} onDone={done} onCancel={() => setAction(null)} />
        )}
        {result?.action === 'transfer' && <p className="srv-note ok" role="status">Ownership handed over. You are an admin now.</p>}
      </section>
    </>
  );
}
