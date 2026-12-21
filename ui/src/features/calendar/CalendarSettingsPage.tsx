// Settings -> Connections: the Google Calendar card, and the Calendar feeds
// card with subscribe links (servers) and Export .ics (plan, section 8 and D23).
import { useEffect, useState } from 'react';
import { api, type Project } from '../../api';
import { ConnectionCard, type ConnectionState, type MenuItem } from '../../components/ConnectionCard';
import { useAct, useFetch, useStore } from '../../store';
import { DownloadButton } from './DownloadButton';
import { ConsentSteps, useConsent } from './Drive';
import { type Disconnected, type Feeds, type GoogleStatus, qs, when } from './types';

function Copy({ text, label }: { text: string; label: string }) {
  const [done, setDone] = useState(false);
  return (
    <button
      type="button"
      className="btn small"
      onClick={async () => {
        try {
          await navigator.clipboard.writeText(text);
          setDone(true);
          setTimeout(() => setDone(false), 1500);
        } catch {
          setDone(false);
        }
      }}
    >
      {done ? 'Copied' : label}
    </button>
  );
}

function FeedsPanel() {
  const { projects } = useStore();
  const act = useAct();
  const { data } = useFetch<Feeds>('/api/calendar/feeds');
  const [made, setMade] = useState<{ id: string; url: string } | null>(null);
  const [project, setProject] = useState('');
  const live = projects.filter((p) => !p.deleted_at);
  const make = async (projectId: string | null) => {
    const r = await act(() => api.post<{ id: string; path: string }>('/api/calendar/feeds', { project: projectId }));
    if (r) setMade({ id: r.id, url: `${location.origin}${r.path}` });
  };
  const mine = data?.feeds.find((f) => !f.project_id);
  const projectFeeds = data?.feeds.filter((f) => f.project_id) ?? [];
  return (
    <section className="cal-subsection" aria-labelledby="h-feeds">
      <div className="cal-head">
        <h3 id="h-feeds">Subscribe links</h3>
        {data && !data.server && <span className="pill">Server only</span>}
      </div>
      {data && !data.server ? (
        <p className="muted cal-text">
          A subscribe link keeps a calendar app such as Google Calendar, Outlook or Apple Calendar up to date with
          your tasks. Those apps fetch the link over the internet, and they can't reach a workspace kept on this
          computer, so subscribe links work only when the workspace is on a team server. Use <strong>Export .ics</strong>{' '}
          above instead, or connect Google Calendar.
        </p>
      ) : (
        <>
          <p className="muted cal-text">
            A private link for your calendar app. Anyone with the link can see those tasks, so keep it to
            yourself; <strong>Reset link</strong> ends the old one. Google can take up to a day to show changes. For
            changes within a minute, connect Google Calendar.
          </p>
          {made && (
            <div className="cal-secret" role="status">
              <span className="small">Your new link. It is shown only now:</span>
              <code className="mono cal-url">{made.url}</code>
              <div className="row">
                <Copy text={made.url} label="Copy link" />
                <button type="button" className="btn small" onClick={() => setMade(null)}>Done</button>
              </div>
            </div>
          )}
          <ul className="plain-list cal-links" aria-label="Your subscribe links">
            <li>
              <span className="grow">
                <strong>My tasks</strong>
                <span className="muted small cal-meta">
                  {mine ? `Made ${when(mine.created_at)}, last read ${when(mine.last_used_at)}` : 'No link yet'}
                </span>
              </span>
              <button type="button" className="btn small" onClick={() => make(null)}>
                {mine ? 'Reset link' : 'Make a link'}
              </button>
              {mine && (
                <button type="button" className="btn small danger" onClick={() => act(() => api.del(`/api/calendar/feeds/${mine.id}`))}>
                  Remove
                </button>
              )}
            </li>
            {projectFeeds.map((f) => (
              <li key={f.id}>
                <span className="grow">
                  <strong>{f.project_key} {f.project_name}</strong>
                  <span className="muted small cal-meta">Made {when(f.created_at)}, last read {when(f.last_used_at)}</span>
                </span>
                <button type="button" className="btn small" onClick={() => make(f.project_id)}>Reset link</button>
                <button type="button" className="btn small danger" onClick={() => act(() => api.del(`/api/calendar/feeds/${f.id}`))}>
                  Remove
                </button>
              </li>
            ))}
          </ul>
          <div className="row cal-wrap">
            <label className="field cal-select">
              <span>A project's tasks</span>
              <select value={project} onChange={(e) => setProject(e.target.value)}>
                <option value="">Choose a project</option>
                {live.map((p) => <option key={p.id} value={p.id}>{p.key} {p.name}</option>)}
              </select>
            </label>
            <button type="button" className="btn cal-end" disabled={!project} onClick={() => make(project)}>Make a project link</button>
          </div>
        </>
      )}
    </section>
  );
}

