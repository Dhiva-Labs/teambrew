// Settings: one area with its own sub-navigation, one section at a time at
// /settings/<section> (router.ts, SETTINGS_SECTIONS).
import { useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../api';
import { ConnectClaudePage } from '../features/ai';
import { CalendarFeedsCard, DriveBackupsBlock, DriveCard, GoogleCalendarCard } from '../features/calendar';
import { SharingPage, ShareOnNetworkForm, type LanStatus } from '../features/lan';
import { ProjectsTransferPage } from '../features/merge-import';
import { JoinTeamDialog, WhereItLives, type MovesStatus } from '../features/moves';
import { ReminderSwitches, UpdateCheckNote } from '../features/release_ops';
import { HolidaysPanel } from '../features/schedule';
import { AdminPage, useMe } from '../features/server';
import { EventNotificationSwitches } from '../features/team';
import { TipsSetting } from '../features/help';
import { linkProps, navigate, settingsPath, type SettingsSection } from '../router';
import { useAct, useFetch, useStore } from '../store';
import { timeZones } from '../format';
import { getTheme, setTheme, type ThemeChoice } from '../theme';
import { ConnectionCard } from './ConnectionCard';
import { Icon, icons } from './bits';
import { ProfilePage } from './ProfilePage';
import { SHORTCUT_GROUPS } from './Shortcuts';

const BELL = <path d="M6 16V11a6 6 0 0 1 12 0v5l1.5 2h-15zM10 20a2 2 0 0 0 4 0" />;
const HOLIDAY = (
  <>
    <rect x="3" y="5" width="18" height="16" rx="2" />
    <path d="M3 10h18M8 3v4M16 3v4M12 13.5l1 2 2.2.3-1.6 1.5.4 2.2-2-1-2 1 .4-2.2-1.6-1.5 2.2-.3z" />
  </>
);
const DATA = (
  <>
    <ellipse cx="12" cy="6" rx="7" ry="3" />
    <path d="M5 6v6c0 1.7 3.1 3 7 3s7-1.3 7-3V6M5 12v6c0 1.7 3.1 3 7 3s7-1.3 7-3v-6" />
  </>
);
const SLIDERS = <path d="M4 6h10M18 6h2M4 12h4M12 12h8M4 18h12M20 18h0M14 4v4M8 10v4M16 16v4" />;

/** Each section: its short name in the sub-navigation, and its full title. */
export const SECTION_INFO: Record<SettingsSection, { label: string; title?: string; icon: React.ReactNode; group: 'you' | 'workspace' }> = {
  profile: { label: 'Profile', icon: icons.user, group: 'you' },
  appearance: { label: 'Appearance', icon: icons.sun, group: 'you' },
  notifications: { label: 'Notifications', icon: BELL, group: 'you' },
  shortcuts: { label: 'Keyboard shortcuts', icon: icons.keyboard, group: 'you' },
  workspace: { label: 'Workspace', icon: icons.box, group: 'workspace' },
  holidays: { label: 'Holidays', title: 'Holidays and working days', icon: HOLIDAY, group: 'workspace' },
  connections: { label: 'Connections', icon: icons.share, group: 'workspace' },
  where: { label: 'Where it lives', title: 'Where this workspace lives', icon: icons.server, group: 'workspace' },
  access: { label: 'People & access', title: 'People and access', icon: icons.shield, group: 'workspace' },
  backups: { label: 'Backups & data', title: 'Backups and data', icon: DATA, group: 'workspace' },
  claude: { label: 'Claude', title: 'Connect Claude', icon: icons.spark, group: 'workspace' },
  advanced: { label: 'Advanced', icon: SLIDERS, group: 'workspace' },
};

const ORDER = Object.keys(SECTION_INFO) as SettingsSection[];

function SettingsNav({ section }: { section: SettingsSection }) {
  const ref = useRef<HTMLElement>(null);
  // Up and Down move between the sections, Home and End to either end.
  const onKey = (e: React.KeyboardEvent) => {
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(e.key)) return;
    const links = [...(ref.current?.querySelectorAll<HTMLAnchorElement>('a.settings-nav-item') ?? [])];
    const i = links.indexOf(document.activeElement as HTMLAnchorElement);
    if (i < 0) return;
    e.preventDefault();
    const n = e.key === 'Home' ? 0 : e.key === 'End' ? links.length - 1 : (i + (e.key === 'ArrowDown' ? 1 : links.length - 1)) % links.length;
    links[n].focus();
  };
  const group = (g: 'you' | 'workspace', title: string) => (
    <div className="settings-nav-group" role="group" aria-label={title}>
      <div className="settings-nav-title">{title}</div>
      {ORDER.filter((s) => SECTION_INFO[s].group === g).map((s) => (
        <a key={s} {...linkProps(settingsPath(s))} className="settings-nav-item" aria-current={s === section ? 'page' : undefined}>
          <Icon d={SECTION_INFO[s].icon} size={16} />
          <span>{SECTION_INFO[s].label}</span>
          {SECTION_INFO[s].title && <span className="sr"> ({SECTION_INFO[s].title})</span>}
        </a>
      ))}
    </div>
  );
  return (
    <nav className="settings-nav" aria-label="Settings" ref={ref} onKeyDown={onKey}>
      {group('you', 'You')}
      {group('workspace', 'Workspace')}
    </nav>
  );
}

