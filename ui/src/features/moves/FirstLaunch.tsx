// First launch (plan, 9.1): "How will you use Crewline?" with three cards.
// "Just me, on this computer" is the default, with its one screen inline:
// your name, a workspace name, and "Start empty" or "Start from a sample
// project". The other two cards join a team, or start here to move later.
import { useRef, useState } from 'react';
import { api } from '../../api';
import { UpdateCheckNote } from '../release_ops';
import { linkProps, navigate } from '../../router';
import { useFetch, useStore } from '../../store';
import { ReplaceDialog } from './ReplaceDialog';
import { JoinTeamDialog, TeamList } from './Teams';
import { ShareOnNetworkForm } from '../lan';
import type { MovesStatus } from './movesApi';

const I_COMPUTER = <><rect x="3" y="4" width="18" height="12" rx="2" /><path d="M8 20h8M12 16v4" /></>;
const I_NETWORK = <><path d="M4 10a11 11 0 0 1 16 0" /><path d="M7.5 13.5a6 6 0 0 1 9 0" /><circle cx="12" cy="17.5" r="1.6" /></>;
const I_SERVER = <><rect x="4" y="3.5" width="16" height="7" rx="1.5" /><rect x="4" y="13.5" width="16" height="7" rx="1.5" /><path d="M8 7h.01M8 17h.01M12 7h4M12 17h4" /></>;

const DAYS = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];

/** This computer's working week, from its region's weekend (ISO 1 = Monday
 * .. 7 = Sunday); Monday to Friday when the browser cannot say. */
function regionWeek(): number[] {
  try {
    type WeekInfo = { weekend?: number[] };
    const loc = new Intl.Locale(navigator.language) as Intl.Locale & { getWeekInfo?: () => WeekInfo; weekInfo?: WeekInfo };
    const weekend = (loc.getWeekInfo?.() ?? loc.weekInfo)?.weekend;
    if (Array.isArray(weekend) && weekend.length > 0 && weekend.length < 7) {
      return [1, 2, 3, 4, 5, 6, 7].filter((d) => !weekend.includes(d));
    }
  } catch {
    // An unknown locale keeps Monday to Friday.
  }
  return [1, 2, 3, 4, 5];
}

/** "Monday to Friday", "Sunday to Thursday", or a list when the days are apart. */
function describeWeek(days: number[]): string {
  const has = (d: number) => days.includes(((d + 6) % 7) + 1);
  for (const start of days) {
    if (has(start - 1) && days.length < 7) continue;
    let n = 1;
    while (n < days.length && has(start + n)) n += 1;
    if (n === days.length) return n === 1 ? DAYS[start - 1] : `${DAYS[start - 1]} to ${DAYS[(start + n - 2) % 7]}`;
  }
  return days.map((d) => DAYS[d - 1]).join(', ');
}

function BigIcon({ d }: { d: React.ReactNode }) {
  return (
    <span className="place-icon" aria-hidden="true">
      <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">{d}</svg>
    </span>
  );
}

function Facts({ rows }: { rows: [string, React.ReactNode][] }) {
  return (
    <dl className="place-facts">
      {rows.map(([k, v]) => (
        <div key={k}>
          <dt>{k}</dt>
          <dd>{v}</dd>
        </div>
      ))}
    </dl>
  );
}

function KeptOn({ where, mono }: { where: string; mono?: boolean }) {
  return (
    <p className="kept-on-chip">
      <span className="muted">The app shows</span>
      <span className="chip-kept"><span className="dot" aria-hidden="true" />Kept on: <span className={mono ? 'mono' : ''}>{where}</span></span>
    </p>
  );
}

