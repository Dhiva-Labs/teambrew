import { PendingMatchesBanner } from '../features/merge-import';
import { MovedBanner, TeamsGroup, WhereItLives } from '../features/moves';
import { UpdateNotice } from '../features/release_ops';
import { ServerBanners, ServerNav } from '../features/server';
import { OfflineCopyBanner } from '../features/sync';
import { SyncHeader } from '../features/sync_s2';
import { NotificationsBell } from '../features/team';
import { useStore } from '../store';
import { linkProps, type Route } from '../router';
import { Icon, Swatch, icons } from './bits';
import { ProfileMenu } from './ProfileMenu';

/** Workspace-wide pages, above the projects. */
const WORKSPACE_LINKS: [Route['name'], string, string, React.ReactNode][] = [
  ['my-work', 'My Work', '/my-work', icons.check],
  ['portfolio', 'Portfolio', '/portfolio', icons.grid],
  ['workload', 'Workload', '/workload', icons.bars],
  ['reports', 'Reports', '/reports', icons.report],
  ['people', 'People', '/people', icons.people],
];

type Crumb = { label: string; to?: string };

function routeCrumbs(route: Route, projects: { key: string; name: string }[]): Crumb[] {
  if (route.name === 'profile') return [{ label: 'Settings', to: '/settings' }, { label: 'My Profile' }];
  if (route.name === 'settings') return [{ label: 'Settings' }];
  if (route.name === 'settings-calendar') return [{ label: 'Settings', to: '/settings' }, { label: 'Calendar' }];
  if (route.name === 'settings-claude') return [{ label: 'Settings', to: '/settings' }, { label: 'Connect Claude' }];
  if (route.name === 'settings-projects') return [{ label: 'Settings', to: '/settings' }, { label: 'Export & import projects' }];
  if (route.name === 'settings-sharing') return [{ label: 'Settings', to: '/settings' }, { label: 'Sharing on my network' }];
  if (route.name === 'where') return [{ label: 'Settings', to: '/settings' }, { label: 'Where this workspace lives' }];
  if (route.name === 'my-work') return [{ label: 'My Work' }];
  if (route.name === 'portfolio') return [{ label: 'Portfolio' }];
  if (route.name === 'workload') return [{ label: 'Workload' }];
  if (route.name === 'reports') return [{ label: 'Reports' }];
  if (route.name === 'people') return [{ label: 'People' }];
  if (route.name === 'audit') return [{ label: 'Audit' }];
  if (route.name === 'deleted') return [{ label: 'Deleted projects' }];
  if (route.name === 'admin') return [{ label: 'Admin' }];
  if (route.name === 'review') return [{ label: 'Changes to review' }];
  if (route.name === 'task') {
    const pKey = route.key.replace(/-\d+$/, '');
    const proj = projects.find((p) => p.key === pKey);
    return [{ label: proj ? proj.name : pKey, to: `/p/${pKey}` }, { label: route.key }];
  }
  if ('key' in route) {
    const proj = projects.find((p) => p.key === route.key);
    const tabName: Record<string, string> = {
      list: 'List',
      board: 'Board',
      timeline: 'Timeline',
      calendar: 'Calendar',
      activity: 'Activity',
      'project-settings': 'Settings',
    };
    return [{ label: proj ? proj.name : route.key, to: `/p/${route.key}` }, { label: tabName[route.name] ?? route.name }];
  }
  return [];
}

