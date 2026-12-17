import type { Status } from '../api';

export function initials(name: string): string {
  const parts = name.trim().split(/\s+/);
  return ((parts[0]?.[0] ?? '') + (parts.length > 1 ? parts[parts.length - 1][0] : '')).toUpperCase();
}

export function Avatar({ name, colour, size = 26 }: { name: string; colour: string; size?: number }) {
  return (
    <span className="avatar" aria-hidden="true" style={{ width: size, height: size, background: colour }}>
      {initials(name)}
    </span>
  );
}

export function Swatch({ colour, size = 12 }: { colour: string; size?: number }) {
  return <span className="swatch" aria-hidden="true" style={{ background: colour, width: size, height: size }} />;
}

const CHECK = <path d="M5 12l5 5L19 7" />;

export function Icon({ d, size = 16 }: { d: React.ReactNode; size?: number }) {
  return (
    <svg aria-hidden="true" width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" className="icon">
      {d}
    </svg>
  );
}

export const icons = {
  plus: <path d="M12 5v14M5 12h14" />,
  gear: (
    <>
      <circle cx="12" cy="12" r="3" />
      <path d="M12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M4.9 19.1L7 17M17 7l2.1-2.1" />
    </>
  ),
  keyboard: (
    <>
      <rect x="2" y="6" width="20" height="12" rx="2" />
      <path d="M6 10h.01M10 10h.01M14 10h.01M18 10h.01M7 14h10" />
    </>
  ),
  trash: <path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13" />,
  window: (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M3 9h18" />
    </>
  ),
  back: <path d="M15 6l-6 6 6 6" />,
  undo: <path d="M9 14L4 9l5-5M4 9h10a6 6 0 0 1 0 12h-3" />,
  check: <path d="M4 12l5 5L20 6" />,
  grid: (
    <>
      <rect x="3" y="3" width="7" height="7" rx="1" />
      <rect x="14" y="3" width="7" height="7" rx="1" />
      <rect x="3" y="14" width="7" height="7" rx="1" />
      <rect x="14" y="14" width="7" height="7" rx="1" />
    </>
  ),
  bars: <path d="M4 20V10M10 20V4M16 20v-7M22 20H2" />,
  report: <path d="M6 3h9l4 4v14H6zM14 3v5h5M9 13h7M9 17h5" />,
  people: (
    <>
      <circle cx="9" cy="8" r="3.5" />
      <path d="M2.5 20c.8-3.5 3.4-5.5 6.5-5.5s5.7 2 6.5 5.5M16 4.5a3.5 3.5 0 0 1 0 7M18.5 14.8c1.6.9 2.6 2.6 3 5.2" />
    </>
  ),
  log: <path d="M5 4h14M5 9h14M5 14h9M5 19h6" />,
};

export function StatusChip({ status, statuses }: { status: string; statuses: Status[] }) {
  const s = statuses.find((x) => x.id === status);
  const name = s?.name ?? status;
  const cat = s?.category ?? 'todo';
  if (cat === 'done')
    return (
      <span className="chip chip-done">
        <Icon d={CHECK} size={12} />
        {name}
      </span>
    );
  if (cat === 'active')
    return (
      <span className="chip chip-active">
        <svg aria-hidden="true" width="12" height="12" viewBox="0 0 24 24">
          <circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" strokeWidth="2.2" />
          <path d="M12 4a8 8 0 0 1 0 16z" fill="currentColor" />
        </svg>
        {name}
      </span>
    );
  return (
    <span className="chip chip-todo">
      <svg aria-hidden="true" width="12" height="12" viewBox="0 0 24 24">
        <circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" strokeWidth="2.2" />
      </svg>
      {name}
    </span>
  );
}

export function LabelChip({ name, colour }: { name: string; colour: string }) {
  return (
    <span className="label-chip" style={{ background: colour }}>
      {name}
    </span>
  );
}

export const SR = ({ children }: { children: React.ReactNode }) => <span className="sr">{children}</span>;