export function SettingsPage({ section, open }: { section: SettingsSection; open?: string }) {
  const body = useRef<HTMLDivElement>(null);
  // A new section starts at its top.
  useEffect(() => {
    body.current?.scrollIntoView({ block: 'nearest' });
    window.scrollTo({ top: 0 });
  }, [section]);
  return (
    <div className="settings-layout">
      <SettingsNav section={section} />
      <div className="settings-body" ref={body} data-section={section}>
        {section === 'profile' && <ProfilePage />}
        {section === 'appearance' && <AppearanceSection />}
        {section === 'notifications' && <NotificationsSection />}
        {section === 'shortcuts' && <ShortcutsSection />}
        {section === 'workspace' && <WorkspaceSection />}
        {section === 'holidays' && <HolidaysSection />}
        {section === 'connections' && <ConnectionsSection open={open} />}
        {section === 'where' && <WhereItLives />}
        {section === 'access' && <AccessSection />}
        {section === 'backups' && <BackupsSection />}
        {section === 'claude' && <ConnectClaudePage />}
        {section === 'advanced' && <AdvancedSection />}
      </div>
    </div>
  );
}

function Header({ title, sub }: { title: string; sub?: React.ReactNode }) {
  return (
    <header className="page-header">
      <h1>{title}</h1>
      {sub && <p className="muted">{sub}</p>}
    </header>
  );
}

// --- You ---

const THEMES: { id: ThemeChoice; label: string; line: string }[] = [
  { id: 'system', label: 'Same as this computer', line: 'Follows your system: light by day, dark if your computer is dark.' },
  { id: 'light', label: 'Light', line: 'Warm paper and ink. Easiest to read in a bright room.' },
  { id: 'dark', label: 'Dark', line: 'Low glare for evenings and dim rooms.' },
];

function ThemePreview({ kind }: { kind: 'light' | 'dark' | 'system' }) {
  if (kind === 'system')
    return (
      <span className="theme-preview split" aria-hidden="true">
        <ThemePreview kind="light" />
        <ThemePreview kind="dark" />
      </span>
    );
  return (
    <span className={`theme-preview ${kind}`} aria-hidden="true">
      <span className="tp-side"><i /><i /><i /></span>
      <span className="tp-main">
        <span className="tp-bar" />
        <span className="tp-row"><b /><i /></span>
        <span className="tp-row"><b /><i /></span>
        <span className="tp-row"><b className="tp-accent" /><i /></span>
      </span>
    </span>
  );
}

function AppearanceSection() {
  const { notify } = useStore();
  const [theme, setChoice] = useState<ThemeChoice>(getTheme());
  const pick = (t: ThemeChoice) => {
    setChoice(t);
    setTheme(t);
    notify(`Theme set to ${t === 'system' ? 'system default' : t}`);
  };
  return (
    <div className="view">
      <Header title="Appearance" sub="How Teambrew looks in this window. The choice stays on this computer." />
      <section className="panel form" aria-labelledby="h-theme">
        <h2 id="h-theme">Theme</h2>
        <div role="radiogroup" aria-labelledby="h-theme" className="theme-choices">
          {THEMES.map((t) => (
            <button key={t.id} type="button" role="radio" aria-checked={theme === t.id}
              className={`theme-choice${theme === t.id ? ' on' : ''}`} onClick={() => pick(t.id)}>
              <ThemePreview kind={t.id} />
              <span className="theme-choice-label">{t.label}</span>
              <span className="theme-choice-line">{t.line}</span>
            </button>
          ))}
        </div>
        <p className="muted small">Shortcut: <kbd>Shift+T</kbd> switches between light and dark from anywhere.</p>
      </section>
      <TipsSetting />
    </div>
  );
}