export function FirstLaunchPage() {
  const { app, refresh } = useStore();
  const { data: status } = useFetch<MovesStatus>('/api/moves/status');
  const [name, setName] = useState('');
  const [ws, setWs] = useState('');
  const [sample, setSample] = useState(false);
  const [later, setLater] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [join, setJoin] = useState<null | 'network' | 'server'>(null);
  const [sharing, setSharing] = useState(false);
  const [opening, setOpening] = useState(false);
  const nameRef = useRef<HTMLInputElement>(null);
  const tz = Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  const [week] = useState(regionWeek);
  const hasWorkspace = app?.state === 'ready';

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const r = await api.post<{ sample_key: string | null }>('/api/moves/start', {
        your_name: name,
        workspace_name: ws,
        timezone: tz,
        working_days: week.join(','),
        sample,
      });
      navigate(r.sample_key ? `/p/${r.sample_key}` : '/', true);
      refresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setBusy(false);
    }
  };
  const shareThisComputer = async () => {
    if (!hasWorkspace) {
      setBusy(true);
      setError(null);
      try {
        await api.post('/api/moves/start', {
          your_name: name.trim() || 'Workspace owner',
          workspace_name: ws.trim() || 'My team workspace',
          timezone: tz,
          working_days: week.join(','),
          sample: false,
        });
        await refresh();
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
        setBusy(false);
        return;
      }
    }
    setBusy(false);
    setSharing(true);
  };

  const setUpServerLater = () => {
    setLater(true);
    nameRef.current?.focus();
  };

  return (
    <div className="welcome">
      <header className="welcome-head">
        <div className="mv-brand">
          <span className="mv-brand-mark" aria-hidden="true">
            <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round"><path d="M4 6h9M8 12h12M4 18h7" /></svg>
          </span>
          <span className="mv-brand-name">Crewline</span>
        </div>
        <h1>Welcome to Crewline</h1>
        <h2 className="welcome-question">How will you use Crewline?</h2>
        <p className="muted welcome-lead">
          Pick where your workspace lives. Each plan has one home, and the app always says where it is kept. You can change
          it later in Settings, under “Where this workspace lives”.
        </p>
      </header>

      <div className="place-cards">
        <section className="place-card default" aria-labelledby="place-me">
          <div className="place-top"><BigIcon d={I_COMPUTER} /><span className="chip-default">Default</span></div>
          <h2 id="place-me">Just me, on this computer</h2>
          <p className="muted">For one person, a lead drafting a plan, or anyone trying Crewline. No server, no account.</p>
          <KeptOn where="this computer" />
          {hasWorkspace ? (
            <div className="place-actions">
              <p>This computer already has a workspace: <strong>{app?.workspace?.name}</strong>.</p>
              <a className="btn primary big" {...linkProps('/')}>Open {app?.workspace?.name}</a>
            </div>
          ) : (
            <form className="place-form" onSubmit={submit} aria-label="Set up a workspace on this computer">
              {later && (
                <p className="note" role="status">
                  Start here; when your server is ready, move the workspace there from Settings → Where this workspace lives →
                  Change… → Move to a server. Everything comes along, with its history.
                </p>
              )}
              <label className="field">
                <span>Your name</span>
                <input ref={nameRef} autoFocus required value={name} onChange={(e) => setName(e.target.value)} maxLength={80} />
              </label>
              <label className="field">
                <span>Workspace name</span>
                <input required value={ws} onChange={(e) => setWs(e.target.value)} maxLength={80} placeholder="Northwind Studio" />
              </label>
              <p className="muted small">
                Timezone: <span className="mono">{tz}</span>. Working days: {describeWeek(week)}. Both from this computer’s
                settings.
              </p>
              <fieldset className="field start-choice">
                <legend>Start with</legend>
                <label className="mv-check">
                  <input type="radio" name="start" checked={!sample} onChange={() => setSample(false)} />
                  An empty workspace
                </label>
                <label className="mv-check">
                  <input type="radio" name="start" checked={sample} onChange={() => setSample(true)} />
                  A sample project: a website relaunch with dates, people and a few finished tasks
                </label>
              </fieldset>
              {error && <p className="error-text" role="alert">{error}</p>}
              <button type="submit" className="btn primary big" disabled={busy}>Create workspace</button>
            </form>
          )}
          <Facts rows={[
            ['Where the data lives', 'One file in this computer’s app-data folder, plus daily backups.'],
            ['Who signs in', 'Nobody. Your account on this computer is the boundary.'],
            ['Browsers and phones', 'They cannot reach it. To use this plan from another computer, move it to a server.'],
          ]} />
        </section>

        <section className="place-card" aria-labelledby="place-net">
          <div className="place-top"><BigIcon d={I_NETWORK} /></div>
          <h2 id="place-net">My team, on our network</h2>
          <p className="muted">One machine on the local network holds the workspace, and teammates sign in to it.</p>
          <KeptOn where="Asha’s laptop" />
          <div className="place-actions">
            <button type="button" className="mv-choice" onClick={shareThisComputer} disabled={busy}>
              <span className="mv-choice-title">Share from this computer</span>
              <span className="mv-choice-line">Create the local workspace if needed, then set an owner email and password.</span>
            </button>
            <button type="button" className="mv-choice" onClick={() => setJoin('network')}>
              <span className="mv-choice-title">Join a team on this network</span>
              <span className="mv-choice-line">Paste the invite link, or type the address of the computer that shares the team.</span>
            </button>
          </div>
          <Facts rows={[
            ['Where the data lives', 'The sharing computer while Crewline is open, or an always-on box on your network.'],
            ['Who signs in', 'Teammates sign in with their own accounts. Joining is by invite only.'],
          ]} />
        </section>

        <section className="place-card" aria-labelledby="place-srv">
          <div className="place-top"><BigIcon d={I_SERVER} /></div>
          <h2 id="place-srv">My team, through a server</h2>
          <p className="muted">Self-hosted by one admin on a VPS, home server or NAS. Always on, for members away from the office.</p>
          <KeptOn where="plan.example.com" mono />
          <div className="place-actions">
            <button type="button" className="mv-choice" onClick={() => setJoin('server')}>
              <span className="mv-choice-title">Join a team server</span>
              <span className="mv-choice-line">Open your invite link, or type the server’s address and sign in.</span>
            </button>
            <button type="button" className="mv-choice" onClick={setUpServerLater} disabled={hasWorkspace}>
              <span className="mv-choice-title">I’ll set up a server</span>
              <span className="mv-choice-line">Starts a workspace on this computer that can move to your server later.</span>
            </button>
          </div>
          <Facts rows={[
            ['Where the data lives', 'The server’s data folder, with nightly backups.'],
            ['Browsers and phones', 'A browser or the installable web app, over https.'],
          ]} />
        </section>
      </div>

      {sharing && (
        <ShareOnNetworkForm
          onCancel={() => setSharing(false)}
          onDone={() => { setSharing(false); refresh(); }}
        />
      )}

      <div className="welcome-foot">
        {status?.desktop !== false && <UpdateCheckNote />}
        {status?.desktop !== false && (
          <button type="button" className="link-button" onClick={() => setOpening(true)}>
            Open a backup or exported workspace
          </button>
        )}
        <p className="muted small">
          Opens this computer’s own backups, or a workspace file carried here from another computer. Later, the same choice
          is in Settings. Starting on just this computer? You can join a team later too, from Teams → “Join a team” in the
          sidebar.
        </p>
        <TeamList />
      </div>

      <JoinTeamDialog open={join !== null} kind={join ?? 'any'} onClose={() => setJoin(null)} />
      <ReplaceDialog open={opening} onClose={() => setOpening(false)} mode="open"
        hasWorkspace={hasWorkspace} locked={status?.locked === true} />
    </div>
  );
}
