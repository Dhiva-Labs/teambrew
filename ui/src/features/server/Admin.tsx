// /admin: one's own account for everyone; people and roles, invites,
// sessions, email and backups for owners and admins.
import { useCallback, useEffect, useState } from 'react';
import type { Project } from '../../api';
import { Avatar } from '../../components/bits';
import { useStore } from '../../store';
import {
  ago, errorText, loadMe, PROJECT_ROLE_NAMES, ROLE_NAMES, server, when,
  type InviteRow, type Me, type Overview, type Session, type Smtp, type UserRow,
} from './client';
import { EmailForm } from './EmailForm';
import { KeysPanel } from './Keys';
import { OfflineDevicesPanel, OfflinePolicyPanel } from '../sync';
import { usePeople } from '../team/people';
import type { PersonRow as TeamPerson } from '../team/types';
import { CanSee, VisibilityEditor, hasVisibility } from '../team/visibility';

type Tab = 'account' | 'people' | 'invites' | 'sessions' | 'keys' | 'offline' | 'email' | 'backups';
const TABS: [Tab, string][] = [
  ['account', 'My account'],
  ['people', 'People and roles'],
  ['invites', 'Invites'],
  ['sessions', 'Sessions'],
  ['keys', 'Keys and ownership'],
  ['offline', 'Offline copies'],
  ['email', 'Email'],
  ['backups', 'Backups'],
];