function NotificationsSection() {
  return (
    <div className="view">
      <Header title="Notifications" sub="What Teambrew tells you about, and when. These are yours alone." />
      <section className="panel form" aria-labelledby="h-notif-app">
        <div className="section-head">
          <h2 id="h-notif-app">In the app</h2>
          <p className="muted small">Shown under the bell at the top of the window.</p>
        </div>
        <div className="switch-list"><EventNotificationSwitches /></div>
      </section>
      <section className="panel form" aria-labelledby="h-notif-remind">
        <div className="section-head">
          <h2 id="h-notif-remind">Reminders and the daily digest</h2>
          <p className="muted small">Sent once a day, at the hour shown below in your timezone.</p>
        </div>
        <div className="switch-list"><ReminderSwitches /></div>
      </section>
    </div>
  );
}

function ShortcutsSection() {
  const [q, setQ] = useState('');
  const needle = q.trim().toLowerCase();
  const groups = useMemo(
    () => SHORTCUT_GROUPS.map((g) => ({
      ...g,
      rows: g.rows.filter(([k, v]) => !needle || k.toLowerCase().includes(needle) || v.toLowerCase().includes(needle)),
    })).filter((g) => g.rows.length > 0),
    [needle],
  );
  return (
    <div className="view">
      <Header title="Keyboard shortcuts" sub={<>Press <kbd>?</kbd> anywhere to see these. Shortcuts don't fire while you type in a field.</>} />
      <label className="field shortcut-search">
        <span className="sr">Search shortcuts</span>
        <input type="search" placeholder="Search shortcuts, e.g. task or project" value={q} onChange={(e) => setQ(e.target.value)} />
      </label>
      {groups.length === 0 && <div className="empty-state"><p>No shortcut matches "{q}".</p></div>}
      {groups.map((g) => (
        <section key={g.title} className="panel shortcut-group" aria-labelledby={`h-keys-${g.id}`}>
          <h2 id={`h-keys-${g.id}`}>{g.title}</h2>
          <table className="shortcut-table">
            <tbody>
              {g.rows.map(([k, v]) => (
                <tr key={k}>
                  <td>{v}</td>
                  <th scope="row">{k.split(' then ').map((part, i) => (
                    <span key={i}>{i > 0 && <span className="muted small"> then </span>}{part.split(' / ').map((p, j) => (
                      <span key={j}>{j > 0 && <span className="muted"> / </span>}<kbd>{p}</kbd></span>
                    ))}</span>
                  ))}</th>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
      ))}
      <p className="muted small">Changing the keys isn't available yet.</p>
    </div>
  );
}

// --- Workspace ---

const DAY_NAMES = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];

/** The workspace's name and timezone, for owners and admins. */
function WorkspaceForm({ name: savedName, timezone: savedTz }: { name: string; timezone: string }) {
  const { notify } = useStore();
  const act = useAct();
  const [name, setName] = useState(savedName);
  const [tz, setTz] = useState(savedTz);
  const [saving, setSaving] = useState(false);
  const zones = useMemo(() => timeZones(savedTz), [savedTz]);
  const dirty = name.trim() !== savedName || tz !== savedTz;
  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim()) return;
    setSaving(true);
    const ok = await act(() => api.patch('/api/workspace', { name: name.trim(), timezone: tz }));
    setSaving(false);
    if (ok !== undefined) notify('Workspace updated');
  };
  return (
    <form onSubmit={save} aria-label="Workspace name and timezone">
      <div className="grid">
        <label className="field">
          <span>Workspace name</span>
          <input value={name} onChange={(e) => setName(e.target.value)} maxLength={80} required />
        </label>
        <label className="field">
          <span>Workspace timezone</span>
          <select value={tz} onChange={(e) => setTz(e.target.value)}>
            {zones.map((z) => (
              <option key={z} value={z}>{z}</option>
            ))}
          </select>
        </label>
      </div>
      <div className="row end">
        <button type="submit" className="btn primary" disabled={saving || !dirty || !name.trim()}>
          {saving ? 'Saving…' : 'Save workspace'}
        </button>
      </div>
    </form>
  );
}

function WorkspaceSection() {
  const { app, projects } = useStore();
  const ws = app?.workspace;
  const days = (ws?.working_days ?? '').split(',').filter(Boolean).map((d) => DAY_NAMES[Number(d) - 1]?.slice(0, 3)).join(', ');
  const canEdit = app?.me?.role === 'owner' || app?.me?.role === 'admin';
  return (
    <div className="view">
      <Header title="Workspace" sub="The basics everyone in this workspace shares." />
      <section className="panel form" aria-labelledby="h-ws-general">
        <h2 id="h-ws-general">General</h2>
        {canEdit && ws ? (
          <WorkspaceForm key={`${ws.name}|${ws.timezone}`} name={ws.name} timezone={ws.timezone} />
        ) : (
          <dl className="facts facts-roomy">
            <dt>Name</dt><dd><strong>{ws?.name}</strong></dd>
            <dt>Timezone</dt><dd className="mono">{ws?.timezone}</dd>
          </dl>
        )}
        <dl className="facts facts-roomy">
          <dt>Working days</dt><dd>{days || '—'} <a {...linkProps('/settings/holidays')} className="small">Change</a></dd>
          <dt>Projects</dt><dd>{projects.filter((p) => !p.deleted_at).length} open · <a {...linkProps('/deleted')} className="small">Deleted projects</a></dd>
          <dt>Kept on</dt><dd>{app?.kept_on} · <a {...linkProps('/settings/where')} className="small">Where it lives</a></dd>
        </dl>
        <p className="muted small">
          Plan dates follow the workspace timezone, so everyone sees the same day.
          {canEdit ? '' : ' Owners and admins can change the name and timezone.'}
        </p>
      </section>
      <div className="tile-grid">
        <a {...linkProps('/settings/holidays')} className="tile">
          <span className="tile-icon"><Icon d={HOLIDAY} size={18} /></span>
          <span className="tile-title">Holidays and working days</span>
          <span className="tile-line">Days the schedule skips.</span>
        </a>
        <a {...linkProps('/settings/connections')} className="tile">
          <span className="tile-icon"><Icon d={icons.share} size={18} /></span>
          <span className="tile-title">Connections</span>
          <span className="tile-line">Google, calendar feeds, sharing, Claude.</span>
        </a>
        <a {...linkProps('/settings/backups')} className="tile">
          <span className="tile-icon"><Icon d={DATA} size={18} /></span>
          <span className="tile-title">Backups and data</span>
          <span className="tile-line">Backups, Drive copies, export and import.</span>
        </a>
      </div>
    </div>
  );
}

function HolidaysSection() {
  return (
    <section className="view" aria-labelledby="h-holidays">
      <header className="page-header">
        <h1 id="h-holidays">Holidays and working days</h1>
        <p className="muted">Shifts and dependency pushes count working days only. The Timeline and Calendar shade the rest, and Workload leaves them out of capacity.</p>
      </header>
      <HolidaysPanel />
    </section>
  );
}

function SharingCard({ startOpen }: { startOpen: boolean }) {
  const { data: lan } = useFetch<LanStatus>('/api/lan/status');
  const { refresh } = useStore();
  const [open, setOpen] = useState(startOpen);
  const [form, setForm] = useState(false);
  const hosted = lan?.hosted === true || lan?.lan_box === true;
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (startOpen) ref.current?.scrollIntoView({ block: 'start' });
  }, [startOpen]);
  const desktopOnly = lan && !lan.desktop && !hosted;
  return (
    <div ref={ref}>
      <ConnectionCard id="sharing" title="Sharing on my network" icon={icons.share}
        purpose="This computer hosts the workspace for teammates on the same Wi-Fi or office network while Teambrew is open."
        state={!lan ? 'loading' : hosted ? 'on' : desktopOnly ? 'unavailable' : 'off'} stateLabel={hosted ? 'Sharing' : undefined}
        note={desktopOnly ? 'Sharing runs from the desktop app.' : undefined}
        primary={!lan || desktopOnly ? undefined : hosted
          ? <button type="button" className="btn" onClick={() => setOpen(!open)}>{open ? 'Close' : 'Manage'}</button>
          : <button type="button" className="btn" onClick={() => { setForm(true); setOpen(true); }}>Share on my network…</button>}
        open={open} onToggle={() => setOpen(!open)}>
        {hosted ? <SharingPage /> : form ? (
          <ShareOnNetworkForm onCancel={() => { setForm(false); setOpen(false); }} onDone={() => { setForm(false); refresh(); }} />
        ) : (
          <ul className="conn-points">
            <li>Teammates sign in with an email and password you set; you stay the owner.</li>
            <li>Your local file is kept as a backup archive first.</li>
            <li>When you close Teambrew, teammates can't reach the workspace until you open it again.</li>
          </ul>
        )}
      </ConnectionCard>
    </div>
  );
}

