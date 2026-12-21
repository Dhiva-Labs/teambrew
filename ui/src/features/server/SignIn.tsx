// /signin: email and password, then the second factor when it is on.
// The same page opens invite links (#invite=...) and reset links
// (#reset=...); the token stays after the #, which never reaches a server log.
import { useEffect, useId, useState } from 'react';
import { ApiError } from '../../api';
import { errorText, raw, server, useHashParam, ROLE_NAMES, PROJECT_ROLE_NAMES, type Me, type ServerStatus } from './client';
import { compareEpoch, rememberEpoch, seenEpoch } from './epoch';

function nextPath(): string {
  const n = new URLSearchParams(location.search).get('next');
  if (!n) return '/';
  try {
    // Only a page of this same server, never another site.
    const u = new URL(n, location.origin);
    if (u.origin !== location.origin || u.pathname.startsWith('/signin')) return '/';
    return u.pathname + u.search + u.hash;
  } catch {
    return '/';
  }
}

/** After signing in: setup first for an owner who hasn't finished it. */
async function afterSignIn() {
  let me: Me | null = null;
  try {
    me = await server.me();
  } catch {
    me = null;
  }
  if (me && me.user.role === 'owner' && !me.setup.completed_at) location.assign('/setup-server');
  else location.assign(nextPath());
}

function Page({ title, children, intro }: { title: string; intro?: React.ReactNode; children: React.ReactNode }) {
  return (
    <div className="center-page srv-page">
      <div className="panel setup srv-card">
        <div className="srv-brand" aria-hidden="true">Teambrew</div>
        <h1>{title}</h1>
        {intro && <p className="muted">{intro}</p>}
        {children}
      </div>
    </div>
  );
}

function Password({ label, value, onChange, autoComplete, autoFocus }: {
  label: string;
  value: string;
  onChange: (v: string) => void;
  autoComplete: string;
  autoFocus?: boolean;
}) {
  const [show, setShow] = useState(false);
  const id = useId();
  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      <span className="srv-pw">
        <input id={id} type={show ? 'text' : 'password'} required value={value} onChange={(e) => onChange(e.target.value)}
          autoComplete={autoComplete} autoFocus={autoFocus} minLength={autoComplete === 'new-password' ? 12 : undefined} />
        <button type="button" className="btn small" onClick={() => setShow(!show)} aria-pressed={show}
          aria-label="Show password">
          {show ? 'Hide' : 'Show'}
        </button>
      </span>
    </div>
  );
}

function SignInForm({ status }: { status: ServerStatus }) {
  const [email, setEmail] = useState(() => sessionStorage.getItem('teambrew.signin.email') ?? '');
  const [password, setPassword] = useState('');
  const [code, setCode] = useState('');
  const [step, setStep] = useState<'password' | 'code'>('password');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      if (step === 'password') {
        const r = await raw<{ two_factor_required: boolean }>('POST', '/api/auth/signin', { email, password });
        sessionStorage.setItem('teambrew.signin.email', email);
        if (r.two_factor_required) {
          setStep('code');
          setBusy(false);
          return;
        }
      } else {
        await raw('POST', '/api/auth/two-factor', { code });
      }
      await afterSignIn();
    } catch (err) {
      if (err instanceof ApiError && step === 'code' && err.message.includes('expired')) setStep('password');
      setError(errorText(err));
      setBusy(false);
    }
  };
  if (step === 'code') {
    return (
      <form onSubmit={submit} className="srv-form" aria-label="Two-factor sign-in">
        <p className="muted">Enter the 6-digit code from your authenticator app. Lost your phone? Enter one of your recovery codes instead.</p>
        <label className="field">
          <span>Code</span>
          <input autoFocus required value={code} onChange={(e) => setCode(e.target.value)} autoComplete="one-time-code"
            inputMode="text" maxLength={20} className="mono" />
        </label>
        {error && <p className="error-text" role="alert">{error}</p>}
        <button type="submit" className="btn primary big" disabled={busy}>Sign in</button>
        <button type="button" className="btn" onClick={() => { setStep('password'); setCode(''); setError(null); }}>Back</button>
      </form>
    );
  }
  return (
    <form onSubmit={submit} className="srv-form" aria-label="Sign in">
      <label className="field">
        <span>Email</span>
        <input type="email" required autoFocus={!email} value={email} onChange={(e) => setEmail(e.target.value)} autoComplete="username" />
      </label>
      <Password label="Password" value={password} onChange={setPassword} autoComplete="current-password" autoFocus={!!email} />
      {error && <p className="error-text" role="alert">{error}</p>}
      <button type="submit" className="btn primary big" disabled={busy}>Sign in</button>
      <p className="muted small">
        Forgot your password? Ask an admin of {status.workspace ?? 'this team'} for a reset link.
      </p>
    </form>
  );
}

