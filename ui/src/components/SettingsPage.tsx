import { useState } from 'react';
import { ReminderSwitches, UpdateCheckNote } from '../features/release_ops';
import { HolidaysPanel } from '../features/schedule';
import { EventNotificationSwitches } from '../features/team';
import { linkProps } from '../router';
import { useStore } from '../store';
import { getTheme, setTheme, type ThemeChoice } from '../theme';
import { ShortcutList } from './Shortcuts';

export function SettingsPage() {
  const { app } = useStore();
  const [theme, setChoice] = useState<ThemeChoice>(getTheme());
  const pick = (t: ThemeChoice) => {
    setChoice(t);
    setTheme(t);
  };
  return (
    <div className="view settings-view">
      <header className="page-header"><h1>Settings</h1></header>
      <section className="panel form" aria-labelledby="h-theme">
        <h2 id="h-theme">Theme</h2>
        <div role="radiogroup" aria-labelledby="h-theme" className="seg">
          {(['system', 'light', 'dark'] as ThemeChoice[]).map((t) => (
            <button key={t} type="button" role="radio" aria-checked={theme === t} className={theme === t ? 'on' : ''} onClick={() => pick(t)}>
              {t === 'system' ? 'Same as this computer' : t === 'light' ? 'Light' : 'Dark'}
            </button>
          ))}
        </div>
      </section>
      <section className="panel form" aria-labelledby="h-notifications">
        <h2 id="h-notifications">Notifications</h2>
        <EventNotificationSwitches />
        <ReminderSwitches />
      </section>
      <section className="panel form" aria-labelledby="h-where">
        <h2 id="h-where">Where this workspace lives</h2>
        <dl className="facts">
          <dt>Kept on</dt><dd>{app?.kept_on}</dd>
          <dt>Workspace</dt><dd>{app?.workspace?.name}</dd>
          <dt>Timezone</dt><dd className="mono">{app?.workspace?.timezone}</dd>
          <dt>Data folder</dt><dd className="mono">{app?.data_dir}</dd>
          <dt>Version</dt><dd className="mono">Crewline {app?.version}, schema {app?.schema}</dd>
        </dl>
        {(app?.me?.role === 'owner' || app?.me?.role === 'admin') && <UpdateCheckNote />}
        <p className="muted small">
          Backups: run <code>crewline backup</code>. To check this install, run <code>crewline doctor</code>.
        </p>
        <p>
          <a {...linkProps('/where')}>Change…</a>
          {' · '}
          <a {...linkProps('/settings/projects')}>Export or import projects…</a>
        </p>
      </section>
      <section className="panel form" aria-labelledby="h-connect">
        <h2 id="h-connect">Connections & integrations</h2>
        <p className="muted small">Connect Crewline to calendars, teammates and tools. These stay optional.</p>
        <div className="connection-grid">
          <article className="connection-card">
            <div>
              <span className="connection-kicker">Calendar</span>
              <h3>Google Calendar</h3>
              <p className="muted small">Push tasks to a dedicated calendar or subscribe with a private feed.</p>
            </div>
            <a className="btn primary" {...linkProps('/settings/calendar')}>Connect calendar</a>
          </article>
          <article className="connection-card">
            <div>
              <span className="connection-kicker">Local team</span>
              <h3>Share on my network</h3>
              <p className="muted small">Host this workspace for teammates on the same Wi-Fi or office network.</p>
            </div>
            <a className="btn" {...linkProps('/settings/sharing')}>Set up sharing</a>
          </article>
          <article className="connection-card">
            <div>
              <span className="connection-kicker">Server & sync</span>
              <h3>Team server</h3>
              <p className="muted small">Move to a server or keep a synced offline copy with a team connection.</p>
            </div>
            <a className="btn" {...linkProps('/where')}>Set up or connect</a>
          </article>
          <article className="connection-card">
            <div>
              <span className="connection-kicker">AI assistant</span>
              <h3>Claude</h3>
              <p className="muted small">Let Claude read and update this workspace through Crewline’s MCP tools.</p>
            </div>
            <a className="btn" {...linkProps('/settings/claude')}>Connect Claude</a>
          </article>
        </div>
      </section>
      <section className="panel form" aria-labelledby="h-holidays">
        <h2 id="h-holidays">Holidays</h2>
        <HolidaysPanel />
      </section>
      <section className="panel form" aria-labelledby="h-keys">
        <h2 id="h-keys">Keyboard shortcuts</h2>
        <ShortcutList />
      </section>
    </div>
  );
}
