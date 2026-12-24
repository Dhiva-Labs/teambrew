import { PendingMatchesBanner } from '../features/merge-import';
import { MovedBanner, TeamsGroup, WhereItLives } from '../features/moves';
import { UpdateNotice } from '../features/release_ops';
import { ServerBanners, ServerNav } from '../features/server';
import { OfflineCopyBanner } from '../features/sync';
import { SyncHeader } from '../features/sync_s2';
import { NotificationsBell } from '../features/team';
import { useStore } from '../store';
import { linkProps, type Route } from '../router';
import { Avatar, Icon, Swatch, icons } from './bits';

/** Workspace-wide pages, above the projects. */
const WORKSPACE_LINKS: [Route['name'], string, string, React.ReactNode][] = [
  ['my-work', 'My Work', '/my-work', icons.check],
  ['portfolio', 'Portfolio', '/portfolio', icons.grid],
  ['workload', 'Workload', '/workload', icons.bars],
  ['reports', 'Reports', '/reports', icons.report],
  ['people', 'People', '/people', icons.people],
];

export function Shell({ route, children, onNewProject, onNewTask, onShortcuts }: {
  route: Route;
  children: React.ReactNode;
  onNewProject: () => void;
  onNewTask?: () => void;
  onShortcuts: () => void;
}) {
  const { app, projects, error, setError } = useStore();
  const currentKey = route.name === 'task' ? route.key.replace(/-\d+$/, '') : 'key' in route ? route.key : null;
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
        {app?.kept_on?.toLowerCase().includes('computer') && (
          <div className="sidebar-prompt">
            <strong>Keep working together</strong>
            <span>Share this workspace or connect it to a team server.</span>
            <a className="btn small" {...linkProps('/where')}>Share or sync…</a>
          </div>
        )}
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
          <a {...linkProps('/settings/calendar')} className="nav-item" aria-current={route.name === 'settings' ? 'page' : undefined}>
            <Icon d={icons.grid} />
            Integrations
          </a>
          <a {...linkProps('/settings')} className="nav-item" aria-current={route.name === 'settings' ? 'page' : undefined}>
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
          {route.name !== 'home' && (
            <button type="button" className="btn small" onClick={() => history.back()}>
              ← Back
            </button>
          )}
          <SyncHeader />
          <div className="push" />
          <NotificationsBell />
          {onNewTask && (
            <button type="button" className="btn primary" onClick={onNewTask}>
              New task
            </button>
          )}
          {app?.me && (
            <span className="me">
              <Avatar name={app.me.name} colour={app.me.colour} size={30} />
              {app.me.name}
            </span>
          )}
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
    </div>
  );
}
