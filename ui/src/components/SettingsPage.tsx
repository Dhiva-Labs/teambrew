import { useState } from 'react';
import { ReminderSwitches, UpdateCheckNote } from '../features/release_ops';
import { HolidaysPanel } from '../features/schedule';
import { EventNotificationSwitches } from '../features/team';
import type { PersonRow } from '../features/team/types';
import { linkProps } from '../router';
import { useFetch, useStore } from '../store';
import { getTheme, setTheme, type ThemeChoice } from '../theme';
import { Avatar, Icon, icons } from './bits';
import { ShortcutList } from './Shortcuts';

const ROLE_LABELS: Record<string, string> = {
  owner: 'Owner',
  admin: 'Admin',
  member: 'Member',
  guest: 'Guest',
};

export function SettingsPage() {
  const { app, notify } = useStore();
  const { data: people } = useFetch<PersonRow[]>('/api/people');
  const [theme, setChoice] = useState<ThemeChoice>(getTheme());
  const pick = (t: ThemeChoice) => {
    setChoice(t);
    setTheme(t);
    notify(`Theme set to ${t === 'system' ? 'system default' : t}`);
  };
  const me = app?.me;
  const fullMe = people?.find((p) => p.id === me?.id);

  return (
    <div className="view settings-view">
      <header className="page-header">
        <h1>Settings</h1>
        <p className="muted small">Manage your profile, appearance, notifications, and workspace connections.</p>
      </header>

      {me && (
        <section className="panel profile-banner" aria-label="Your profile">
          <Avatar name={me.name} colour={me.colour} size={48} />
          <div className="profile-banner-meta grow">
            <div className="profile-banner-name">
              <span>{me.name}</span>
              <span className="pill">{ROLE_LABELS[me.role] ?? me.role}</span>
            </div>
            <span className="muted small">
              {fullMe?.email ?? 'No email added'} · {app?.workspace?.name}
            </span>
          </div>
          <a {...linkProps('/profile')} className="btn">
            Edit profile
          </a>
        </section>
      )}

      <section className="panel form" aria-labelledby="h-connect">
        <h2 id="h-connect">Connections</h2>
        <div className="connect-grid">
          <a {...linkProps('/settings/calendar')} className="connect-card">
            <span className="connect-card-icon"><Icon d={icons.calendar} size={18} /></span>
            <span className="connect-card-body">
              <span className="connect-card-title">Calendar feeds and Google Calendar</span>
              <span className="connect-card-desc">Sync tasks to Google Calendar, export .ics, or manage feeds</span>
            </span>
            <span className="connect-card-arrow"><Icon d={icons.chevronRight} size={15} /></span>
          </a>
          <a {...linkProps('/settings/sharing')} className="connect-card">
            <span className="connect-card-icon"><Icon d={icons.share} size={18} /></span>
            <span className="connect-card-body">
              <span className="connect-card-title">Sharing on my network</span>
              <span className="connect-card-desc">Host this workspace on your local network for teammates</span>
            </span>
            <span className="connect-card-arrow"><Icon d={icons.chevronRight} size={15} /></span>
          </a>
          <a {...linkProps('/settings/claude')} className="connect-card">
            <span className="connect-card-icon"><Icon d={icons.spark} size={18} /></span>
            <span className="connect-card-body">
              <span className="connect-card-title">Connect Claude</span>
              <span className="connect-card-desc">MCP setup, Claude Desktop extension, and personal tokens</span>
            </span>
            <span className="connect-card-arrow"><Icon d={icons.chevronRight} size={15} /></span>
          </a>
          <a {...linkProps('/settings/projects')} className="connect-card">
            <span className="connect-card-icon"><Icon d={icons.box} size={18} /></span>
            <span className="connect-card-body">
              <span className="connect-card-title">Export or import projects…</span>
              <span className="connect-card-desc">Move selected projects between workspaces as an undoable batch</span>
            </span>
            <span className="connect-card-arrow"><Icon d={icons.chevronRight} size={15} /></span>
          </a>
        </div>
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
        <div className="row">
          <a {...linkProps('/where')} className="btn">Change…</a>
          <a {...linkProps('/settings/projects')} className="btn">Export or import projects…</a>
        </div>
      </section>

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