function IcsPanel() {
  const { projects } = useStore();
  const [project, setProject] = useState('');
  const live = projects.filter((p) => !p.deleted_at);
  return (
    <section className="cal-subsection" aria-labelledby="h-ics">
      <h3 id="h-ics">Export .ics</h3>
      <p className="muted cal-text">
        A one-time file of the same events, for any calendar app. Imported events never update, so import the file
        into a calendar of its own named "Teambrew": then you can delete that calendar and import again later. Google
        Calendar takes files up to 1 MB.
      </p>
      <div className="row cal-wrap">
        <label className="field cal-select">
          <span>Which tasks</span>
          <select value={project} onChange={(e) => setProject(e.target.value)}>
            <option value="">My tasks</option>
            {live.map((p) => <option key={p.id} value={p.key}>All of {p.key} {p.name}</option>)}
          </select>
        </label>
        <DownloadButton className="btn primary cal-end" path={`/api/calendar/export.ics${qs({ project })}`}>
          Export .ics
        </DownloadButton>
      </div>
    </section>
  );
}

const SETUP_PAGE = 'https://console.cloud.google.com/auth/overview/personal';

const ONLY_ME_STEPS = [
  <>Choose <strong>Open Google's setup page</strong>. It makes a project and a <strong>Desktop app</strong> client in one step. Only the Google account that made it can connect, with no review and no warning screen.</>,
  <>Download the client's JSON file at once: Google shows the secret only once.</>,
  <>Turn on the <strong>Google Calendar API</strong> for that project (and the <strong>Google Drive API</strong>, for Google Drive), if they are not on already.</>,
  <>Drop the JSON file here, or choose it.</>,
];

const TEAM_STEPS = [
  <>In Google Cloud console, create a project, turn on the <strong>Google Calendar API</strong> (and the <strong>Google Drive API</strong>, for Google Drive), and fill in Branding (app name and support email).</>,
  <>Under Audience, choose <strong>Internal</strong> if everyone uses one Google Workspace. Otherwise choose <strong>External</strong>, then <strong>Publish app</strong>. Never leave it in Testing: Google ends test connections after 7 days.</>,
  <>Under Data Access, add the scopes <code>calendar.app.created</code>, <code>drive.file</code>, <code>openid</code> and <code>email</code>.</>,
  <>Create a <strong>Web application</strong> client with the redirect address shown below. Paste its ID and secret, or choose its JSON file.</>,
];

/** A drop zone for Google's client JSON file, with a keyboard-reachable file input. */
function JsonDrop({ fileName, onFile }: { fileName: string; onFile: (name: string, text: string) => void }) {
  const [over, setOver] = useState(false);
  const take = async (f: File | undefined) => {
    if (f) onFile(f.name, await f.text());
  };
  return (
    <label
      className={`cal-drop${over ? ' over' : ''}`}
      onDragOver={(e) => { e.preventDefault(); setOver(true); }}
      onDragLeave={() => setOver(false)}
      onDrop={(e) => { e.preventDefault(); setOver(false); void take(e.dataTransfer.files?.[0]); }}
    >
      <span className="cal-drop-title">{fileName ? `Chosen: ${fileName}` : 'Drop the client JSON file here'}</span>
      <span className="small muted">or choose it</span>
      <input
        type="file"
        aria-label="The client's JSON file"
        accept=".json,application/json"
        onChange={(e) => void take(e.target.files?.[0])}
      />
    </label>
  );
}

