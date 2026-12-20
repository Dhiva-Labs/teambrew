// The bell in the top bar: unread count, the list, mark read, and each
// kind on or off for you (plan, section 8).
import { useEffect, useRef, useState } from 'react';
import { api } from '../../api';
import { Icon } from '../../components/bits';
import { clock, dayHeading, localDay, shortDate } from '../../format';
import { navigate } from '../../router';
import { useAct, useFetch, useStore } from '../../store';
import type { Notification, NotificationSetting } from './types';

const BELL = <path d="M6 16V11a6 6 0 0 1 12 0v5l2 2H4zM10 20a2 2 0 0 0 4 0" />;

export function notificationText(n: Notification): string {
  const who = n.actor_name ?? 'Someone';
  const task = n.task_key ? `${n.task_key} ${n.task_title ?? ''}`.trim() : 'a task';
  switch (n.kind) {
    case 'assigned':
      return `${who} assigned you ${task}`;
    case 'mentioned':
      return `${who} mentioned you on ${task}`;
    case 'comment':
      return `${who} commented on ${task}`;
    case 'dates_moved':
      return `${who} moved the dates of ${task}`;
    case 'due_tomorrow':
      return `${task} is due tomorrow${n.due ? ` (${shortDate(n.due)})` : ''}`;
    case 'overdue':
      return `${task} is overdue${n.due ? `: it was due ${shortDate(n.due)}` : ''}`;
    case 'nudged':
      return `${who} nudged you about ${task}`;
    case 'review_requested':
      return `${who} asks you to review ${task}`;
    case 'reviewed':
      return `${who} reviewed ${task}`;
    case 'request':
      return `${who} asks you to approve a change to ${task}`;
    case 'request_decided':
      return `${who} decided your request about ${task}`;
    case 'blocked':
      return `${who} flagged ${task} as blocked`;
    case 'team_overdue':
      return `${task} in a project you lead is overdue${n.due ? ` (due ${shortDate(n.due)})` : ''}`;
    default:
      return task;
  }
}

function Settings({ exclude = [] }: { exclude?: string[] }) {
  const { data } = useFetch<NotificationSetting[]>('/api/notifications/settings');
  const act = useAct();
  // Shown at once; the server's answer replaces it on the next fetch.
  const [local, setLocal] = useState<Record<string, boolean>>({});
  const rows = (data ?? []).filter((s) => !exclude.includes(s.kind));
  return (
    <fieldset className="notif-settings">
      <legend>Notify me when</legend>
      {rows.map((s) => (
        <label key={s.kind} className="check">
          <input type="checkbox" checked={local[s.kind] ?? s.enabled}
            onChange={(e) => {
              const on = e.target.checked;
              setLocal((l) => ({ ...l, [s.kind]: on }));
              act(() => api.post(`/api/notifications/settings`, { kind: s.kind, enabled: on }));
            }} />
          {s.label}
        </label>
      ))}
    </fieldset>
  );
}

/** The in-app event notification switches (without the reminder kinds shown by
 * ReminderSwitches in Settings). */
export function EventNotificationSwitches() {
  return <Settings exclude={['due_tomorrow', 'overdue']} />;
}

export function NotificationsBell() {
  const { app } = useStore();
  const [open, setOpen] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const { data: count } = useFetch<{ unread: number }>(app?.me ? '/api/notifications/count' : null);
  const { data: list } = useFetch<Notification[]>(open ? '/api/notifications?limit=50' : null);
  const act = useAct();
  const wrap = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const unread = count?.unread ?? 0;

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => {
      if (wrap.current && !wrap.current.contains(e.target as Node)) setOpen(false);
    };
    const esc = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setOpen(false);
        button.current?.focus();
      }
    };
    document.addEventListener('mousedown', close);
    document.addEventListener('keydown', esc);
    return () => {
      document.removeEventListener('mousedown', close);
      document.removeEventListener('keydown', esc);
    };
  }, [open]);

  const go = async (n: Notification) => {
    if (!n.read_at) await act(() => api.post('/api/notifications/read', { ids: [n.id] }));
    setOpen(false);
    if (n.kind === 'request') navigate('/my-team');
    else if (n.task_key) navigate(`/t/${n.task_key}`);
  };

  return (
    <div className="bell-wrap" ref={wrap}>
      <button ref={button} type="button" className="bell" aria-expanded={open} aria-controls="notif-panel"
        aria-label={unread ? `Notifications, ${unread} unread` : 'Notifications'} onClick={() => setOpen((o) => !o)}>
        <Icon d={BELL} size={18} />
        {unread > 0 && <span className="bell-count" aria-hidden="true">{unread > 99 ? '99+' : unread}</span>}
      </button>
      {open && (
        <div id="notif-panel" className="notif-panel panel" role="region" aria-label="Notifications">
          <div className="notif-head">
            <h2>Notifications</h2>
            <button type="button" className="link-btn push" disabled={!unread}
              onClick={() => act(() => api.post('/api/notifications/read', { all: true }))}>
              Mark all read
            </button>
          </div>
          {list && list.length === 0 && (
            <p className="muted small pad">
              Nothing yet. You'll hear here when someone assigns you a task, mentions you, comments on a task you watch or
              moves your dates, and when your tasks are due.
            </p>
          )}
          <ul className="notif-list">
            {(list ?? []).map((n) => (
              <li key={n.id} className={n.read_at ? 'read' : 'unread'}>
                <button type="button" className="notif-item" onClick={() => go(n)}>
                  {!n.read_at && <span className="unread-dot" aria-hidden="true" />}
                  <span className="grow">
                    <span className="notif-text">{notificationText(n)}</span>
                    <span className="muted small">
                      {(() => {
                        const h = dayHeading(localDay(n.created_at));
                        return `${h.rel || h.date} ${clock(n.created_at)}`;
                      })()}
                      {!n.read_at && <span className="sr"> (unread)</span>}
                    </span>
                  </span>
                </button>
              </li>
            ))}
          </ul>
          <div className="notif-foot">
            <button type="button" className="link-btn" aria-expanded={showSettings} onClick={() => setShowSettings((s) => !s)}>
              {showSettings ? 'Hide notification settings' : 'Choose which notifications you get'}
            </button>
            {showSettings && <Settings />}
          </div>
        </div>
      )}
    </div>
  );
}
