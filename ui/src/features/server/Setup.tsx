// /setup-server: the team server's first run (plan, 9.3).
// Step 1 takes the one-time token from the link (#token=...) and creates
// the owner. Steps 2 to 4 take the owner's session, so a closed browser
// comes back to the step reached.
import { useEffect, useState } from 'react';
import { ApiError } from '../../api';
import { UpdateCheckNote } from '../release_ops';
import { linkProps } from '../../router';
import { errorText, raw, server, useHashParam, type Check, type ChecklistItem, type Me, type ServerStatus, type Smtp } from './client';
import { EmailForm } from './EmailForm';

const STEPS = ['The owner', 'The workspace', 'Email', 'Checks'];

function Steps({ at }: { at: number }) {
  return (
    <ol className="srv-steps" aria-label="Setup steps">
      {STEPS.map((s, i) => (
        <li key={s} className={i + 1 === at ? 'on' : i + 1 < at ? 'done' : ''} aria-current={i + 1 === at ? 'step' : undefined}>
          <span className="n" aria-hidden="true">{i + 1 < at ? '✓' : i + 1}</span>
          {s}
        </li>
      ))}
    </ol>
  );
}

function Card({ step, title, intro, children }: { step: number; title: string; intro?: React.ReactNode; children: React.ReactNode }) {
  return (
    <div className="center-page srv-page">
      <div className="panel setup srv-card wide">
        <div className="srv-brand" aria-hidden="true">Teambrew · set up this server</div>
        <Steps at={step} />
        <h1>{title}</h1>
        {intro && <p className="muted">{intro}</p>}
        {children}
      </div>
    </div>
  );
}

function browserTz(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
}

function zones(): string[] {
  const s = (Intl as unknown as { supportedValuesOf?: (k: string) => string[] }).supportedValuesOf;
  const list = s ? s('timeZone') : [];
  return list.includes('UTC') ? list : ['UTC', ...list];
}

function StepOwner({ token, onDone }: { token: string; onDone: () => void }) {
  const [mode, setMode] = useState<'create' | 'import'>('create');
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');
  const [pw, setPw] = useState('');
  const [pw2, setPw2] = useState('');
  const [file, setFile] = useState<File | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [imported, setImported] = useState<string | null>(null);
  const create = async (e: React.FormEvent) => {
    e.preventDefault();
    if (pw !== pw2) {
      setError('The two passwords are different.');
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await raw('POST', '/api/server/setup/owner', { token, name, email, password: pw, timezone: browserTz() });
      history.replaceState(null, '', '/setup-server');
      onDone();
    } catch (err) {
      setError(errorText(err));
      setBusy(false);
    }
  };
  const upload = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!file) return;
    setBusy(true);
    setError(null);
    try {
      // The hook for the moves slice's import: the workspace comes in, and
      // the server stays in setup mode until the owner has a password.
      const r = await raw<{ report: { people: number; projects: number; tasks: number } }>(
        'POST', '/api/server/setup/import', file, { 'X-Setup-Token': token },
      );
      const n = r.report;
      setImported(
        `Imported ${n.projects} project${n.projects === 1 ? '' : 's'}, ${n.tasks} task${n.tasks === 1 ? '' : 's'} and ` +
          `${n.people} ${n.people === 1 ? 'person' : 'people'}. Now set the owner's email and password: the desktop owner's row becomes yours.`,
      );
      setMode('create');
      setBusy(false);
    } catch (err) {
      setError(errorText(err));
      setBusy(false);
    }
  };
  return (
    <Card step={1} title="Who owns this server?" intro="There is one owner. After this, people join by invite only.">
      {!imported && <div role="radiogroup" aria-label="How to start" className="seg">
        <button type="button" role="radio" aria-checked={mode === 'create'} className={mode === 'create' ? 'on' : ''} onClick={() => setMode('create')}>
          Create the owner
        </button>
        <button type="button" role="radio" aria-checked={mode === 'import'} className={mode === 'import' ? 'on' : ''} onClick={() => setMode('import')}>
          Import a desktop workspace
        </button>
      </div>}
      {mode === 'create' ? (
        <form onSubmit={create} className="srv-form" aria-label="Create the owner">
          {imported && <p className="srv-note ok" role="status">{imported}</p>}
          <label className="field">
            <span>Your name</span>
            <input autoFocus required value={name} onChange={(e) => setName(e.target.value)} maxLength={80} autoComplete="name" />
          </label>
          <label className="field">
            <span>Email</span>
            <input type="email" required value={email} onChange={(e) => setEmail(e.target.value)} autoComplete="username" />
          </label>
          <label className="field">
            <span>Password (at least 12 characters)</span>
            <input type="password" required minLength={12} value={pw} onChange={(e) => setPw(e.target.value)} autoComplete="new-password" />
          </label>
          <label className="field">
            <span>Type it again</span>
            <input type="password" required value={pw2} onChange={(e) => setPw2(e.target.value)} autoComplete="new-password" />
          </label>
          {error && <p className="error-text" role="alert">{error}</p>}
          <button type="submit" className="btn primary big" disabled={busy}>Create the owner</button>
          <p className="muted small">The setup link stops working once the owner exists.</p>
        </form>
      ) : (
        <form onSubmit={upload} className="srv-form" aria-label="Import a desktop workspace">
          <p className="muted">
            In the desktop app, choose Settings, then "Where this workspace lives", then "Move to a server", and upload the
            file it saves. Your projects, tasks and their whole history come along; you then set the owner's email and
            password here.
          </p>
          <label className="field">
            <span>The workspace file</span>
            <input type="file" required onChange={(e) => setFile(e.target.files?.[0] ?? null)} />
          </label>
          {error && <p className="error-text" role="alert">{error}</p>}
          <button type="submit" className="btn primary big" disabled={busy || !file}>Import</button>
        </form>
      )}
    </Card>
  );
}

