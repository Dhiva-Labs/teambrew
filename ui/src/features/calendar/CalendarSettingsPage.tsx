// Settings -> Calendar: subscribe links (servers), Export .ics, and Google
// Calendar (plan, section 8 and D23).
import { useEffect, useRef, useState } from 'react';
import { api, type Project } from '../../api';
import { PageBack } from '../../components/bits';
import { useAct, useFetch, useStore } from '../../store';
import { DownloadButton } from './DownloadButton';
import { DrivePanel } from './Drive';
import { type Disconnected, type Feeds, type FlowStatus, type GoogleStatus, qs, when } from './types';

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
    <section className="panel form cal-panel" aria-labelledby="h-feeds">
      <div className="cal-head">
        <h2 id="h-feeds">Subscribe links</h2>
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
    <section className="panel form cal-panel" aria-labelledby="h-ics">
      <h2 id="h-ics">Export .ics</h2>
      <p className="muted cal-text">
        A one-time file of the same events, for any calendar app. Imported events never update, so import the file
        into a calendar of its own named "Crewline": then you can delete that calendar and import again later. Google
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
          ? "Make a Desktop app client in your company's Google Cloud project, then drop its JSON file here. It replaces the connection that comes with Crewline on this computer."
          : "Make a Web application client in your company's Google Cloud project. It replaces Dhiva Labs' relay on this server."}{' '}
        Crewline asks Google only for its own calendars and the files it makes, never your other calendars, events or files.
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

function ConnectFlow({ status, reconnect, onDone }: { status: GoogleStatus; reconnect?: boolean; onDone: () => void }) {
  const { projects, setError, refresh } = useStore();
  const live = projects.filter((p) => !p.deleted_at);
  const [selection, setSelection] = useState<'mine' | 'projects'>(status.link?.selection ?? 'mine');
  const [chosen, setChosen] = useState<string[]>(status.link?.projects ?? []);
  const [flow, setFlow] = useState<{ id: string; url: string } | null>(null);
  const [fs, setFs] = useState<FlowStatus | null>(null);
  const timer = useRef<number | null>(null);
  useEffect(() => () => { if (timer.current) window.clearInterval(timer.current); }, []);
  const stopPolling = () => {
    if (timer.current) window.clearInterval(timer.current);
    timer.current = null;
  };
  const start = async () => {
    try {
      const r = await api.post<{ flow_id: string; auth_url: string }>('/api/calendar/google/connect', {
        selection,
        projects: selection === 'projects' ? chosen : [],
      });
      setError(null);
      setFlow({ id: r.flow_id, url: r.auth_url });
      setFs({ state: 'waiting' });
      // The system browser: Google refuses embedded browsers.
      window.open(r.auth_url, '_blank', 'noopener,noreferrer');
      stopPolling();
      timer.current = window.setInterval(async () => {
        try {
          const s = await api.get<FlowStatus>(`/api/calendar/google/connect/${r.flow_id}`);
          if (s.state === 'confirm') {
            // Google's own consent screen already showed the account, so
            // finish at once. Google asks which account each time (select_account);
            // Disconnect, then Connect, switches to another one.
            stopPolling();
            await api.post(`/api/calendar/google/connect/${r.flow_id}/confirm`);
            setError(null);
            setFlow(null);
            setFs(null);
            refresh();
          onDone();
            return;
          }
          setFs(s);
          if (s.state !== 'waiting') stopPolling();
        } catch (e) {
          stopPolling();
          setFs({ state: 'failed', message: e instanceof Error ? e.message : String(e) });
        }
      }, 1200);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };
  const cancel = async () => {
    stopPolling();
    if (flow) await api.del(`/api/calendar/google/connect/${flow.id}`).catch(() => undefined);
    setFlow(null);
    setFs(null);
  };
  const confirm = async () => {
    if (!flow) return;
    try {
      await api.post(`/api/calendar/google/connect/${flow.id}/confirm`);
      setError(null);
      setFlow(null);
      setFs(null);
      refresh();
      onDone();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };
  if (flow && fs?.state === 'confirm')
    return (
      <div className="cal-confirm" role="alertdialog" aria-labelledby="h-confirm">
        <h3 id="h-confirm">Connect {fs.email}?</h3>
        <p className="muted cal-text">
          Google answered for <strong>{fs.email}</strong>. If that is the wrong Google account, choose Cancel and sign
          in to the right one in your browser first.
        </p>
        <div className="row">
          <button type="button" className="btn primary" onClick={confirm}>Connect {fs.email}</button>
          <button type="button" className="btn" onClick={cancel}>Cancel</button>
        </div>
      </div>
    );
  if (flow)
    return (
      <div className="cal-waiting" role="status">
        {fs?.state === 'failed' ? (
          <>
            <p className="error-text">{fs.message}</p>
            <div className="row">
              <button type="button" className="btn primary" onClick={start}>Try again</button>
              <button type="button" className="btn" onClick={cancel}>Cancel</button>
            </div>
          </>
        ) : (
          <>
            <p>Waiting for Google. Finish on Google's page in your browser, then come back here.</p>
            <div className="row">
              <a className="btn" href={flow.url} target="_blank" rel="noreferrer">Open Google's page again</a>
              <button type="button" className="btn" onClick={cancel}>Cancel</button>
            </div>
          </>
        )}
      </div>
    );
  const off = status.mode === 'server' && status.policy.google_calendar === 'off';
  if (off) return <p className="muted">Your workspace's admin has turned Google Calendar off.</p>;
  if (reconnect)
    return (
      <div className="cal-connect">
        <div className="row">
          <button type="button" className="btn primary" onClick={start}>Reconnect Google</button>
        </div>
      </div>
    );
  const what = selection === 'mine' ? 'My tasks' : `All tasks in ${chosen.length} project${chosen.length === 1 ? '' : 's'}`;
  return (
    <div className="cal-connect">
      <div className="row">
        <button type="button" className="btn primary cal-big" disabled={selection === 'projects' && chosen.length === 0} onClick={start}>
          Connect Google Calendar
        </button>
      </div>
      <p className="muted small cal-text">
        Google's page opens in your browser. {selection === 'mine' ? 'Tasks assigned to you' : 'Those tasks'} then appear
        in a calendar named "{status.calendar_name}" in your Google account, usually within a minute of each change, one
        way: changes made in Google never come back.
      </p>
      <details className="cal-details">
        <summary>Options: {what}</summary>
        <WhatGoes selection={selection} setSelection={setSelection} chosen={chosen} setChosen={setChosen}
          projects={live} policy={status.policy} mode={status.mode} />
      </details>
    </div>
  );
}

function Connected({ status, onDisconnected }: { status: GoogleStatus; onDisconnected: (d: Disconnected) => void }) {
  const link = status.link!;
  const act = useAct();
  const { projects, refresh } = useStore();
  const [changing, setChanging] = useState(false);
  const [selection, setSelection] = useState<'mine' | 'projects'>(link.selection);
  const [chosen, setChosen] = useState<string[]>(link.projects);
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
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
            Disconnecting. Crewline couldn't reach Google, so it has stopped sending tasks to your calendar, and it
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
          <span className="grow">Google no longer accepts Crewline's access, so changes aren't reaching your calendar. Reconnect to carry on with the same calendar.</span>
        </div>
      )}
      {link.status === 'paused' && link.paused_reason === 'calendar_deleted' && (
        <div className="banner warn cal-banner" role="status">
          <span className="grow">The Crewline calendar was deleted in Google.</span>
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
        <dt>Last full check</dt><dd>{when(link.last_full_check_at)}</dd>
        {link.last_error && (<><dt>Problem</dt><dd className="error-text">{link.last_error}</dd></>)}
      </dl>
      {link.status === 'reconnect' && <ConnectFlow status={status} reconnect onDone={refresh} />}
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
            Crewline removes the events it added and forgets its access. The calendar itself stays in your Google
            account, with any events you added to it yourself.
          </p>
          <div className="row">
            <button type="button" className="btn danger" disabled={busy} onClick={disconnect}>Disconnect</button>
            <button type="button" className="btn" onClick={() => setAsking(false)}>Keep it connected</button>
          </div>
        </div>
      ) : (
        <div className="row cal-wrap">
          <button type="button" className="btn" disabled={busy || link.status !== 'active'}
            onClick={() => run(() => api.post('/api/calendar/google/check'))}>
            {busy ? 'Checking…' : 'Check now'}
          </button>
          <button type="button" className="btn" onClick={() => setChanging(true)}>Change what goes</button>
          <button type="button" className="btn danger" onClick={() => setAsking(true)}>Disconnect</button>
        </div>
      )}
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
                : 'Optional. A company whose policy needs its own Google Cloud client can use it here instead of the one that comes with Crewline. Most people never need this.'}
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
  if (c.bundled) return 'Uses the Google connection that comes with Crewline.';
  return null;
}