function TeamServerCard() {
  const { data: moves } = useFetch<MovesStatus>('/api/moves/status');
  const { data: teams } = useFetch<{ id: string; name: string; origin: string }[]>('/api/moves/teams');
  const [open, setOpen] = useState(false);
  const [joining, setJoining] = useState(false);
  const onServer = moves?.desktop === false;
  const moved = moves?.locked === true;
  const n = teams?.length ?? 0;
  const state = !moves ? 'loading' : onServer || n > 0 ? 'on' : moved ? 'attention' : 'off';
  return (
    <>
      <ConnectionCard id="team-server" title="Team server and sync" icon={icons.server}
        purpose="Move the workspace to a team server, or join teams there and keep an offline copy on this computer."
        state={state} stateLabel={onServer ? 'On a server' : moved ? 'Moved' : n > 0 ? `${n} team${n === 1 ? '' : 's'}` : undefined}
        account={onServer ? <>This workspace is on <strong>{location.host}</strong></> : n > 0 ? <>Joined: {teams!.map((t) => t.name).join(', ')}</> : undefined}
        primary={<a className="btn" {...linkProps('/settings/where')}>{onServer || moved ? 'Open' : 'Set up…'}</a>}
        menu={moves?.desktop ? [{ label: 'Join a team…', onSelect: () => setJoining(true) }] : []}
        open={open} onToggle={() => setOpen(!open)}>
        <ul className="conn-points">
          <li><strong>Move to a server:</strong> every project, person and change goes to a fresh server; this copy locks read-only.</li>
          <li><strong>Join a team:</strong> sign in to a team server or a teammate's computer; it opens in its own window.</li>
          <li><strong>Offline copies:</strong> keep a read-only or read-and-edit copy of a joined team for when the server is out of reach.</li>
        </ul>
      </ConnectionCard>
      {moves?.desktop && <JoinTeamDialog open={joining} onClose={() => setJoining(false)} />}
    </>
  );
}

