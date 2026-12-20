import { useEffect, useMemo, useRef, useState } from 'react';
import { helpJumpItems } from '../features/help';
import { navigate } from '../router';
import { useStore } from '../store';
import { toggleTheme } from '../theme';
import { Icon, Swatch, icons } from './bits';

type CmdItem = {
  id: string;
  group: 'Projects' | 'Navigation' | 'Settings' | 'Actions' | 'Help';
  label: string;
  hint?: string;
  icon?: React.ReactNode;
  colour?: string;
  run: () => void;
};

export function CommandPalette({
  open,
  onClose,
  onNewProject,
  onShortcuts,
}: {
  open: boolean;
  onClose: () => void;
  onNewProject: () => void;
  onShortcuts: () => void;
}) {
  const { projects, notify } = useStore();
  const dialogRef = useRef<HTMLDialogElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);

  useEffect(() => {
    const d = dialogRef.current;
    if (!d) return;
    if (open && !d.open) {
      setQuery('');
      setActive(0);
      d.showModal();
      setTimeout(() => inputRef.current?.focus(), 0);
    } else if (!open && d.open) {
      d.close();
    }
  }, [open]);

  const items = useMemo<CmdItem[]>(() => {
    const go = (path: string) => () => {
      onClose();
      navigate(path);
    };
    const list: CmdItem[] = [
      ...projects
        .filter((p) => !p.deleted_at)
        .map((p) => ({
          id: `proj-${p.id}`,
          group: 'Projects' as const,
          label: `${p.key} · ${p.name}`,
          hint: `${p.open_tasks} open`,
          colour: p.colour,
          run: go(`/p/${p.key}`),
        })),
      { id: 'nav-my-work', group: 'Navigation', label: 'My Work', icon: icons.check, run: go('/my-work') },
      { id: 'nav-portfolio', group: 'Navigation', label: 'Portfolio', icon: icons.grid, run: go('/portfolio') },
      { id: 'nav-workload', group: 'Navigation', label: 'Workload', icon: icons.bars, run: go('/workload') },
      { id: 'nav-reports', group: 'Navigation', label: 'Reports', icon: icons.report, run: go('/reports') },
      { id: 'nav-people', group: 'Navigation', label: 'People', icon: icons.people, run: go('/people') },
      { id: 'nav-audit', group: 'Navigation', label: 'Audit log', icon: icons.log, run: go('/audit') },
      { id: 'set-profile', group: 'Settings', label: 'My Profile (edit name, email, colour)', icon: icons.user, run: go('/settings/profile') },
      { id: 'set-main', group: 'Settings', label: 'Settings', icon: icons.gear, run: go('/settings') },
      { id: 'set-theme', group: 'Settings', label: 'Appearance (light, dark or system theme)', icon: icons.sun, run: go('/settings/appearance') },
      { id: 'set-notif', group: 'Settings', label: 'Notifications and reminders', icon: icons.check, run: go('/settings/notifications') },
      { id: 'set-keys', group: 'Settings', label: 'Keyboard shortcuts', icon: icons.keyboard, run: go('/settings/shortcuts') },
      { id: 'set-hol', group: 'Settings', label: 'Holidays and working days', icon: icons.calendar, run: go('/settings/holidays') },
      { id: 'set-where', group: 'Settings', label: 'Where this workspace lives (server & sync)', icon: icons.server, run: go('/settings/where') },
      { id: 'set-cal', group: 'Settings', label: 'Connections: Google Calendar, Drive and calendar feeds', icon: icons.calendar, run: go('/settings/connections') },
      { id: 'set-share', group: 'Settings', label: 'Sharing on my network', icon: icons.share, run: go('/settings/sharing') },
      { id: 'set-claude', group: 'Settings', label: 'Connect Claude', icon: icons.spark, run: go('/settings/claude') },
      { id: 'set-proj', group: 'Settings', label: 'Backups, export & import projects', icon: icons.box, run: go('/settings/backups') },
      {
        id: 'act-new-proj',
        group: 'Actions',
        label: 'New project',
        icon: icons.plus,
        run: () => {
          onClose();
          onNewProject();
        },
      },
      {
        id: 'act-theme',
        group: 'Actions',
        label: 'Toggle light / dark theme',
        hint: 'Shift+T',
        icon: icons.moon,
        run: () => {
          toggleTheme();
          notify('Theme switched');
          onClose();
        },
      },
      {
        id: 'act-keys',
        group: 'Actions',
        label: 'Keyboard shortcuts',
        hint: '?',
        icon: icons.keyboard,
        run: () => {
          onClose();
          onShortcuts();
        },
      },
    ];
    const q = query.trim().toLowerCase();
    // Help articles join the list once something is typed; before, only the Help centre.
    const help: CmdItem[] = helpJumpItems().filter((h) => q || h.id === 'help-home')
      .map((h) => ({ id: h.id, group: 'Help', label: h.label, icon: icons.search, run: go(h.path) }));
    if (!q) return [...list, ...help];
    return [...list, ...help].filter((it) => it.label.toLowerCase().includes(q) || it.group.toLowerCase().includes(q));
  }, [projects, query, onClose, onNewProject, onShortcuts, notify]);

  useEffect(() => {
    setActive(0);
  }, [query]);

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      setActive((i) => (items.length ? (i + 1) % items.length : 0));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setActive((i) => (items.length ? (i - 1 + items.length) % items.length : 0));
    } else if (e.key === 'Enter' && items[active]) {
      e.preventDefault();
      items[active].run();
    }
  };

  let lastGroup = '';

  return (
    <dialog
      ref={dialogRef}
      className="dialog cmd-dialog"
      aria-label="Quick jump"
      onClose={onClose}
      onClick={(e) => {
        if (e.target === dialogRef.current) onClose();
      }}
    >
      <div className="cmd-input-row">
        <Icon d={icons.search} size={16} />
        <input
          ref={inputRef}
          className="cmd-input"
          placeholder="Jump to a project, page, profile, or action…"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={onKeyDown}
          aria-label="Search commands"
        />
        <kbd>Esc</kbd>
      </div>
      <div className="cmd-list" role="listbox" aria-label="Results">
        {items.length === 0 && <p className="muted small pad">No matches for “{query}”.</p>}
        {items.map((it, idx) => {
          const showGroup = it.group !== lastGroup;
          lastGroup = it.group;
          return (
            <div key={it.id}>
              {showGroup && <div className="cmd-group-label">{it.group}</div>}
              <button
                type="button"
                role="option"
                aria-selected={idx === active}
                className="cmd-item"
                onMouseEnter={() => setActive(idx)}
                onClick={it.run}
              >
                {it.colour ? <Swatch colour={it.colour} /> : it.icon ? <Icon d={it.icon} size={15} /> : null}
                <span>{it.label}</span>
                {it.hint && <span className="cmd-hint">{it.hint}</span>}
              </button>
            </div>
          );
        })}
      </div>
      <div className="cmd-foot">
        <span><kbd>↑</kbd> <kbd>↓</kbd> navigate</span>
        <span><kbd>Enter</kbd> open</span>
        <span><kbd>Esc</kbd> close</span>
      </div>
    </dialog>
  );
}
