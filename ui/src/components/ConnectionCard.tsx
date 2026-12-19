// One connection in Settings -> Connections: icon, purpose, a status pill,
// the connected account, one primary action, the rest in a menu, and the
// details inline below. The details stay mounted while closed, so a Google
// consent in progress keeps polling.
import { useEffect, useId, useRef, useState } from 'react';
import { Icon, icons } from './bits';

export type ConnectionState = 'on' | 'off' | 'attention' | 'unavailable' | 'loading';

const STATE_LABEL: Record<ConnectionState, string> = {
  on: 'Connected',
  off: 'Off',
  attention: 'Needs attention',
  unavailable: 'Not available',
  loading: 'Checking…',
};

export type MenuItem = { label: string; onSelect: () => void; danger?: boolean; disabled?: boolean };

/** A small "More" menu: a button, then a list of menu items. */
export function MoreMenu({ label, items }: { label: string; items: MenuItem[] }) {
  const [open, setOpen] = useState(false);
  const wrap = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    list.current?.querySelector<HTMLButtonElement>('button:not(:disabled)')?.focus();
    const down = (e: MouseEvent) => {
      if (wrap.current && !wrap.current.contains(e.target as Node)) setOpen(false);
    };
    window.addEventListener('mousedown', down);
    return () => window.removeEventListener('mousedown', down);
  }, [open]);
  if (items.length === 0) return null;
  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === 'Escape') {
      e.stopPropagation();
      setOpen(false);
      wrap.current?.querySelector<HTMLButtonElement>('.more-trigger')?.focus();
      return;
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    e.preventDefault();
    const all = [...(list.current?.querySelectorAll<HTMLButtonElement>('button:not(:disabled)') ?? [])];
    const i = all.indexOf(document.activeElement as HTMLButtonElement);
    all[(i + (e.key === 'ArrowDown' ? 1 : all.length - 1)) % all.length]?.focus();
  };
  return (
    <div className="more-wrap" ref={wrap} onKeyDown={onKey}>
      <button type="button" className="btn icon-btn more-trigger" aria-haspopup="menu" aria-expanded={open}
        aria-label={label} title="More actions" onClick={() => setOpen((v) => !v)}>
        <svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="currentColor" className="icon">
          <circle cx="5" cy="12" r="1.7" /><circle cx="12" cy="12" r="1.7" /><circle cx="19" cy="12" r="1.7" />
        </svg>
      </button>
      {open && (
        <div className="more-menu" role="menu" aria-label={label} ref={list}>
          {items.map((it) => (
            <button key={it.label} type="button" role="menuitem" disabled={it.disabled}
              className={`more-item${it.danger ? ' danger' : ''}`}
              onClick={() => { setOpen(false); it.onSelect(); }}>
              {it.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

export function ConnectionCard({
  title, icon, purpose, state, stateLabel, account, note, primary, menu = [], open, onToggle, children, id,
}: {
  title: string;
  icon: React.ReactNode;
  purpose: string;
  state: ConnectionState;
  stateLabel?: string;
  account?: React.ReactNode;
  note?: React.ReactNode;
  primary?: React.ReactNode;
  menu?: MenuItem[];
  open: boolean;
  onToggle: () => void;
  children?: React.ReactNode;
  id?: string;
}) {
  const auto = useId();
  const h = `conn-${id ?? auto}`;
  const body = `${h}-body`;
  return (
    <section className={`conn-card${open ? ' open' : ''}`} aria-labelledby={h} id={id}>
      <div className="conn-head">
        <span className="conn-icon" aria-hidden="true"><Icon d={icon} size={20} /></span>
        <div className="conn-meta">
          <div className="conn-title-row">
            <h2 id={h}>{title}</h2>
            <span className={`conn-pill ${state}`}>{stateLabel ?? STATE_LABEL[state]}</span>
          </div>
          <p className="conn-purpose">{purpose}</p>
          {account && <p className="conn-account">{account}</p>}
          {note && <p className="conn-note">{note}</p>}
        </div>
        <div className="conn-actions">
          {primary}
          <MoreMenu label={`More actions for ${title}`} items={menu} />
          {children && (
            <button type="button" className="btn icon-btn conn-toggle" aria-expanded={open} aria-controls={body}
              aria-label={`${open ? 'Hide' : 'Show'} details for ${title}`} title={open ? 'Hide details' : 'Details'} onClick={onToggle}>
              <Icon d={icons.chevronDown} size={16} />
            </button>
          )}
        </div>
      </div>
      {children && (
        <div className="conn-body" id={body} hidden={!open}>
          {children}
        </div>
      )}
    </section>
  );
}