function ClientSetup({ status, onDone }: { status: GoogleStatus; onDone: () => void }) {
  const act = useAct();
  const desktop = status.mode === 'desktop';
  const [kind, setKind] = useState<'desktop' | 'web'>(status.client?.kind ?? (desktop ? 'desktop' : 'web'));
  const [json, setJson] = useState('');
  const [fileName, setFileName] = useState('');
  const [clientId, setClientId] = useState('');
  const [secret, setSecret] = useState('');
  const [publicUrl, setPublicUrl] = useState(status.client?.public_url ?? '');
  const redirect = publicUrl ? `${publicUrl.replace(/\/+$/, '')}/api/calendar/google/callback` : '';
  const send = async (body: { json: string | null; client_id: string | null; client_secret: string | null }) => {
    const ok = await act(() =>
      api.post('/api/calendar/google/client', { kind, ...body, public_url: kind === 'web' ? publicUrl : null }),
    );
    if (ok) onDone();
  };
  const save = (e: React.FormEvent) => {
    e.preventDefault();
    void send({ json: json || null, client_id: clientId || null, client_secret: secret || null });
  };
  const onFile = (name: string, text: string) => {
    setFileName(name);
    setJson(text);
    // On just this computer the file is all Google needs: save it at once.
    if (kind === 'desktop') void send({ json: text, client_id: null, client_secret: null });
  };
  return (
    <form className="cal-setup" onSubmit={save} aria-labelledby="h-client">
      <h3 id="h-client">Use your own Google client</h3>
      <p className="muted cal-text">
        {kind === 'desktop'
          ? "Make a Desktop app client in your company's Google Cloud project, then drop its JSON file here. It replaces the connection that comes with Teambrew on this computer."
          : "Make a Web application client in your company's Google Cloud project. It replaces Dhiva Labs' relay on this server."}{' '}
        Teambrew asks Google only for its own calendars and the files it makes, never your other calendars, events or files.
      </p>
      {!desktop && (
        <div role="radiogroup" aria-label="Who will connect" className="seg">
          <button type="button" role="radio" aria-checked={kind === 'desktop'} className={kind === 'desktop' ? 'on' : ''} onClick={() => setKind('desktop')}>
            Only me
          </button>
          <button type="button" role="radio" aria-checked={kind === 'web'} className={kind === 'web' ? 'on' : ''} onClick={() => setKind('web')}>
            My team
          </button>
        </div>
      )}
      {kind === 'desktop' && (
        <div className="row cal-wrap">
          <a className="btn" href={SETUP_PAGE} target="_blank" rel="noreferrer">Open Google's setup page</a>
        </div>
      )}
      {kind === 'web' && (
        <>
          <label className="field">
            <span>This server's address</span>
            <input type="url" placeholder="https://plan.example.com" value={publicUrl} onChange={(e) => setPublicUrl(e.target.value)} />
          </label>
          {redirect && (
            <div className="cal-redirect">
              <span className="small muted">Redirect address for Google:</span>
              <code className="mono cal-url">{redirect}</code>
              <Copy text={redirect} label="Copy" />
            </div>
          )}
          <p className="muted small cal-text">
            Google sends people back only to https addresses with a public name. A server on plain http, an IP address or a
            local name such as .local can't connect Google.
          </p>
        </>
      )}
      <JsonDrop fileName={fileName} onFile={onFile} />
      <details className="cal-details">
        <summary>Show me how</summary>
        <ol className="cal-steps">
          {(kind === 'desktop' ? ONLY_ME_STEPS : TEAM_STEPS).map((s, i) => <li key={i}>{s}</li>)}
        </ol>
      </details>
      <details className="cal-details">
        <summary>Or paste the client ID and secret</summary>
        <div className="grid">
          <label className="field">
            <span>Client ID</span>
            <input value={clientId} autoComplete="off" onChange={(e) => setClientId(e.target.value)} />
          </label>
          <label className="field">
            <span>Client secret</span>
            <input value={secret} type="password" autoComplete="off" onChange={(e) => setSecret(e.target.value)} />
          </label>
        </div>
      </details>
      <div className="row">
        <button type="submit" className="btn primary" disabled={!json && !clientId}>Save Google client</button>
        <button type="button" className="btn" onClick={onDone}>Cancel</button>
      </div>
    </form>
  );
}

