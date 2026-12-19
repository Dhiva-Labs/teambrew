import { useEffect, useRef, useState } from 'react';
import { api } from '../api';
import type { PersonRow } from '../features/team/types';
import { linkProps } from '../router';
import { useAct, useFetch, useStore } from '../store';
import { getTheme, setTheme, type ThemeChoice } from '../theme';
import { Avatar, Icon, PageBack, icons } from './bits';

const AVATAR_COLOURS = ['#E8D9C4', '#CFE0D8', '#DCD3EC', '#F1D4C2', '#CBDDF0', '#FBE3CF', '#D7EBDD', '#E4E1F7'];

const ROLE_LABELS: Record<string, string> = {
  owner: 'Owner',
  admin: 'Admin',
  member: 'Member',
  guest: 'Guest',
};

export function ProfilePage() {
  const { app, notify } = useStore();
  const act = useAct();
  const { data: people } = useFetch<PersonRow[]>('/api/people');
  const me = app?.me;
  const fullMe = people?.find((p) => p.id === me?.id) ?? null;

  const [name, setName] = useState(me?.name ?? '');
  const [email, setEmail] = useState(fullMe?.email ?? '');
  const [colour, setColour] = useState(me?.colour ?? AVATAR_COLOURS[0]);
  const [saving, setSaving] = useState(false);
  const [theme, setThemeChoice] = useState<ThemeChoice>(getTheme());
  const seededEmail = useRef(false);

  useEffect(() => {
    if (fullMe && !seededEmail.current) {
      seededEmail.current = true;
      setName((cur) => (cur === (me?.name ?? '') ? fullMe.name : cur));
      setEmail((cur) => (cur === '' ? (fullMe.email ?? '') : cur));
      setColour((cur) => (cur === (me?.colour ?? AVATAR_COLOURS[0]) ? fullMe.colour : cur));
    }
  }, [fullMe, me]);

  if (!me) {
    return (
      <div className="view settings-view">
        <PageBack to="/settings" label="Back to Settings" />
        <header className="page-header">
          <h1>Profile</h1>
        </header>
        <p className="muted">No active profile found.</p>
      </div>
    );
  }

  const dirty =
    name.trim() !== (fullMe?.name ?? me.name) ||
    email.trim() !== (fullMe?.email ?? '') ||
    colour !== (fullMe?.colour ?? me.colour);

  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim()) return;
    setSaving(true);
    const ok = await act(() =>
      api.patch(`/api/people/${me.id}`, {
        name: name.trim(),
        email: email.trim() || null,
        colour,
      }),
    );
    setSaving(false);
    if (ok !== undefined) notify('Profile updated');
  };

  const pickTheme = (t: ThemeChoice) => {
    setThemeChoice(t);
    setTheme(t);
    notify(`Theme set to ${t === 'system' ? 'system default' : t}`);
  };

  const previewName = name.trim() || me.name;
  const isServer = app?.kept_on && !app.kept_on.toLowerCase().includes('this computer');

  return (
    <div className="view settings-view">
      <PageBack to="/settings" label="Back to Settings" />
      <header className="page-header">
        <h1>My Profile</h1>
        <p className="muted small">Manage how you appear across tasks, comments, and activity history.</p>
      </header>

      <section className="panel profile-hero" aria-label="Profile summary">
        <Avatar name={previewName} colour={colour} size={64} />
        <div className="profile-hero-info grow">
          <div className="profile-hero-name">
            <span>{previewName}</span>
            <span className="pill">{ROLE_LABELS[me.role] ?? me.role}</span>
          </div>
          <div className="profile-stats">
            <span>{email.trim() || 'No email added'}</span>
            <span>·</span>
            <span>{app?.workspace?.name}</span>
            {fullMe && (
              <>
                <span>·</span>
                <span>
                  {fullMe.open_tasks} open task{fullMe.open_tasks === 1 ? '' : 's'}
                </span>
              </>
            )}
          </div>
        </div>
        <a {...linkProps('/my-work')} className="btn small">
          View My Work
        </a>
      </section>

      <form className="panel form" onSubmit={save} aria-labelledby="h-profile-details">
        <h2 id="h-profile-details">Profile details</h2>
        <div className="grid">
          <label className="field">
            <span>Display name</span>
            <input
              value={name}
              onChange={(e) => setName(e.target.value)}
              maxLength={80}
              required
              autoComplete="name"
            />
          </label>
          <label className="field">
            <span>Email address</span>
            <input
              type="email"
              value={email}
              onChange={(e) => setEmail(e.target.value)}
              maxLength={254}
              placeholder="name@example.com"
              autoComplete="email"
            />
          </label>
        </div>

        <fieldset className="field colours">
          <legend>Avatar colour</legend>
          {AVATAR_COLOURS.map((c) => (
            <label key={c} className="colour-option" title={c}>
              <input type="radio" name="profile-colour" value={c} checked={colour === c} onChange={() => setColour(c)} />
              <Avatar name={previewName} colour={c} size={30} />
              <span className="sr">{c}</span>
            </label>
          ))}
        </fieldset>

        <div className="row end">
          {dirty && (
            <button
              type="button"
              className="btn"
              onClick={() => {
                setName(fullMe?.name ?? me.name);
                setEmail(fullMe?.email ?? '');
                setColour(fullMe?.colour ?? me.colour);
              }}
            >
              Reset
            </button>
          )}
          <button type="submit" className="btn primary" disabled={saving || !dirty || !name.trim()}>
            {saving ? 'Saving…' : 'Save changes'}
          </button>
        </div>
      </form>

      <section className="panel form" aria-labelledby="h-profile-appearance">
        <h2 id="h-profile-appearance">Appearance</h2>
        <div role="radiogroup" aria-labelledby="h-profile-appearance" className="seg">
          {(['system', 'light', 'dark'] as ThemeChoice[]).map((t) => (
            <button
              key={t}
              type="button"
              role="radio"
              aria-checked={theme === t}
              className={theme === t ? 'on' : ''}
              onClick={() => pickTheme(t)}
            >
              {t === 'system' ? 'Same as this computer' : t === 'light' ? 'Light' : 'Dark'}
            </button>
          ))}
        </div>
      </section>

      <section className="panel form" aria-labelledby="h-profile-links">
        <h2 id="h-profile-links">Account &amp; Workspace</h2>
        <div className="connect-grid">
          <a {...linkProps('/settings')} className="connect-card">
            <span className="connect-card-icon"><Icon d={icons.gear} size={18} /></span>
            <span className="connect-card-body">
              <span className="connect-card-title">Workspace settings</span>
              <span className="connect-card-desc">Notifications, holidays, and keyboard shortcuts</span>
            </span>
            <span className="connect-card-arrow"><Icon d={icons.chevronRight} size={15} /></span>
          </a>
          <a {...linkProps('/settings/calendar')} className="connect-card">
            <span className="connect-card-icon"><Icon d={icons.calendar} size={18} /></span>
            <span className="connect-card-body">
              <span className="connect-card-title">Calendar connection</span>
              <span className="connect-card-desc">Google Calendar sync and .ics exports</span>
            </span>
            <span className="connect-card-arrow"><Icon d={icons.chevronRight} size={15} /></span>
          </a>
          {isServer && (
            <a {...linkProps('/admin#account')} className="connect-card">
              <span className="connect-card-icon"><Icon d={icons.shield} size={18} /></span>
              <span className="connect-card-body">
                <span className="connect-card-title">Password, 2FA &amp; sessions</span>
                <span className="connect-card-desc">Manage sign-in security and offline devices</span>
              </span>
              <span className="connect-card-arrow"><Icon d={icons.chevronRight} size={15} /></span>
            </a>
          )}
        </div>
      </section>
    </div>
  );
}