const DAYS = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];

function StepWorkspace({ initial, onDone }: { initial: { name: string; timezone: string; working_days: string } | null; onDone: () => void }) {
  const [name, setName] = useState(initial && initial.name !== 'My team' ? initial.name : '');
  const [tz, setTz] = useState(initial?.timezone && initial.timezone !== 'UTC' ? initial.timezone : browserTz());
  const [days, setDays] = useState<number[]>(() => (initial?.working_days ?? '1,2,3,4,5').split(',').map(Number).filter(Boolean));
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await server.post('/api/server/setup/workspace', { name, timezone: tz, working_days: days.join(',') });
      onDone();
    } catch (err) {
      setError(errorText(err));
      setBusy(false);
    }
  };
  return (
    <Card step={2} title="Your workspace" intro="One workspace per server. Dates without a time are in its timezone.">
      <form onSubmit={submit} className="srv-form" aria-label="The workspace">
        <label className="field">
          <span>Workspace name</span>
          <input autoFocus required value={name} onChange={(e) => setName(e.target.value)} maxLength={80} placeholder="Northwind Studio" />
        </label>
        <label className="field">
          <span>Timezone</span>
          <select value={tz} onChange={(e) => setTz(e.target.value)}>
            {zones().map((z) => <option key={z} value={z}>{z}</option>)}
          </select>
        </label>
        <fieldset className="field">
          <legend>Working days</legend>
          <div className="row wrap">
            {DAYS.map((d, i) => (
              <label key={d} className="check">
                <input type="checkbox" checked={days.includes(i + 1)}
                  onChange={(e) => setDays(e.target.checked ? [...days, i + 1].sort() : days.filter((x) => x !== i + 1))} />
                {d}
              </label>
            ))}
          </div>
        </fieldset>
        {error && <p className="error-text" role="alert">{error}</p>}
        <button type="submit" className="btn primary big" disabled={busy || days.length === 0}>Continue</button>
      </form>
    </Card>
  );
}

function StepEmail({ me, saved, onDone }: { me: Me; saved: Smtp | null; onDone: () => void }) {
  const [error, setError] = useState<string | null>(null);
  const skip = async () => {
    try {
      await server.post('/api/server/setup/email', { skip: true });
      onDone();
    } catch (err) {
      setError(errorText(err));
    }
  };
  return (
    <Card step={3} title="Email (optional)"
      intro="Use your mail provider's SMTP, or a transactional sender, on port 587 or 465. Without email, invites are links you copy and send yourself, and notifications stay in the app.">
      <EmailForm
        saved={saved}
        testTo={me.user.email ?? ''}
        saveLabel="Save and continue"
        onSave={async (body) => {
          await server.post('/api/server/setup/email', body);
          onDone();
        }}
      />
      {error && <p className="error-text" role="alert">{error}</p>}
      <button type="button" className="btn" onClick={skip}>Skip: no email for now</button>
    </Card>
  );
}

