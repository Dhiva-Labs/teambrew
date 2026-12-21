import { useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../api';
import type { PersonRow } from '../features/team/types';
import { timeZones } from '../format';
import { linkProps } from '../router';
import { useAct, useFetch, useStore } from '../store';
import { signOut, useMe } from '../features/server';
import { Avatar } from './bits';
import { CanSee } from '../features/team/visibility';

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

  const previewName = name.trim() || me.name;

  return (
    <div className="view settings-view">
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
          {fullMe?.can_see && <div className="small"><CanSee person={fullMe} /></div>}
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

      <MyTimezone key={fullMe?.timezone ?? ''} saved={fullMe?.timezone ?? null} loaded={!!fullMe} />

      <SignInBlock />
    </div>
  );
}

/** On a team server: password, two-step sign-in, sessions and Sign out. */
/** Time and dates: the person's own timezone (PUT /api/me/timezone). */
function MyTimezone({ saved, loaded }: { saved: string | null; loaded: boolean }) {
  const { app, notify } = useStore();
  const act = useAct();
  const [tz, setTz] = useState(saved ?? '');
  const [saving, setSaving] = useState(false);
  const zones = useMemo(() => timeZones(saved), [saved]);
  const here = Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  const wsTz = app?.workspace?.timezone ?? 'UTC';
  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    setSaving(true);
    const ok = await act(() => api.put('/api/me/timezone', { timezone: tz || null }));
    setSaving(false);
    if (ok !== undefined) notify('Timezone updated');
  };
  return (
    <form className="panel form" onSubmit={save} aria-labelledby="h-profile-time">
      <h2 id="h-profile-time">Time and dates</h2>
      <label className="field">
        <span>Your timezone</span>
        <select value={tz} onChange={(e) => setTz(e.target.value)} disabled={!loaded}>
          <option value="">Same as the workspace ({wsTz})</option>
          {zones.map((z) => (
            <option key={z} value={z}>{z}</option>
          ))}
        </select>
      </label>
      <dl className="facts">
        <dt>Workspace timezone</dt><dd className="mono">{wsTz}</dd>
        <dt>This computer</dt><dd className="mono">{here}</dd>
      </dl>
      <p className="muted small">
        Dates in plans follow the workspace timezone, so everyone sees the same day. Reminders arrive at their hour
        in your timezone; see <a {...linkProps('/settings/notifications')}>Notifications</a>.
      </p>
      <div className="row end">
        {here !== tz && (
          <button type="button" className="btn" onClick={() => setTz(here)}>
            Use this computer's
          </button>
        )}
        <button type="submit" className="btn primary" disabled={saving || !loaded || tz === (saved ?? '')}>
          {saving ? 'Saving…' : 'Save timezone'}
        </button>
      </div>
    </form>
  );
}

function SignInBlock() {
  const me = useMe();
  if (!me) return null;
  return (
    <section className="panel form" aria-labelledby="h-profile-signin">
      <h2 id="h-profile-signin">Sign-in and security</h2>
      <p className="muted small">You are signed in to this team server. Change your password, two-step sign-in and devices under Account.</p>
      <div className="row wrap">
        <a {...linkProps('/admin#account')} className="btn">Password, 2FA and sessions</a>
        <SignOutButton />
      </div>
    </section>
  );
}

export function SignOutButton({ className = 'btn' }: { className?: string }) {
  return (
    <button type="button" className={className} onClick={() => void signOut()}>Sign out</button>
  );
}