type InviteInfo = {
  workspace: string | null;
  role: string;
  email: string | null;
  name: string | null;
  claims: string | null;
  expires_at: string;
  invited_by: string | null;
  projects: { key: string; name: string; role: string }[];
};

function InviteForm({ token }: { token: string }) {
  const [info, setInfo] = useState<InviteInfo | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');
  const [pw, setPw] = useState('');
  const [pw2, setPw2] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    raw<InviteInfo>('POST', '/api/auth/invite/check', { token })
      .then((i) => {
        setInfo(i);
        setName(i.name ?? '');
        setEmail(i.email ?? '');
      })
      .catch((e) => setProblem(errorText(e)));
  }, [token]);
  if (problem) {
    return (
      <Page title="This invite doesn't work">
        <p role="alert">{problem}</p>
        <a className="btn" href="/signin">Go to sign in</a>
      </Page>
    );
  }
  if (!info) return <Page title="Opening your invite…"><p className="muted">Checking the link.</p></Page>;
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (pw !== pw2) {
      setError('The two passwords are different.');
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await raw('POST', '/api/auth/invite/accept', { token, name, email, password: pw });
      history.replaceState(null, '', '/signin');
      sessionStorage.setItem('teambrew.signin.email', email);
      // Plan 2.3: a new teammate lands on My Work; an admin first sees two-factor.
      location.assign(info.role === 'admin' ? '/admin#account' : '/my-work');
    } catch (err) {
      setError(errorText(err));
      setBusy(false);
    }
  };
  return (
    <Page
      title={`Join ${info.workspace ?? 'the team'}`}
      intro={
        <>
          {info.invited_by ? `${info.invited_by} invited you` : 'You are invited'} as {ROLE_NAMES[info.role]?.toLowerCase() ?? info.role}.
          {info.claims && ` Your tasks as ${info.claims} stay yours.`}
        </>
      }
    >
      {info.projects.length > 0 && (
        <ul className="srv-grants" aria-label="Your projects">
          {info.projects.map((p) => (
            <li key={p.key}><span className="mono">{p.key}</span> {p.name}: {PROJECT_ROLE_NAMES[p.role] ?? p.role}</li>
          ))}
        </ul>
      )}
      <form onSubmit={submit} className="srv-form" aria-label="Accept the invite">
        <label className="field">
          <span>Your name</span>
          <input required value={name} onChange={(e) => setName(e.target.value)} maxLength={80} autoComplete="name" autoFocus={!name} />
        </label>
        <label className="field">
          <span>Email</span>
          <input type="email" required value={email} onChange={(e) => setEmail(e.target.value)} autoComplete="username" />
        </label>
        <Password label="Choose a password (at least 12 characters)" value={pw} onChange={setPw} autoComplete="new-password" autoFocus={!!name} />
        <Password label="Type it again" value={pw2} onChange={setPw2} autoComplete="new-password" />
        {error && <p className="error-text" role="alert">{error}</p>}
        <button type="submit" className="btn primary big" disabled={busy}>Join</button>
        <p className="muted small">The link works once and expires {new Date(info.expires_at).toLocaleDateString()}.</p>
      </form>
    </Page>
  );
}

type ResetInfo = { name: string; email: string | null; clears_two_factor: boolean; expires_at: string };