function StepChecks({ onDone }: { onDone: () => void }) {
  const [data, setData] = useState<{ checks: Check[]; checklist: ChecklistItem[] } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = () => server.get<{ checks: Check[]; checklist: ChecklistItem[] }>('/api/server/setup/checks').then(setData).catch((e) => setError(errorText(e)));
  useEffect(() => {
    load();
  }, []);
  const finish = async () => {
    try {
      await server.post('/api/server/setup/finish', {});
      onDone();
    } catch (err) {
      setError(errorText(err));
    }
  };
  return (
    <Card step={4} title="Checks" intro={<>What this server sees of itself. <code>teambrew doctor</code> runs the same checks from a shell.</>}>
      {!data && !error && <p className="muted">Checking…</p>}
      {data && (
        <>
          <ul className="srv-checks" aria-label="Checks">
            {data.checks.map((c) => (
              <li key={c.name} className={c.level}>
                <span className="mark" aria-hidden="true">{c.level === 'ok' ? '✓' : c.level === 'warn' ? '!' : '✕'}</span>
                <span className="sr">{c.level === 'ok' ? 'OK' : c.level === 'warn' ? 'Warning' : 'Problem'}: </span>
                <strong>{c.name}</strong>
                <span className="detail">{c.detail}</span>
              </li>
            ))}
          </ul>
          <h2 className="srv-h2">Next</h2>
          <ul className="srv-checklist" aria-label="Checklist">
            {data.checklist.map((c) => (
              <li key={c.id} className={c.done ? 'done' : ''}>
                <span className="mark" aria-hidden="true">{c.done ? '✓' : '○'}</span>
                {c.text}
              </li>
            ))}
          </ul>
          <UpdateCheckNote onChange={load} />
          <div className="row">
            <button type="button" className="btn" onClick={load}>Check again</button>
            <button type="button" className="btn primary big" onClick={finish}>Finish setup</button>
          </div>
        </>
      )}
      {error && <p className="error-text" role="alert">{error}</p>}
    </Card>
  );
}

type SetupState = {
  setup: { owner_ready: boolean; step: number; completed_at: string | null };
  workspace: { name: string; timezone: string; working_days: string } | null;
  email: Smtp | null;
};

export function ServerSetup() {
  const token = useHashParam('token');
  const [status, setStatus] = useState<ServerStatus | null>(null);
  const [me, setMe] = useState<Me | null | 'signed-out'>(null);
  const [state, setState] = useState<SetupState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  const again = () => setTick((t) => t + 1);
  useEffect(() => {
    (async () => {
      try {
        const s = await server.status();
        setStatus(s);
        if (s.setup.required) return;
        const m = await server.me().catch((e) => {
          if (e instanceof ApiError && e.status === 401) return 'signed-out' as const;
          throw e;
        });
        setMe(m);
        if (m !== 'signed-out' && m.user.role === 'owner' && !m.setup.completed_at) {
          setState(await server.get<SetupState>('/api/server/setup'));
        }
      } catch (e) {
        setError(errorText(e));
      }
    })();
  }, [tick]);
  if (error) return <Card step={1} title="Setup"><p className="error-text" role="alert">{error}</p></Card>;
  if (!status) return <Card step={1} title="Setup"><p className="muted">Connecting…</p></Card>;
  if (status.setup.required) {
    if (!token) {
      return (
        <Card step={1} title="Open the setup link">
          <p>
            Setting up needs the one-time link the server printed when it started. On the server, run{' '}
            <code>teambrew setup-link</code> for a new one (with Docker: <code>docker compose exec teambrew teambrew setup-link</code>).
          </p>
        </Card>
      );
    }
    return <StepOwner token={token} onDone={again} />;
  }
  if (status.setup.finished) {
    return (
      <Card step={5} title="This server is set up">
        <p>Setup is finished and closed.</p>
        <a className="btn primary" {...linkProps('/')}>Open the workspace</a>
      </Card>
    );
  }
  if (me === 'signed-out') {
    return (
      <Card step={status.setup.step} title="Sign in to go on">
        <p>The owner exists. Sign in as the owner to finish setting up; you'll come back to step {status.setup.step}.</p>
        <a className="btn primary" href="/signin?next=/setup-server">Sign in</a>
      </Card>
    );
  }
  if (me && me.user.role !== 'owner') {
    return (
      <Card step={status.setup.step} title="The owner finishes setup">
        <p>Only the owner sets up the server. You can use the workspace meanwhile.</p>
        <a className="btn" {...linkProps('/')}>Open the workspace</a>
      </Card>
    );
  }
  if (!me || !state) return <Card step={status.setup.step} title="Setup"><p className="muted">Loading…</p></Card>;
  const step = state.setup.step;
  if (step <= 2) return <StepWorkspace initial={state.workspace} onDone={again} />;
  if (step === 3) return <StepEmail me={me} saved={state.email} onDone={again} />;
  return <StepChecks onDone={() => location.assign('/')} />;
}
