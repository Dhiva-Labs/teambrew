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
        <h2 id="h-connect">Connections</h2>
        <ul className="link-list">
          <li><a {...linkProps('/settings/sharing')}>Sharing on my network</a></li>
          <li><a {...linkProps('/settings/calendar')}>Calendar feeds and Google Calendar</a></li>
          <li><a {...linkProps('/settings/calendar')}>Google Drive</a></li>
          <li><a {...linkProps('/settings/claude')}>Connect Claude</a></li>
        </ul>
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