function ClaudeCard() {
  const { data: tokens } = useFetch<{ tokens: { revoked_at?: string | null }[] }>('/api/ai/tokens');
  const { data: conns } = useFetch<{ connections: unknown[] }>('/api/ai/connections');
  const [open, setOpen] = useState(false);
  const live = (tokens?.tokens ?? []).filter((t) => !t.revoked_at).length;
  const c = conns?.connections.length ?? 0;
  const on = live > 0 || c > 0;
  return (
    <ConnectionCard id="claude" title="Connect Claude" icon={icons.spark}
      purpose="Let Claude read and plan in this workspace through Teambrew's MCP tools. Every change it makes is logged."
      state={!tokens ? 'loading' : on ? 'on' : 'off'}
      account={on ? <>{live} active token{live === 1 ? '' : 's'}{c ? `, ${c} connection${c === 1 ? '' : 's'}` : ''}</> : undefined}
      primary={<a className="btn" {...linkProps('/settings/claude')}>{on ? 'Manage' : 'Set up…'}</a>}
      open={open} onToggle={() => setOpen(!open)}>
      <ul className="conn-points">
        <li>Claude Desktop and Claude Code connect on this computer with one command or the desktop extension.</li>
        <li>Personal tokens are read-only or read-write, and you can revoke them at any time.</li>
      </ul>
    </ConnectionCard>
  );
}

function ConnectionsSection({ open }: { open?: string }) {
  return (
    <div className="view">
      <Header title="Connections" sub="Connect Teambrew to calendars, storage, teammates and Claude. Each one is optional and can be turned off here." />
      <div className="conn-list">
        <GoogleCalendarCard />
        <DriveCard />
        <CalendarFeedsCard />
        <SharingCard startOpen={open === 'sharing'} />
        <TeamServerCard />
        <ClaudeCard />
      </div>
    </div>
  );
}

