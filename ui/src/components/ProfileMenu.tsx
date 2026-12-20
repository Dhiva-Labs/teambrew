import { useEffect, useRef, useState } from 'react';
import { linkProps, navigate } from '../router';
import { useStore } from '../store';
import { signOut, useMe } from '../features/server';
import { HELP_ICON } from '../features/help';
import { getTheme, setTheme, type ThemeChoice } from '../theme';
import { Avatar, Icon, icons } from './bits';

const ROLE_LABELS: Record<string, string> = {
  owner: 'Owner',
  admin: 'Admin',
  member: 'Member',
  guest: 'Guest',
};

export function ProfileMenu({ onShortcuts }: { onShortcuts: () => void }) {
  const { app } = useStore();
  const [open, setOpen] = useState(false);
  const [theme, setThemeChoice] = useState<ThemeChoice>(getTheme());
  const wrapRef = useRef<HTMLDivElement>(null);
  const serverMe = useMe();

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false);
    };
    window.addEventListener('mousedown', onDown);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('mousedown', onDown);
      window.removeEventListener('keydown', onKey);
    };
  }, [open]);

  const me = app?.me;
  if (!me) return null;

  const pickTheme = (t: ThemeChoice) => {
    setThemeChoice(t);
    setTheme(t);
  };

  const go = (path: string) => {
    setOpen(false);
    navigate(path);
  };

  return (
    <div className="profile-wrap" ref={wrapRef}>
      <button
        type="button"
        className="profile-trigger"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`Profile menu for ${me.name}`}
        onClick={() => {
          setThemeChoice(getTheme());
          setOpen((v) => !v);
        }}
      >
        <Avatar name={me.name} colour={me.colour} size={28} />
        <span>{me.name}</span>
        <span className="chev"><Icon d={icons.chevronDown} size={14} /></span>
      </button>

      {open && (
        <div className="profile-menu" role="menu" aria-label="Account menu">
          <div className="profile-menu-head">
            <Avatar name={me.name} colour={me.colour} size={36} />
            <div className="grow" style={{ minWidth: 0 }}>
              <div className="profile-menu-name">{me.name}</div>
              <div className="profile-menu-sub">
                {ROLE_LABELS[me.role] ?? me.role} · {app?.workspace?.name}
              </div>
            </div>
          </div>

          <a {...linkProps('/settings/profile')} role="menuitem" className="profile-menu-item" onClick={(e) => { e.preventDefault(); go('/settings/profile'); }}>
            <Icon d={icons.user} size={15} />
            <span>Edit profile</span>
          </a>
          <a {...linkProps('/my-work')} role="menuitem" className="profile-menu-item" onClick={(e) => { e.preventDefault(); go('/my-work'); }}>
            <Icon d={icons.check} size={15} />
            <span>My Work</span>
          </a>
          <a {...linkProps('/settings')} role="menuitem" className="profile-menu-item" onClick={(e) => { e.preventDefault(); go('/settings'); }}>
            <Icon d={icons.gear} size={15} />
            <span>Settings</span>
          </a>

          <div className="profile-menu-sep" />

          <div className="profile-theme-row">
            <span>Theme</span>
            <div className="profile-theme-seg" role="radiogroup" aria-label="Theme">
              <button
                type="button"
                role="radio"
                aria-checked={theme === 'system'}
                title="Same as this computer"
                className={theme === 'system' ? 'on' : ''}
                onClick={() => pickTheme('system')}
              >
                <Icon d={icons.monitor} size={13} />
              </button>
              <button
                type="button"
                role="radio"
                aria-checked={theme === 'light'}
                title="Light"
                className={theme === 'light' ? 'on' : ''}
                onClick={() => pickTheme('light')}
              >
                <Icon d={icons.sun} size={13} />
              </button>
              <button
                type="button"
                role="radio"
                aria-checked={theme === 'dark'}
                title="Dark"
                className={theme === 'dark' ? 'on' : ''}
                onClick={() => pickTheme('dark')}
              >
                <Icon d={icons.moon} size={13} />
              </button>
            </div>
          </div>

          <div className="profile-menu-sep" />

          <button
            type="button"
            role="menuitem"
            className="profile-menu-item"
            onClick={() => {
              setOpen(false);
              onShortcuts();
            }}
          >
            <Icon d={icons.keyboard} size={15} />
            <span>Keyboard shortcuts</span>
            <kbd className="push">?</kbd>
          </button>
          <a {...linkProps('/help')} role="menuitem" className="profile-menu-item" onClick={(e) => { e.preventDefault(); go('/help'); }}>
            <Icon d={HELP_ICON} size={15} />
            <span>Help centre</span>
            <kbd className="push">F1</kbd>
          </a>
          {serverMe && (
            <>
              <div className="profile-menu-sep" />
              <button type="button" role="menuitem" className="profile-menu-item" onClick={() => { setOpen(false); void signOut(); }}>
                <Icon d={icons.back} size={15} />
                <span>Sign out</span>
              </button>
            </>
          )}
        </div>
      )}
    </div>
  );
}