export function Shell({ route, children, onNewProject, onNewTask, onShortcuts, onCommand }: {
  route: Route;
  children: React.ReactNode;
  onNewProject: () => void;
  onNewTask?: () => void;
  onShortcuts: () => void;
  onCommand: () => void;
}) {
  const { app, projects, error, setError, toast } = useStore();
  const currentKey = route.name === 'task' ? route.key.replace(/-\d+$/, '') : 'key' in route ? route.key : null;
  const crumbs = routeCrumbs(route, projects);
  const settingsActive =
    route.name === 'settings' ||
    route.name === 'settings-calendar' ||
    route.name === 'settings-claude' ||
    route.name === 'settings-projects' ||
    route.name === 'settings-sharing' ||
    route.name === 'where' ||
    route.name === 'profile';
  return (
    <div className="shell">
      <nav aria-label="Workspace" className="sidebar">
        <div className="ws">
          <div className="ws-name">{app?.workspace?.name}</div>
          <div className="kept-on">
            <WhereItLives variant="summary" />
          </div>
        </div>
        <div className="group">
          {WORKSPACE_LINKS.map(([name, label, href, icon]) => (
            <a key={name} {...linkProps(href)} className="nav-item" aria-current={route.name === name ? 'page' : undefined}>
              <Icon d={icon} />
              {label}
            </a>
          ))}
        </div>
        <div className="group">
          <div className="group-title">Projects</div>
          {projects.map((p) => (
            <a key={p.id} {...linkProps(`/p/${p.key}`)} className="nav-item" aria-current={currentKey === p.key ? 'page' : undefined}>
              <Swatch colour={p.colour} />
              <span className="mono key">{p.key}</span>
              <span className="grow">{p.name}</span>
            </a>
          ))}
          {projects.length === 0 && <p className="muted small pad">No projects yet.</p>}
          <button type="button" className="nav-item nav-button" onClick={onNewProject}>
            <Icon d={icons.plus} />
            New project
          </button>
        </div>
        <TeamsGroup />
        <div className="group bottom">
          <a {...linkProps('/audit')} className="nav-item" aria-current={route.name === 'audit' ? 'page' : undefined}>
            <Icon d={icons.log} />
            Audit
          </a>
          <a {...linkProps('/deleted')} className="nav-item" aria-current={route.name === 'deleted' ? 'page' : undefined}>
            <Icon d={icons.trash} />
            Deleted projects
          </a>
          <ServerNav route={route} />
          <a {...linkProps('/settings')} className="nav-item" aria-current={settingsActive ? 'page' : undefined}>
            <Icon d={icons.gear} />
            Settings
          </a>
          <button type="button" className="nav-item nav-button" onClick={onShortcuts}>
            <Icon d={icons.keyboard} />
            Keyboard shortcuts
            <kbd className="push">?</kbd>
          </button>
        </div>
      </nav>
      <main className="main">
        <div className="topbar">
          <div className="nav-history" role="group" aria-label="History navigation">
            <button type="button" className="hist-btn" title="Back" aria-label="Go back" onClick={() => history.back()}>
              <Icon d={icons.back} size={15} />
            </button>
            <button type="button" className="hist-btn" title="Forward" aria-label="Go forward" onClick={() => history.forward()}>
              <Icon d={icons.forward} size={15} />
            </button>
          </div>
          {crumbs.length > 0 && (
            <nav className="topbar-crumbs" aria-label="Location">
              {crumbs.map((c, i) => (
                <span key={`${c.label}-${i}`} style={{ display: 'inline-flex', alignItems: 'center', gap: 6, minWidth: 0 }}>
                  {i > 0 && <span className="crumb-sep" aria-hidden="true">/</span>}
                  {c.to && i < crumbs.length - 1 ? (
                    <a {...linkProps(c.to)}>{c.label}</a>
                  ) : (
                    <span className="crumb-current">{c.label}</span>
                  )}
                </span>
              ))}
            </nav>
          )}
          <SyncHeader />
          <div className="push" />
          <button type="button" className="cmd-trigger" onClick={onCommand} aria-label="Quick jump">
            <Icon d={icons.search} size={14} />
            <span>Jump to…</span>
            <kbd>Ctrl K</kbd>
          </button>
          <NotificationsBell />
          {onNewTask && (
            <button type="button" className="btn primary" onClick={onNewTask}>
              New task
            </button>
          )}
          <ProfileMenu onShortcuts={onShortcuts} />
        </div>
        <UpdateNotice />
        <OfflineCopyBanner />
        <MovedBanner />
        <PendingMatchesBanner />
        {app?.storage_warning && <div className="banner warn" role="status">{app.storage_warning}</div>}
        <ServerBanners />
        {error && (
          <div className="banner error" role="alert">
            <span className="grow">{error}</span>
            <button type="button" className="btn small" onClick={() => setError(null)}>
              Dismiss
            </button>
          </div>
        )}
        <div className="content">{children}</div>
        <footer className="statusbar">
          <span className="kept">
            <span className="dot" aria-hidden="true" />
            Kept on: {app?.kept_on}
          </span>
          <span>Every change is in the activity log</span>
          <span className="push mono">Crewline {app?.version} (pre-release)</span>
        </footer>
      </main>
      {toast && (
        <div className="toast-rack" role="status" aria-live="polite">
          <div className="toast">
            <span className="toast-dot" aria-hidden="true" />
            <span>{toast}</span>
          </div>
        </div>
      )}
    </div>
  );
}