function WhatGoes({
  selection, setSelection, chosen, setChosen, projects, policy, mode,
}: {
  selection: 'mine' | 'projects';
  setSelection: (s: 'mine' | 'projects') => void;
  chosen: string[];
  setChosen: (c: string[]) => void;
  projects: Project[];
  policy: GoogleStatus['policy'];
  mode: GoogleStatus['mode'];
}) {
  const projectsAllowed = mode === 'desktop' || policy.google_calendar === 'members_choose';
  return (
    <fieldset className="field cal-what">
      <legend>What goes to Google</legend>
      <label className="check">
        <input type="radio" name="what" checked={selection === 'mine'} onChange={() => setSelection('mine')} />
        My tasks (assigned to me)
      </label>
      <label className="check">
        <input type="radio" name="what" checked={selection === 'projects'} disabled={!projectsAllowed} onChange={() => setSelection('projects')} />
        All tasks in these projects
      </label>
      {!projectsAllowed && <span className="small muted">Your workspace's admin allows only My tasks.</span>}
      {selection === 'projects' && (
        <div className="cal-projects">
          {projects.map((p) => (
            <label key={p.id} className="check">
              <input
                type="checkbox"
                checked={chosen.includes(p.id)}
                onChange={(e) => setChosen(e.target.checked ? [...chosen, p.id] : chosen.filter((x) => x !== p.id))}
              />
              {p.key} {p.name}
            </label>
          ))}
        </div>
      )}
    </fieldset>
  );
}

function Connected({ status, onDisconnected, changing, setChanging, asking, setAsking }: {
  status: GoogleStatus;
  onDisconnected: (d: Disconnected) => void;
  changing: boolean;
  setChanging: (v: boolean) => void;
  asking: boolean;
  setAsking: (v: boolean) => void;
}) {
  const link = status.link!;
  const act = useAct();
  const { projects } = useStore();
  const [selection, setSelection] = useState<'mine' | 'projects'>(link.selection);
  const [chosen, setChosen] = useState<string[]>(link.projects);
  const [busy, setBusy] = useState(false);
  // Shown at once; put back if the change is refused.
  const [twoWay, setTwoWay] = useState(link.two_way);
  useEffect(() => setTwoWay(link.two_way), [link.two_way]);
  const names = link.projects.map((id) => projects.find((p) => p.id === id)?.key ?? 'a removed project');
  const run = async (f: () => Promise<unknown>) => {
    setBusy(true);
    await act(f);
    setBusy(false);
  };
  const { setError } = useStore();
  const disconnect = async () => {
    // Not through useAct: its refresh would replace this panel before the
    // message shows. The message is the Google panel's, so a live refresh
    // (the link is gone) keeps it; the panel refreshes when the person
    // chooses OK.
    setBusy(true);
    try {
      const r = await api.post<Disconnected>('/api/calendar/google/disconnect');
      setError(null);
      onDisconnected(r);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
      setAsking(false);
    }
  };
  if (link.status === 'disconnecting')
    return (
      <div className="cal-connected">
        <div className="banner warn cal-banner" role="status">
          <span className="grow">
            Disconnecting. Teambrew couldn't reach Google, so it has stopped sending tasks to your calendar, and it
            removes its events and revokes its access as soon as Google answers.
          </span>
          <button type="button" className="btn small" disabled={busy} onClick={disconnect}>Try again now</button>
        </div>
        <dl className="facts">
          <dt>Connected as</dt><dd><strong>{link.google_email}</strong></dd>
          <dt>Calendar</dt><dd>{status.calendar_name}</dd>
          {link.last_error && (<><dt>Problem</dt><dd className="error-text">{link.last_error}</dd></>)}
        </dl>
      </div>
    );
  return (
    <div className="cal-connected">
      {link.status === 'reconnect' && (
        <div className="banner warn cal-banner" role="status">
          <span className="grow">Google no longer accepts Teambrew's access, so changes aren't reaching your calendar. Reconnect to carry on with the same calendar.</span>
        </div>
      )}
      {link.status === 'paused' && link.paused_reason === 'calendar_deleted' && (
        <div className="banner warn cal-banner" role="status">
          <span className="grow">The Teambrew calendar was deleted in Google.</span>
          <button type="button" className="btn small" disabled={busy} onClick={() => run(() => api.post('/api/calendar/google/recreate'))}>
            Make the calendar again
          </button>
        </div>
      )}
      {link.status === 'paused' && link.paused_reason === 'other_copy' && (
        <div className="banner warn cal-banner" role="status">
          <span className="grow">Another copy of this workspace now updates this calendar, so this one has stopped.</span>
        </div>
      )}
      <dl className="facts">
        <dt>Connected as</dt><dd><strong>{link.google_email}</strong></dd>
        <dt>Calendar</dt><dd>{status.calendar_name}</dd>
        <dt>What goes</dt><dd>{link.selection === 'mine' ? 'My tasks' : `All tasks in ${names.join(', ')}`}</dd>
        <dt>Status</dt>
        <dd>{link.status === 'active' ? 'Active' : link.status === 'reconnect' ? 'Needs reconnecting' : 'Paused'}</dd>
        <dt>Last push</dt><dd>{when(link.last_push_at)}</dd>
        {twoWay && (<><dt>Last looked in Google</dt><dd>{when(link.last_pull_at)}</dd></>)}
        <dt>Last full check</dt><dd>{when(link.last_full_check_at)}</dd>
        {link.last_error && (<><dt>Problem</dt><dd className="error-text">{link.last_error}</dd></>)}
      </dl>
      <label className="check">
        <input
          type="checkbox"
          checked={twoWay}
          disabled={busy}
          aria-describedby="cal-two-way-help"
          onChange={async (e) => {
            const on = e.target.checked;
            setTwoWay(on);
            setBusy(true);
            const ok = await act(() => api.post('/api/calendar/google/two-way', { on }));
            setBusy(false);
            if (!ok) setTwoWay(!on);
          }}
        />
        Bring date changes back from Google
      </label>
      <p id="cal-two-way-help" className="muted small cal-text">
        {twoWay
          ? "Move a task's event to other days in Google Calendar and the task's dates change here too, as your edit. Only dates come back: a title or description changed in Google is put back, and deleting an event there never deletes the task. If the task's dates changed here as well, or you can't edit it, Teambrew's dates stay."
          : 'Off: Teambrew only sends tasks to Google. Dates changed there are put back at the next full check.'}
      </p>
      {changing ? (
        <div className="cal-connect">
          <WhatGoes selection={selection} setSelection={setSelection} chosen={chosen} setChosen={setChosen}
            projects={projects.filter((p) => !p.deleted_at)} policy={status.policy} mode={status.mode} />
          <div className="row">
            <button type="button" className="btn primary" disabled={busy || (selection === 'projects' && chosen.length === 0)}
              onClick={async () => {
                setBusy(true);
                const ok = await act(() => api.post('/api/calendar/google/selection', { selection, projects: selection === 'projects' ? chosen : [] }));
                setBusy(false);
                if (ok) setChanging(false);
              }}>
              Save
            </button>
            <button type="button" className="btn" onClick={() => setChanging(false)}>Cancel</button>
          </div>
        </div>
      ) : asking ? (
        <div className="cal-confirm" role="alertdialog" aria-labelledby="h-disconnect">
          <h3 id="h-disconnect">Disconnect Google Calendar?</h3>
          <p className="muted cal-text">
            Teambrew removes the events it added and forgets its access. The calendar itself stays in your Google
            account, with any events you added to it yourself.
          </p>
          <div className="row">
            <button type="button" className="btn danger" disabled={busy} onClick={disconnect}>Disconnect</button>
            <button type="button" className="btn" onClick={() => setAsking(false)}>Keep it connected</button>
          </div>
        </div>
      ) : null}
    </div>
  );
}

function Policy({ status }: { status: GoogleStatus }) {
  const act = useAct();
  const [policy, setPolicy] = useState(status.policy.google_calendar);
  const [domain, setDomain] = useState(status.policy.google_domain ?? '');
  const [note, setNote] = useState<string | null>(null);
  const names: Record<string, string> = { off: 'Off', my_tasks: 'My tasks only', members_choose: 'Members choose' };
  return (
    <form className="cal-policy" aria-labelledby="h-policy" onSubmit={async (e) => {
      e.preventDefault();
      const r = await act(() => api.post<{ disconnected: number }>('/api/calendar/google/policy', { policy, domain: domain || null }));
      if (r) setNote(r.disconnected ? `Saved. ${r.disconnected} connection${r.disconnected === 1 ? ' was' : 's were'} disconnected.` : 'Saved.');
    }}>
      <h3 id="h-policy">For everyone in this workspace</h3>
      <p className="muted small cal-text">
        What may leave for Google. Members choose lets each person send My tasks or All tasks in projects they choose.
        Turning it off, or adding a domain, disconnects every connection it no longer allows.
      </p>
      <div role="radiogroup" aria-label="Google Calendar policy" className="seg">
        {(['off', 'my_tasks', 'members_choose'] as const).map((p) => (
          <button key={p} type="button" role="radio" aria-checked={policy === p} className={policy === p ? 'on' : ''} onClick={() => setPolicy(p)}>
            {names[p]}
          </button>
        ))}
      </div>
      <label className="field cal-select">
        <span>Only Google accounts at (optional)</span>
        <input placeholder="example.com" value={domain} onChange={(e) => setDomain(e.target.value)} />
      </label>
      <div className="row">
        <button type="submit" className="btn">Save policy</button>
        {note && <span className="small muted" role="status">{note}</span>}
      </div>
    </form>
  );
}

/** "Use your own Google client": optional, for a company whose policy needs its own. */
function Advanced({ status, onDone }: { status: GoogleStatus; onDone: () => void }) {
  const act = useAct();
  const [editing, setEditing] = useState(false);
  const own = status.client && !status.client.bundled ? status.client : null;
  const connected = !!status.link;
  if (status.mode === 'server' && !status.can_admin) return null;
  return (
    <details className="cal-details cal-advanced">
      <summary>Advanced</summary>
      <div className="cal-block">
        {editing ? (
          <ClientSetup status={status} onDone={() => { setEditing(false); onDone(); }} />
        ) : (
          <>
            <p className="muted small cal-text">
              {own
                ? `This ${status.mode === 'server' ? 'server' : 'install'} uses its own Google client: ${own.client_id} (${own.kind === 'desktop' ? 'Desktop app' : 'Web application'}).`
                : 'Optional. A company whose policy needs its own Google Cloud client can use it here instead of the one that comes with Teambrew. Most people never need this.'}
            </p>
            <div className="row cal-wrap">
              <button type="button" className="btn small" disabled={connected} onClick={() => setEditing(true)}>
                {own ? 'Change the Google client' : 'Use your own Google client'}
              </button>
              {own && (
                <button type="button" className="btn small" disabled={connected} onClick={() => act(() => api.del('/api/calendar/google/client'))}>
                  Stop using it
                </button>
              )}
              {connected && <span className="small muted">Disconnect Google first to change the client.</span>}
            </div>
          </>
        )}
      </div>
    </details>
  );
}

function clientLine(c: NonNullable<GoogleStatus['client']>) {
  if (c.relay) return `Connects through Dhiva Labs (${c.relay.replace(/^https?:\/\//, '')}).`;
  if (c.bundled) return 'Uses the Google connection that comes with Teambrew.';
  return null;
}

const CALENDAR_ICON = (
  <>
    <rect x="3" y="5" width="18" height="16" rx="2" />
    <path d="M3 10h18M8 3v4M16 3v4" />
    <path d="M8 14h3v3H8z" />
  </>
);

/** Google Calendar, in Settings -> Connections. */
export function GoogleCalendarCard() {
  const { data: status, error } = useFetch<GoogleStatus>('/api/calendar/google');
  const { projects, refresh } = useStore();
  const act = useAct();
  const [done, setDone] = useState<Disconnected | null>(null);
  const [open, setOpen] = useState(false);
  const [changing, setChanging] = useState(false);
  const [asking, setAsking] = useState(false);
  const [checking, setChecking] = useState(false);
  const [selection, setSelection] = useState<'mine' | 'projects'>('mine');
  const [chosen, setChosen] = useState<string[]>([]);
  const c = useConsent('/api/calendar/google/connect', refresh);
  const live = projects.filter((p) => !p.deleted_at);
  const link = status?.link?.calendar_on ? status.link : null;
  const policyOff = status?.mode === 'server' && status.policy.google_calendar === 'off';
  const busyFlow = !!c.flow;
  // Something to read or answer opens the details on its own.
  const mustOpen = busyFlow || !!done || asking || changing || link?.status === 'disconnecting' || link?.status === 'paused';
  const shown = open || mustOpen;

  let state: ConnectionState = 'loading';
  let note: React.ReactNode = null;
  let primary: React.ReactNode = null;
  const menu: MenuItem[] = [];
  if (error) {
    state = 'attention';
    note = <span className="error-text">{error}</span>;
  } else if (status && !status.client) {
    state = 'unavailable';
    note = status.mode === 'server'
      ? "Google connection isn't available on this server. Its admin can turn on Dhiva Labs' relay, or use the company's own Google client under Advanced."
      : "Google connection isn't available in this build of Teambrew.";
  } else if (status && link) {
    state = link.status === 'active' ? 'on' : 'attention';
    if (link.status === 'reconnect') {
      primary = (
        <button type="button" className="btn primary" disabled={busyFlow}
          onClick={() => c.start({ selection: link.selection, projects: link.projects })}>Reconnect Google</button>
      );
    } else if (link.status === 'active') {
      primary = (
        <button type="button" className="btn" disabled={checking}
          onClick={async () => { setChecking(true); await act(() => api.post('/api/calendar/google/check')); setChecking(false); }}>
          {checking ? 'Checking…' : 'Check now'}
        </button>
      );
    }
    if (link.status !== 'disconnecting') {
      menu.push({ label: 'Change what goes', onSelect: () => { setAsking(false); setChanging(true); } });
      menu.push({ label: 'Disconnect', danger: true, onSelect: () => { setChanging(false); setAsking(true); } });
    }
  } else if (status) {
    state = 'off';
    if (policyOff) note = "Your workspace's admin has turned Google Calendar off.";
    else
      primary = (
        <button type="button" className="btn primary" disabled={busyFlow || (selection === 'projects' && chosen.length === 0)}
          onClick={() => c.start({ selection, projects: selection === 'projects' ? chosen : [] })}>
          Connect Google Calendar
        </button>
      );
  }
  const what = selection === 'mine' ? 'My tasks' : `All tasks in ${chosen.length} project${chosen.length === 1 ? '' : 's'}`;

  return (
    <ConnectionCard id="google-calendar" title="Google Calendar" icon={CALENDAR_ICON}
      purpose="Your tasks in a calendar of their own in Google, updated within a minute of each change."
      state={state} account={link ? <>Connected as <strong>{link.google_email}</strong></> : undefined}
      note={note} primary={primary} menu={menu} open={shown} onToggle={() => setOpen(!shown)}>
      {done ? (
        <div role="status" className="cal-done">
          <p>{done.pending ? done.message : `Google Calendar is disconnected. ${done.message}`}</p>
          <button type="button" className="btn small" onClick={() => { setDone(null); setAsking(false); refresh(); }}>OK</button>
        </div>
      ) : c.flow ? (
        <ConsentSteps c={c} what="Google Calendar" />
      ) : status && link ? (
        <Connected status={{ ...status, link }} onDisconnected={(d) => { setAsking(false); setDone(d); }}
          changing={changing} setChanging={setChanging} asking={asking} setAsking={setAsking} />
      ) : status?.client && !policyOff ? (
        <div className="cal-connect">
          <p className="muted small cal-text">
            Google's page opens in your browser. {selection === 'mine' ? 'Tasks assigned to you' : 'Those tasks'} then appear
            in a calendar named "{status.calendar_name}" in your Google account, one way: changes made in Google never come back.
          </p>
          <details className="cal-details">
            <summary>Options: {what}</summary>
            <WhatGoes selection={selection} setSelection={setSelection} chosen={chosen} setChosen={setChosen}
              projects={live} policy={status.policy} mode={status.mode} />
          </details>
        </div>
      ) : null}
      {status?.client && clientLine(status.client) && <p className="cal-client small muted">{clientLine(status.client)}</p>}
      {status && <Advanced status={status} onDone={refresh} />}
      {status?.mode === 'server' && status.can_admin && <Policy status={status} />}
    </ConnectionCard>
  );
}

const FEED_ICON = (
  <>
    <path d="M5 4a15 15 0 0 1 15 15" />
    <path d="M5 10a9 9 0 0 1 9 9" />
    <circle cx="6" cy="18" r="1.6" />
  </>
);

/** Calendar feeds (.ics): a one-time export anywhere, subscribe links on servers. */
export function CalendarFeedsCard() {
  const { data } = useFetch<Feeds>('/api/calendar/feeds');
  const [open, setOpen] = useState(false);
  const count = data?.feeds.length ?? 0;
  const state: ConnectionState = !data ? 'loading' : count > 0 ? 'on' : 'off';
  return (
    <ConnectionCard id="calendar-feeds" title="Calendar feeds (.ics)" icon={FEED_ICON}
      purpose="Export tasks to any calendar app, or (on a team server) subscribe to a private link that stays up to date."
      state={state} stateLabel={!data ? undefined : count > 0 ? `${count} link${count === 1 ? '' : 's'}` : data.server ? 'No links' : 'Export only'}
      primary={<button type="button" className="btn" onClick={() => setOpen(true)}>Export .ics…</button>}
      open={open} onToggle={() => setOpen(!open)}>
      <IcsPanel />
      <FeedsPanel />
    </ConnectionCard>
  );
}