function useHashTab(admin: boolean): [Tab, (t: Tab) => void] {
  const read = (): Tab => {
    const h = location.hash.replace('#', '') as Tab;
    return TABS.some(([t]) => t === h) && (admin || h === 'account') ? h : admin ? 'people' : 'account';
  };
  const [tab, setTab] = useState<Tab>(read);
  useEffect(() => {
    setTab(read());
    const on = () => setTab(read());
    window.addEventListener('hashchange', on);
    return () => window.removeEventListener('hashchange', on);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [admin]);
  return [tab, (t) => { history.replaceState(null, '', `#${t}`); setTab(t); }];
}

/** Shows a link once, with a copy button. */
function LinkBox({ link, note }: { link: string; note: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="srv-link" role="status">
      <p className="small">{note}</p>
      <div className="row">
        <input readOnly value={link} aria-label="Link" className="mono grow" onFocus={(e) => e.target.select()} />
        <button type="button" className="btn" onClick={async () => {
          try {
            await navigator.clipboard.writeText(link);
            setCopied(true);
          } catch {
            setCopied(false);
          }
        }}>{copied ? 'Copied' : 'Copy'}</button>
      </div>
    </div>
  );
}

function useLoad<T>(path: string): [T | null, string | null, () => void] {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(() => {
    server.get<T>(path).then((d) => { setData(d); setError(null); }).catch((e) => setError(errorText(e)));
  }, [path]);
  useEffect(load, [load]);
  return [data, error, load];
}

// --- My account ---

function TwoFactor({ me, onChange }: { me: Me; onChange: () => void }) {
  const [enrol, setEnrol] = useState<{ secret: string; uri: string } | null>(null);
  const [code, setCode] = useState('');
  const [codes, setCodes] = useState<string[] | null>(null);
  const [pw, setPw] = useState('');
  const [error, setError] = useState<string | null>(null);
  const run = async (f: () => Promise<void>) => {
    setError(null);
    try {
      await f();
    } catch (e) {
      setError(errorText(e));
    }
  };
  if (codes) {
    return (
      <div className="srv-form">
        <p><strong>Save these recovery codes now.</strong> Each one signs you in once if you lose your phone. They are not shown again.</p>
        <ul className="srv-codes mono" aria-label="Recovery codes">{codes.map((c) => <li key={c}>{c}</li>)}</ul>
        <div className="row">
          <button type="button" className="btn" onClick={() => navigator.clipboard.writeText(codes.join('\n')).catch(() => undefined)}>Copy</button>
          <button type="button" className="btn primary" onClick={() => { setCodes(null); onChange(); }}>I saved them</button>
        </div>
      </div>
    );
  }
  if (me.two_factor) {
    return (
      <div className="srv-form">
        <p className="srv-note ok">Two-factor sign-in is on. Signing in asks for a code from your authenticator app.</p>
        <label className="field">
          <span>Your password, to change this</span>
          <input type="password" value={pw} onChange={(e) => setPw(e.target.value)} autoComplete="current-password" />
        </label>
        <div className="row wrap">
          <button type="button" className="btn" disabled={!pw} onClick={() => run(async () => {
            const r = await server.post<{ recovery_codes: string[] }>('/api/auth/two-factor/recovery-codes', { password: pw });
            setPw('');
            setCodes(r.recovery_codes);
          })}>New recovery codes</button>
          <button type="button" className="btn danger" disabled={!pw} onClick={() => run(async () => {
            await server.post('/api/auth/two-factor/disable', { password: pw });
            setPw('');
            onChange();
          })}>Turn off two-factor sign-in</button>
        </div>
        {error && <p className="error-text" role="alert">{error}</p>}
      </div>
    );
  }
  if (enrol) {
    return (
      <form className="srv-form" aria-label="Set up two-factor sign-in" onSubmit={(e) => {
        e.preventDefault();
        run(async () => {
          const r = await server.post<{ recovery_codes: string[] }>('/api/auth/two-factor/enable', { code });
          setEnrol(null);
          setCode('');
          setCodes(r.recovery_codes);
        });
      }}>
        <ol className="srv-ol">
          <li>In your authenticator app (Google Authenticator, 1Password, Aegis and others), add an account with this setup key, or open the link on your phone.</li>
        </ol>
        <p className="srv-secret mono" aria-label="Setup key">{enrol.secret.replace(/(.{4})/g, '$1 ').trim()}</p>
        <p className="small"><a href={enrol.uri}>Open in an authenticator app on this device</a></p>
        <label className="field">
          <span>The 6-digit code it shows</span>
          <input required autoFocus inputMode="numeric" autoComplete="one-time-code" maxLength={6} value={code}
            onChange={(e) => setCode(e.target.value.replace(/\D/g, ''))} className="mono" />
        </label>
        {error && <p className="error-text" role="alert">{error}</p>}
        <div className="row">
          <button type="submit" className="btn primary" disabled={code.length !== 6}>Turn on</button>
          <button type="button" className="btn" onClick={() => setEnrol(null)}>Cancel</button>
        </div>
      </form>
    );
  }
  return (
    <div className="srv-form">
      <p>
        Two-factor sign-in is off. {me.is_admin ? 'As an owner or admin, please turn it on: ' : ''}after your password,
        signing in asks for a code from an authenticator app on your phone.
      </p>
      <button type="button" className="btn primary" onClick={() => run(async () => setEnrol(await server.post('/api/auth/two-factor/setup', {})))}>
        Set up two-factor sign-in
      </button>
      {error && <p className="error-text" role="alert">{error}</p>}
    </div>
  );
}

function PasswordChange() {
  const [cur, setCur] = useState('');
  const [pw, setPw] = useState('');
  const [pw2, setPw2] = useState('');
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  return (
    <form className="srv-form" aria-label="Change your password" onSubmit={async (e) => {
      e.preventDefault();
      if (pw !== pw2) return setMsg({ ok: false, text: 'The two new passwords are different.' });
      try {
        await server.post('/api/auth/password', { current: cur, new: pw });
        setCur(''); setPw(''); setPw2('');
        setMsg({ ok: true, text: 'Password changed. Your other devices were signed out.' });
      } catch (err) {
        setMsg({ ok: false, text: errorText(err) });
      }
    }}>
      <div className="grid">
        <label className="field"><span>Current password</span>
          <input type="password" required value={cur} onChange={(e) => setCur(e.target.value)} autoComplete="current-password" /></label>
        <label className="field"><span>New password (at least 12)</span>
          <input type="password" required minLength={12} value={pw} onChange={(e) => setPw(e.target.value)} autoComplete="new-password" /></label>
        <label className="field"><span>Type it again</span>
          <input type="password" required value={pw2} onChange={(e) => setPw2(e.target.value)} autoComplete="new-password" /></label>
      </div>
      {msg && <p className={msg.ok ? 'srv-note ok' : 'error-text'} role={msg.ok ? 'status' : 'alert'}>{msg.text}</p>}
      <div><button type="submit" className="btn">Change password</button></div>
    </form>
  );
}

function SessionList({ path, admin }: { path: string; admin: boolean }) {
  const [list, error, load] = useLoad<Session[]>(path);
  const end = async (s: Session) => {
    await (admin ? server.del(`/api/admin/sessions/${s.id}`) : server.del(`/api/auth/sessions/${s.id}`)).catch(() => undefined);
    if (s.current) location.assign('/signin');
    else load();
  };
  if (error) return <p className="error-text" role="alert">{error}</p>;
  if (!list) return <p className="muted">Loading…</p>;
  if (list.length === 0) return <p className="muted">Nobody is signed in.</p>;
  return (
    <div className="table-wrap">
      <table className="srv-table">
        <thead><tr>{admin && <th>Person</th>}<th>Device</th><th>Address</th><th>Signed in</th><th>Last seen</th><th><span className="sr">Actions</span></th></tr></thead>
        <tbody>
          {list.map((s) => (
            <tr key={s.id}>
              {admin && <td>{s.user_name}</td>}
              <td>{s.device}{s.current && <span className="pill srv-pill">This device</span>}</td>
              <td className="mono">{s.ip ?? ''}</td>
              <td>{when(s.created_at)}</td>
              <td>{ago(s.last_seen_at)}</td>
              <td><button type="button" className="btn small" onClick={() => end(s)}>Sign out</button></td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function Account({ me, reload }: { me: Me; reload: () => void }) {
  return (
    <>
      <section className="panel form" aria-labelledby="h-me">
        <h2 id="h-me">You</h2>
        <dl className="facts">
          <dt>Name</dt><dd>{me.user.name}</dd>
          <dt>Email</dt><dd>{me.user.email}</dd>
          <dt>Role</dt><dd>{ROLE_NAMES[me.user.role] ?? me.user.role}</dd>
        </dl>
      </section>
      <section className="panel form" aria-labelledby="h-2fa">
        <h2 id="h-2fa">Two-factor sign-in</h2>
        <TwoFactor me={me} onChange={reload} />
      </section>
      <section className="panel form" aria-labelledby="h-pw">
        <h2 id="h-pw">Password</h2>
        <PasswordChange />
      </section>
      <section className="panel form" aria-labelledby="h-dev">
        <h2 id="h-dev">Your devices</h2>
        <SessionList path="/api/auth/sessions" admin={false} />
        <div className="row wrap">
          <button type="button" className="btn" onClick={async () => { await server.post('/api/auth/signout', {}).catch(() => undefined); location.assign('/signin'); }}>Sign out</button>
          <button type="button" className="btn danger" onClick={async () => {
            if (!confirm('Sign out on every device, this one too?')) return;
            await server.post('/api/auth/signout-everywhere', {}).catch(() => undefined);
            location.assign('/signin');
          }}>Sign out everywhere</button>
        </div>
      </section>
      <section className="panel form" aria-labelledby="h-offline-own">
        <h2 id="h-offline-own">Your offline copies</h2>
        <OfflineDevicesPanel admin={false} />
      </section>
    </>
  );
}

// --- People and roles ---

function PersonRow({ u, me, projects, person, onChange }: {
  u: UserRow;
  me: Me;
  projects: Project[];
  /** Their People row, for "What they can see". */
  person?: TeamPerson;
  onChange: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [link, setLink] = useState<string | null>(null);
  const [clears, setClears] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const isOwner = me.user.role === 'owner';
  const manageable = u.id !== me.user.id && u.role !== 'owner' && (isOwner || u.role === 'member' || u.role === 'guest');
  const act = async (f: () => Promise<unknown>) => {
    setError(null);
    try {
      await f();
      onChange();
    } catch (e) {
      setError(errorText(e));
    }
  };
  const roleIn = (pid: string) => u.projects.find((p) => p.project_id === pid)?.role ?? '';
  const state = u.disabled ? 'Disabled' : u.can_sign_in ? 'Active' : 'No sign-in';
  return (
    <>
      <tr className={u.disabled ? 'srv-disabled' : ''}>
        <th scope="row"><span className="srv-who"><Avatar name={u.name} colour={u.colour} size={24} />{u.name}</span></th>
        <td>{u.email ?? <span className="muted">none</span>}</td>
        <td>
          {manageable && u.can_sign_in ? (
            <select aria-label={`Role of ${u.name}`} value={u.role} onChange={(e) => act(() => server.patch(`/api/admin/users/${u.id}`, { role: e.target.value }))}>
              {isOwner && <option value="admin">Admin</option>}
              <option value="member">Member</option>
              <option value="guest">Guest</option>
            </select>
          ) : (ROLE_NAMES[u.role] ?? u.role)}
        </td>
        <td>{state}</td>
        <td>{u.can_sign_in ? (u.two_factor ? 'On' : 'Off') : ''}</td>
        <td>{u.can_sign_in ? ago(u.last_seen_at) : ''}</td>
        <td>
          <button type="button" className="btn small" aria-expanded={open} onClick={() => setOpen(!open)}>
            {open ? 'Close' : 'Manage'}
          </button>
        </td>
      </tr>
      {open && (
        <tr className="srv-detail">
          <td colSpan={7}>
            <div className="srv-manage">
              <fieldset className="field">
                <legend>Project roles</legend>
                {u.role === 'owner' || u.role === 'admin' ? (
                  <p className="muted small">Owners and admins lead every project.</p>
                ) : (
                  <>
                    <p className="muted small">
                      {u.role === 'guest' ? 'Guests see only the projects listed here.' : 'Members see every project, as editors unless a role is set here.'}
                    </p>
                    <ul className="srv-roles">
                      {projects.map((p) => (
                        <li key={p.id}>
                          <span className="mono">{p.key}</span> <span className="grow">{p.name}</span>
                          <select aria-label={`${u.name} in ${p.key}`} value={roleIn(p.id)}
                            onChange={(e) => act(() => server.put(`/api/admin/users/${u.id}/projects/${p.id}`, { role: e.target.value || null }))}>
                            <option value="">{u.role === 'guest' ? 'No access' : 'Default (editor)'}</option>
                            {Object.entries(PROJECT_ROLE_NAMES).map(([k, v]) => <option key={k} value={k}>{v}</option>)}
                          </select>
                        </li>
                      ))}
                      {projects.length === 0 && <li className="muted">No projects yet.</li>}
                    </ul>
                  </>
                )}
              </fieldset>
              {person && (hasVisibility(person) ? (
                <VisibilityEditor key={JSON.stringify(person.visibility ?? null)} person={person} named={false} />
              ) : (
                <p className="small"><CanSee person={person} /></p>
              ))}
              {manageable && (
                <div className="srv-form">
                  {u.can_sign_in && (
                    <div className="row wrap">
                      <label className="check"><input type="checkbox" checked={clears} onChange={(e) => setClears(e.target.checked)} /> Also turn off two-factor sign-in</label>
                      <button type="button" className="btn" onClick={() => act(async () => {
                        const r = await server.post<{ link: string }>(`/api/admin/users/${u.id}/reset-link`, { clears_two_factor: clears });
                        setLink(r.link);
                      })}>Create reset link</button>
                    </div>
                  )}
                  {link && <LinkBox link={link} note={`Pass this to ${u.name}. It works once, for 3 days.`} />}
                  <div>
                    {u.disabled ? (
                      <button type="button" className="btn" onClick={() => act(() => server.post(`/api/admin/users/${u.id}/enable`, {}))}>Re-enable</button>
                    ) : u.can_sign_in ? (
                      <button type="button" className="btn danger" onClick={() => {
                        if (confirm(`Disable ${u.name}? They are signed out everywhere at once.`)) act(() => server.post(`/api/admin/users/${u.id}/disable`, {}));
                      }}>Disable</button>
                    ) : null}
                  </div>
                </div>
              )}
              {error && <p className="error-text" role="alert">{error}</p>}
            </div>
          </td>
        </tr>
      )}
    </>
  );
}

function People({ me }: { me: Me }) {
  const { byId } = usePeople();
  const [users, error, load] = useLoad<UserRow[]>('/api/admin/users');
  const { projects } = useStore();
  if (error) return <p className="error-text" role="alert">{error}</p>;
  if (!users) return <p className="muted">Loading…</p>;
  return (
    <section className="panel" aria-labelledby="h-people">
      <div className="srv-panel-head"><h2 id="h-people">People and roles</h2><span className="muted small">{users.length === 1 ? '1 person' : `${users.length} people`}</span></div>
      <div className="table-wrap">
        <table className="srv-table">
          <thead><tr><th>Name</th><th>Email</th><th>Role</th><th>State</th><th>Two-factor</th><th>Last seen</th><th><span className="sr">Actions</span></th></tr></thead>
          <tbody>{users.map((u) => <PersonRow key={u.id} u={u} me={me} projects={projects} person={byId.get(u.id)} onChange={load} />)}</tbody>
        </table>
      </div>
    </section>
  );
}

// --- Invites ---

function Invites({ me, overview }: { me: Me; overview: Overview | null }) {
  const [list, error, load] = useLoad<InviteRow[]>('/api/admin/invites');
  const [users] = useLoad<UserRow[]>('/api/admin/users');
  const { projects } = useStore();
  const [role, setRole] = useState('member');
  const [email, setEmail] = useState('');
  const [name, setName] = useState('');
  const [claims, setClaims] = useState('');
  const [grants, setGrants] = useState<Record<string, string>>({});
  const [send, setSend] = useState(true);
  const [result, setResult] = useState<{ link: string; note: string } | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const emailOk = !!overview?.email_configured;
  const noSignIn = (users ?? []).filter((u) => !u.can_sign_in && u.role !== 'owner');
  const create = async (e: React.FormEvent) => {
    e.preventDefault();
    setMsg(null);
    try {
      const r = await server.post<{ link: string; emailed: boolean; email_error: string | null }>('/api/admin/invites', {
        role,
        email: email || null,
        name: name || null,
        claims_user_id: claims || null,
        projects: Object.entries(grants).filter(([, v]) => v).map(([project_id, r]) => ({ project_id, role: r })),
        send_email: send && emailOk && !!email,
      });
      const note = r.emailed
        ? `Sent to ${email}. You can also pass the link on yourself. It works once, for 7 days.`
        : `${r.email_error ? `${r.email_error} ` : ''}Copy the link and send it yourself. It works once, for 7 days.`;
      setResult({ link: r.link, note });
      setEmail(''); setName(''); setClaims(''); setGrants({});
      load();
    } catch (err) {
      setMsg(errorText(err));
    }
  };
  const act = async (f: () => Promise<unknown>) => {
    try {
      await f();
      load();
    } catch (err) {
      setMsg(errorText(err));
    }
  };
  return (
    <>
      {noSignIn.length > 0 && (
        <section className="panel form" aria-labelledby="h-pending-people">
          <h2 id="h-pending-people">Imported people without sign-in</h2>
          <p className="muted small">
            These people have tasks in the workspace but no sign-in yet. Invites are never sent until you choose to.
          </p>
          <ul className="srv-roles">
            {noSignIn.map((u) => (
              <li key={u.id}>
                <span className="grow">
                  {u.name}
                  {u.email && <span className="muted small"> ({u.email})</span>}
                </span>
                <button
                  type="button"
                  className="btn small"
                  onClick={() => {
                    setClaims(u.id);
                    setName(u.name);
                    setEmail(u.email ?? '');
                  }}
                >
                  Prepare invite
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
      <section className="panel form" aria-labelledby="h-invite">
        <h2 id="h-invite">Invite someone</h2>
        {!emailOk && <p className="srv-note">Email is not configured, so invites are links you copy and send yourself. Set it up under Email.</p>}
        <form onSubmit={create} className="srv-form" aria-label="New invite">
          <div className="grid">
            <label className="field"><span>Role</span>
              <select value={role} onChange={(e) => setRole(e.target.value)}>
                <option value="member">Member: sees every project</option>
                <option value="guest">Guest: sees only the projects below</option>
                {me.user.role === 'owner' && <option value="admin">Admin: manages people and the server</option>}
              </select>
            </label>
            <label className="field"><span>Email (optional)</span>
              <input type="email" value={email} onChange={(e) => setEmail(e.target.value)} /></label>
            <label className="field"><span>Name (optional)</span>
              <input value={name} onChange={(e) => setName(e.target.value)} maxLength={80} /></label>
          </div>
          {noSignIn.length > 0 && (
            <label className="field"><span>Is this someone already in the plan? (their tasks stay theirs)</span>
              <select value={claims} onChange={(e) => setClaims(e.target.value)}>
                <option value="">No, a new person</option>
                {noSignIn.map((u) => <option key={u.id} value={u.id}>{u.name}</option>)}
              </select>
            </label>
          )}
          {projects.length > 0 && role !== 'admin' && (
            <fieldset className="field">
              <legend>Project roles {role === 'member' ? '(optional: members are editors by default)' : ''}</legend>
              <ul className="srv-roles">
                {projects.map((p) => (
                  <li key={p.id}>
                    <span className="mono">{p.key}</span> <span className="grow">{p.name}</span>
                    <select aria-label={`Role in ${p.key}`} value={grants[p.id] ?? ''} onChange={(e) => setGrants({ ...grants, [p.id]: e.target.value })}>
                      <option value="">{role === 'guest' ? 'No access' : 'Default'}</option>
                      {Object.entries(PROJECT_ROLE_NAMES).map(([k, v]) => <option key={k} value={k}>{v}</option>)}
                    </select>
                  </li>
                ))}
              </ul>
            </fieldset>
          )}
          <label className="check">
            <input type="checkbox" checked={send && emailOk} disabled={!emailOk} onChange={(e) => setSend(e.target.checked)} />
            Send the invite by email
          </label>
          {msg && <p className="error-text" role="alert">{msg}</p>}
          <div><button type="submit" className="btn primary">Create invite link</button></div>
        </form>
        {result && <LinkBox link={result.link} note={result.note} />}
      </section>
      <section className="panel" aria-labelledby="h-invites">
        <div className="srv-panel-head"><h2 id="h-invites">Invites</h2></div>
        {error && <p className="error-text pad" role="alert">{error}</p>}
        {list && list.length === 0 && <p className="muted pad">No invites yet.</p>}
        {list && list.length > 0 && (
          <div className="table-wrap">
            <table className="srv-table">
              <thead><tr><th>For</th><th>Role</th><th>Status</th><th>Made</th><th>Expires</th><th><span className="sr">Actions</span></th></tr></thead>
              <tbody>
                {list.map((i) => (
                  <tr key={i.id}>
                    <td>{i.claims_name ?? i.name ?? i.email ?? <span className="muted">anyone with the link</span>}{i.emailed_at && <span className="pill srv-pill">emailed</span>}</td>
                    <td>{ROLE_NAMES[i.role] ?? i.role}</td>
                    <td><span className={`pill srv-status-${i.status}`}>{i.status === 'open' ? 'Waiting' : i.status === 'used' ? 'Used' : i.status === 'revoked' ? 'Withdrawn' : 'Expired'}</span></td>
                    <td>{when(i.created_at)}{i.created_by_name ? ` by ${i.created_by_name}` : ''}</td>
                    <td>{when(i.expires_at)}</td>
                    <td className="srv-actions">
                      {i.status !== 'used' && (
                        <button type="button" className="btn small" onClick={() => act(async () => {
                          const r = await server.post<{ link: string }>(`/api/admin/invites/${i.id}/reissue`, {});
                          setResult({ link: r.link, note: 'A new link; the old one no longer works. It works once, for 7 days.' });
                        })}>Reissue</button>
                      )}
                      {i.status === 'open' && (
                        <button type="button" className="btn small" onClick={() => act(() => server.post(`/api/admin/invites/${i.id}/revoke`, {}))}>Withdraw</button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </>
  );
}

// --- Sessions, email, backups ---

type AdminConnection = {
  id: string;
  user_id: string;
  user_name: string;
  name: string;
  client_host: string;
  access: string;
  created_at: string;
  last_used_at: string | null;
  revoked_at: string | null;
};

function Sessions() {
  const [conns, connErr, reloadConns] = useLoad<{ connections: AdminConnection[]; oauth: boolean }>('/api/admin/connections');
  const liveConns = conns?.connections.filter((c) => !c.revoked_at) ?? [];
  return (
    <>
      <section className="panel form" aria-labelledby="h-sessions">
        <h2 id="h-sessions">Signed-in devices</h2>
        <SessionList path="/api/admin/sessions" admin />
        <div>
          <button type="button" className="btn danger" onClick={async () => {
            if (!confirm('Sign everyone out now, you too? Everyone signs in again with their password.')) return;
            await server.post('/api/admin/sessions/sign-out-everyone', {}).catch(() => undefined);
            location.assign('/signin');
          }}>Sign everyone out now</button>
        </div>
      </section>
      {(conns?.oauth || liveConns.length > 0 || connErr) && (
        <section className="panel form" aria-labelledby="h-admin-oauth">
          <h2 id="h-admin-oauth">Connected Claude apps (OAuth)</h2>
          <p className="muted">Disconnecting one member's Claude stops only that connection.</p>
          {connErr && <p className="error-text" role="alert">{connErr}</p>}
          {conns && liveConns.length === 0 && <p className="muted">No active OAuth connections.</p>}
          {liveConns.length > 0 && (
            <div className="table-wrap">
              <table className="srv-table">
                <thead>
                  <tr><th>Member</th><th>App</th><th>Access</th><th>Host</th><th>Last used</th><th /></tr>
                </thead>
                <tbody>
                  {liveConns.map((c) => (
                    <tr key={c.id}>
                      <td>{c.user_name}</td>
                      <td>{c.name}</td>
                      <td>{c.access === 'read_only' ? 'Read-only' : 'Read-write'}</td>
                      <td className="mono">{c.client_host}</td>
                      <td className="mono">{c.last_used_at ? when(c.last_used_at) : 'Never'}</td>
                      <td>
                        <button type="button" className="btn small danger" onClick={async () => {
                          if (!confirm(`Disconnect ${c.user_name}'s ${c.name} connection?`)) return;
                          await server.post(`/api/admin/connections/${c.id}/disconnect`, {});
                          reloadConns();
                        }}>Disconnect</button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}
    </>
  );
}

function Email({ me, onChange }: { me: Me; onChange: () => void }) {
  const [data, error, load] = useLoad<{ configured: boolean; settings: Smtp | null; password_set: boolean }>('/api/admin/email');
  if (error) return <p className="error-text" role="alert">{error}</p>;
  if (!data) return <p className="muted">Loading…</p>;
  return (
    <section className="panel form" aria-labelledby="h-email">
      <h2 id="h-email">Email</h2>
      {!data.configured && (
        <p className="srv-note">Email is not configured. Invites are links you copy and send yourself, and notifications stay in the app (no daily digest).</p>
      )}
      <EmailForm key={JSON.stringify(data.settings)} saved={data.settings} passwordSet={data.password_set} testTo={me.user.email ?? ''} saveLabel="Save"
        onSave={async (body) => { await server.put('/api/admin/email', body); load(); onChange(); }} />
      {data.configured && (
        <div><button type="button" className="btn danger" onClick={async () => {
          if (!confirm('Remove the email settings and the saved password?')) return;
          await server.put('/api/admin/email', { clear: true });
          load();
          onChange();
        }}>Remove email settings</button></div>
      )}
    </section>
  );
}

function Backups({ overview, onChange }: { overview: Overview; onChange: () => void }) {
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const b = overview.backups;
  return (
    <section className="panel form" aria-labelledby="h-backups">
      <h2 id="h-backups">Backups</h2>
      {b.banner && <p className="srv-note bad" role="alert">No backup in the last 48 hours.</p>}
      <dl className="facts">
        <dt>Latest backup</dt><dd>{b.last_at ? `${when(b.last_at)} (${ago(b.last_at)})` : 'none yet'}</dd>
        <dt>Nightly</dt><dd>at {String(b.hour_utc).padStart(2, '0')}:00 UTC; the last 14 are kept</dd>
        <dt>Folder</dt><dd className="mono">{b.folder}</dd>
        {b.last_error && <><dt>Last failure</dt><dd className="error-text">{when(b.last_error_at)}: {b.last_error}</dd></>}
        <dt>Epoch</dt><dd className="mono">{overview.epoch.counter}-{overview.epoch.nonce}</dd>
      </dl>
      <p className="muted small">
        A copy on the same disk is not a backup: copy the backups folder off the server with restic or rclone (see the
        install guide). Each archive holds the secrets file (the two-factor key and the SMTP password), so keep copies private.
      </p>
      {msg && <p className={msg.ok ? 'srv-note ok' : 'error-text'} role={msg.ok ? 'status' : 'alert'}>{msg.text}</p>}
      <div><button type="button" className="btn" disabled={busy} onClick={async () => {
        setBusy(true);
        try {
          const r = await server.post<{ path: string }>('/api/admin/backups/run', {});
          setMsg({ ok: true, text: `Backup written: ${r.path}` });
          onChange();
        } catch (e) {
          setMsg({ ok: false, text: errorText(e) });
        }
        setBusy(false);
      }}>Back up now</button></div>
    </section>
  );
}

function RestoreWarning({ overview, onChange }: { overview: Overview; onChange: () => void }) {
  const n = overview.restore_notice;
  if (!n) return null;
  return (
    <section className="panel form srv-restore" aria-labelledby="h-restore" role="alert">
      <h2 id="h-restore">This server was restored from a backup</h2>
      <p>
        The backup is from {when(n.backup_time)}; it was restored {when(n.restored_at)}
        {n.events_lost ? `, dropping ${n.events_lost} later changes` : ''}. Anything revoked, disabled or used after{' '}
        {when(n.backup_time)} is active again. Review People, Sessions and Invites. People who connected Google after that
        time should delete the old Teambrew calendar.
      </p>
      <div className="row wrap">
        <button type="button" className="btn danger" onClick={async () => {
          if (!confirm('Sign everyone out now, you too?')) return;
          await server.post('/api/admin/sessions/sign-out-everyone', {}).catch(() => undefined);
          location.assign('/signin');
        }}>Sign everyone out now</button>
        <button type="button" className="btn" onClick={async () => {
          if (!confirm('Revoke every API token and calendar link? Claude connections and calendar subscriptions stop until people make new ones.')) return;
          const r = await server
            .post<{ tokens_revoked: number; feeds_revoked: number; google_waiting: number }>('/api/admin/restore/revoke-tokens', {})
            .catch(() => null);
          if (r) {
            alert(`Revoked ${r.tokens_revoked} API tokens and ${r.feeds_revoked} calendar links; Google Calendar links are disconnected${r.google_waiting ? ` (${r.google_waiting} once Google answers)` : ''}.`);
          }
          onChange();
        }}>Revoke every API token and calendar link</button>
        <button type="button" className="btn" onClick={async () => { await server.post('/api/admin/restore-notice/dismiss', {}); onChange(); }}>I've reviewed it</button>
      </div>
    </section>
  );
}

export function Admin() {
  const [me, setMe] = useState<Me | null | 'none'>(null);
  const [overview, setOverview] = useState<Overview | null>(null);
  const reloadMe = useCallback(() => {
    loadMe(true).then((m) => setMe(m ?? 'none'));
  }, []);
  const reloadOverview = useCallback(() => {
    server.get<Overview>('/api/admin/overview').then(setOverview).catch(() => setOverview(null));
  }, []);
  useEffect(reloadMe, [reloadMe]);
  const admin = me !== null && me !== 'none' && me.is_admin;
  useEffect(() => {
    if (admin) reloadOverview();
  }, [admin, reloadOverview]);
  const [tab, setTab] = useHashTab(admin);
  if (me === null) return <div className="view"><p className="muted">Loading…</p></div>;
  if (me === 'none') {
    return (
      <div className="view">
        <header className="page-header"><h1>Admin</h1></header>
        <p className="muted">Admin pages are for a team server. This workspace is kept on this computer, with no accounts.</p>
      </div>
    );
  }
  const tabs = admin ? TABS : TABS.filter(([t]) => t === 'account');
  return (
    <div className="view settings-view srv-admin">
      <header className="page-header"><h1>{admin ? 'Admin' : 'My account'}</h1></header>
      {admin && overview && <RestoreWarning overview={overview} onChange={reloadOverview} />}
      {admin && overview?.backups.banner && tab !== 'backups' && (
        <p className="srv-note bad" role="alert">No backup in the last 48 hours. <a href="#backups" onClick={() => setTab('backups')}>See Backups</a>.</p>
      )}
      {tabs.length > 1 && (
        <nav className="tabs srv-tabs" aria-label="Admin sections">
          {tabs.map(([t, label]) => (
            <a key={t} href={`#${t}`} className="tab" aria-current={tab === t ? 'page' : undefined}
              onClick={(e) => { e.preventDefault(); setTab(t); }}>{label}</a>
          ))}
        </nav>
      )}
      {tab === 'account' && <Account me={me} reload={reloadMe} />}
      {admin && tab === 'people' && <People me={me} />}
      {admin && tab === 'invites' && <Invites me={me} overview={overview} />}
      {admin && tab === 'sessions' && <Sessions />}
      {admin && tab === 'keys' && <KeysPanel me={me} />}
      {admin && tab === 'offline' && <OfflinePolicyPanel />}
      {admin && tab === 'email' && <Email me={me} onChange={reloadOverview} />}
      {admin && tab === 'backups' && overview && <Backups overview={overview} onChange={reloadOverview} />}
    </div>
  );
}