function ResetForm({ token, onDone }: { token: string; onDone: (email: string) => void }) {
  const [info, setInfo] = useState<ResetInfo | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [pw, setPw] = useState('');
  const [pw2, setPw2] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    raw<ResetInfo>('POST', '/api/auth/reset/check', { token }).then(setInfo).catch((e) => setProblem(errorText(e)));
  }, [token]);
  if (problem) {
    return (
      <Page title="This reset link doesn't work">
        <p role="alert">{problem}</p>
        <a className="btn" href="/signin">Go to sign in</a>
      </Page>
    );
  }
  if (!info) return <Page title="Opening the reset link…"><p className="muted">Checking the link.</p></Page>;
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (pw !== pw2) {
      setError('The two passwords are different.');
      return;
    }
    setBusy(true);
    try {
      await raw('POST', '/api/auth/reset/accept', { token, password: pw });
      onDone(info.email ?? '');
    } catch (err) {
      setError(errorText(err));
      setBusy(false);
    }
  };
  return (
    <Page title="Choose a new password" intro={<>For {info.name}{info.email ? ` (${info.email})` : ''}. Every device signed in as you is signed out.</>}>
      {info.clears_two_factor && <p className="srv-note">This link also turns off two-factor sign-in. Set it up again after you sign in.</p>}
      <form onSubmit={submit} className="srv-form" aria-label="Choose a new password">
        <Password label="New password (at least 12 characters)" value={pw} onChange={setPw} autoComplete="new-password" autoFocus />
        <Password label="Type it again" value={pw2} onChange={setPw2} autoComplete="new-password" />
        {error && <p className="error-text" role="alert">{error}</p>}
        <button type="submit" className="btn primary big" disabled={busy}>Set password</button>
      </form>
    </Page>
  );
}

export function SignIn() {
  const [status, setStatus] = useState<ServerStatus | null>(null);
  const [notServer, setNotServer] = useState(false);
  const invite = useHashParam('invite');
  const hashReset = useHashParam('reset');
  const [resetDone, setResetDone] = useState<string | null>(null);
  const reset = hashReset && hashReset !== resetDone ? hashReset : null;
  const [notice, setNotice] = useState<string | null>(null);
  const [older, setOlder] = useState<{ seen: number; now: number } | null>(null);
  useEffect(() => {
    server
      .status()
      .then((s) => {
        const seen = seenEpoch(s.instance_id);
        // Never send a password to an older copy of the workspace (D17).
        if (seen && compareEpoch(seen, s.epoch) === 'older') setOlder({ seen: seen.counter, now: s.epoch.counter });
        else rememberEpoch(s.instance_id, s.epoch);
        setStatus(s);
      })
      .catch(() => setNotServer(true));
  }, []);
  if (older) {
    return (
      <Page title="This is an older copy of the workspace">
        <p role="alert">
          This browser has already seen a newer copy (epoch {older.seen}); the server now answers with epoch {older.now}.
          Someone may have started an old backup by mistake. Don't sign in here: ask your admin, who can check with{' '}
          <code>teambrew doctor</code>.
        </p>
      </Page>
    );
  }
  if (notServer) {
    return (
      <Page title="Nothing to sign in to here">
        <p>This Teambrew keeps its workspace on this computer, so there is no account to sign in to.</p>
        <a className="btn" href="/">Open the workspace</a>
      </Page>
    );
  }
  if (!status) return <Page title="Sign in"><p className="muted">Connecting…</p></Page>;
  if (status.setup.required && !invite && !reset) {
    return (
      <Page title="This server isn't set up yet">
        <p>
          Open the setup link the server printed when it started. On the server, <code>teambrew setup-link</code> prints
          a new one (with Docker: <code>docker compose exec teambrew teambrew setup-link</code>).
        </p>
      </Page>
    );
  }
  if (invite) return <InviteForm token={invite} />;
  if (reset) {
    return (
      <ResetForm
        token={reset}
        onDone={(email) => {
          history.replaceState(null, '', '/signin');
          if (email) sessionStorage.setItem('teambrew.signin.email', email);
          setResetDone(hashReset);
          setNotice('Your password is set. Sign in with it.');
        }}
      />
    );
  }
  return (
    <Page title={`Sign in to ${status.workspace ?? 'Teambrew'}`}>
      {notice && <p className="srv-note" role="status">{notice}</p>}
      {status.insecure_http && (
        <p className="srv-note warn">This server uses plain http: your password crosses the network unencrypted.</p>
      )}
      <SignInForm status={status} />
    </Page>
  );
}