function GooglePanel() {
  const { data: status, error } = useFetch<GoogleStatus>('/api/calendar/google');
  const [done, setDone] = useState<Disconnected | null>(null);
  const { refresh } = useStore();
  const calendarLink = status?.link?.calendar_on ? status.link : null;
  return (
    <section className="panel form cal-panel" aria-labelledby="h-google">
      <h2 id="h-google">Google Calendar</h2>
      {error && <p className="error-text">{error}</p>}
      {done ? (
        <div role="status" className="cal-done">
          <p>{done.pending ? done.message : `Google Calendar is disconnected. ${done.message}`}</p>
          <button type="button" className="btn small" onClick={() => { setDone(null); refresh(); }}>OK</button>
        </div>
      ) : !status ? (
        <p className="muted">Loading…</p>
      ) : !status.client ? (
        <p className="muted cal-text">
          {status.mode === 'server'
            ? "Google connection isn't available on this server. Its admin can turn on Dhiva Labs' relay, or use the company's own Google client under Advanced."
            : "Google connection isn't available in this build of Crewline."}
        </p>
      ) : calendarLink ? (
        <Connected status={{ ...status, link: calendarLink }} onDisconnected={setDone} />
      ) : (
        <ConnectFlow status={status} onDone={refresh} />
      )}
      {status?.client && clientLine(status.client) && <p className="cal-client small muted">{clientLine(status.client)}</p>}
      {status && <Advanced status={status} onDone={refresh} />}
      {status?.mode === 'server' && status.can_admin && <Policy status={status} />}
    </section>
  );
}

export function CalendarSettingsPageBody() {
  return (
    <div className="view settings-view cal-settings">
      <PageBack to="/settings" label="Back to Settings" />
      <header className="page-header">
        <h1>Calendar and Google Drive</h1>
        <p className="muted cal-text">Put your tasks in your calendar app, and keep backups and reports in Google Drive.</p>
      </header>
      <GooglePanel />
      <DrivePanel />
      <IcsPanel />
      <FeedsPanel />
    </div>
  );
}