function AccessSection() {
  const me = useMe();
  const { data: moves } = useFetch<MovesStatus>('/api/moves/status');
  if (me) return <AdminPage />;
  if (!moves) return <div className="view"><p className="muted">Loading…</p></div>;
  return (
    <div className="view">
      <Header title="People and access" sub="Who can open this workspace, and what they may change." />
      <section className="panel where-hero" aria-labelledby="h-access-now">
        <div className="where-hero-main">
          <span className="where-hero-icon" aria-hidden="true"><Icon d={icons.shield} size={24} /></span>
          <div className="grow">
            <h2 id="h-access-now" className="kicker">Right now</h2>
            <p className="where-place">Only this computer</p>
            <p className="muted small where-meaning">
              Nobody signs in here: whoever uses this computer is {moves.workspace_name ? `the owner of ${moves.workspace_name}` : 'the owner'}.
              People you add are names to assign tasks to, not accounts.
            </p>
          </div>
          <a className="btn" {...linkProps('/people')}>People</a>
        </div>
      </section>
      <div className="tile-grid">
        <a {...linkProps('/settings/sharing')} className="tile">
          <span className="tile-icon"><Icon d={icons.share} size={18} /></span>
          <span className="tile-title">Share on my network</span>
          <span className="tile-line">Teammates get their own sign-in, roles and invites.</span>
        </a>
        <a {...linkProps('/settings/where')} className="tile">
          <span className="tile-icon"><Icon d={icons.server} size={18} /></span>
          <span className="tile-title">Move to a team server</span>
          <span className="tile-line">Roles, invites, sessions and email for the whole team.</span>
        </a>
      </div>
    </div>
  );
}

function BackupsSection() {
  const { app } = useStore();
  return (
    <div className="view">
      <Header title="Backups and data" sub="Copies of the workspace, and moving projects in and out." />
      <section className="panel form" aria-labelledby="h-local-backups">
        <div className="section-head">
          <h2 id="h-local-backups">Backups on this computer</h2>
          <p className="muted small">Teambrew backs the workspace up once a day into its data folder, and keeps a copy before anything replaces it.</p>
        </div>
        <dl className="facts">
          <dt>Data folder</dt><dd className="mono">{app?.data_dir}</dd>
          <dt>Back up now</dt><dd><code>teambrew backup</code></dd>
          <dt>Check this install</dt><dd><code>teambrew doctor</code></dd>
        </dl>
      </section>
      <section className="panel form" aria-labelledby="h-drive-backups-sec">
        <div className="section-head">
          <h2 id="h-drive-backups-sec">Backups in Google Drive</h2>
          <p className="muted small">An encrypted copy of each daily backup in your Drive.</p>
        </div>
        <DriveBackupsBlock onConnect={() => navigate('/settings/connections')} />
      </section>
      <section className="panel form" aria-labelledby="h-exports">
        <div className="section-head">
          <h2 id="h-exports">Exports</h2>
          <p className="muted small">CSV and JSON exports of tasks and the whole workspace, and the Done report, are on the Reports page.</p>
        </div>
        <div className="row"><a className="btn" {...linkProps('/reports')}>Open Reports</a></div>
      </section>
      <ProjectsTransferPage />
    </div>
  );
}

function AdvancedSection() {
  const { app } = useStore();
  const admin = app?.me?.role === 'owner' || app?.me?.role === 'admin';
  return (
    <div className="view">
      <Header title="Advanced" sub="Details of this install, for support and troubleshooting." />
      <section className="panel form" aria-labelledby="h-install">
        <h2 id="h-install">This install</h2>
        <dl className="facts">
          <dt>Version</dt><dd className="mono">Teambrew {app?.version}, schema {app?.schema}</dd>
          <dt>Kept on</dt><dd>{app?.kept_on}</dd>
          <dt>Data folder</dt><dd className="mono">{app?.data_dir}</dd>
        </dl>
        {admin && <UpdateCheckNote />}
        <p className="muted small">To check this install, run <code>teambrew doctor</code>.</p>
      </section>
      <section className="panel form" aria-labelledby="h-records">
        <h2 id="h-records">Records</h2>
        <div className="row wrap">
          <a className="btn" {...linkProps('/audit')}>Audit log</a>
          <a className="btn" {...linkProps('/deleted')}>Deleted projects</a>
        </div>
      </section>
    </div>
  );
}
