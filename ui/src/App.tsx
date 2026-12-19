import { useEffect, useRef, useState } from 'react';
import { ActivityView } from './components/ActivityView';
import { CommandPalette } from './components/CommandPalette';
import { DeletedProjects } from './components/DeletedProjects';
import { ListView } from './components/ListView';
import { NewProjectDialog } from './components/NewProject';
import { ProfilePage } from './components/ProfilePage';
import { ProjectHeader } from './components/ProjectHeader';
import { ProjectSettings } from './components/ProjectSettings';
import { Recovery } from './components/Recovery';
import { ReportsPage } from './components/ReportsPage';
import { SettingsPage } from './components/SettingsPage';
import { Shell } from './components/Shell';
import { ShortcutsDialog } from './components/Shortcuts';
import { TaskPage } from './components/TaskPage';
import { ConnectClaudePage } from './features/ai';
import { CalendarSettingsPage } from './features/calendar';
import { SharingPage } from './features/lan';
import { ProjectsTransferPage } from './features/merge-import';
import { FirstLaunch, WhereItLives } from './features/moves';
import { CalendarView, PortfolioPage, TimelineView, WorkloadPage } from './features/schedule';
import { AdminPage, ServerSetupPage, SignInPage } from './features/server';
import { ChangesToReview } from './features/sync_s2';
import { AuditPage, BoardView, MyWorkPage, PeoplePage } from './features/team';
import { navigate, useRoute, type PageName } from './router';
import { useStore } from './store';
import { toggleTheme } from './theme';

/** Pages outside any project, inside the shell. */
const PAGES: Partial<Record<PageName, () => React.ReactNode>> = {
  profile: () => <ProfilePage />,
  settings: () => <SettingsPage />,
  'settings-calendar': () => <CalendarSettingsPage />,
  'settings-claude': () => <ConnectClaudePage />,
  'settings-projects': () => <ProjectsTransferPage />,
  'settings-sharing': () => <SharingPage />,
  deleted: () => <DeletedProjects />,
  'my-work': () => <MyWorkPage />,
  people: () => <PeoplePage />,
  audit: () => <AuditPage />,
  portfolio: () => <PortfolioPage />,
  workload: () => <WorkloadPage />,
  reports: () => <ReportsPage />,
  admin: () => <AdminPage />,
  where: () => <WhereItLives />,
  review: () => <ChangesToReview />,
};

export function App() {
  const { app, projects, error } = useStore();
  const route = useRoute();
  const [newProject, setNewProject] = useState(false);
  const [shortcuts, setShortcuts] = useState(false);
  const [commandOpen, setCommandOpen] = useState(false);
  const [newTaskSignal, setNewTaskSignal] = useState(0);
  const pending = useRef<string | null>(null);

  const project =
    'key' in route && route.name !== 'task' ? projects.find((p) => p.key === route.key) ?? null : null;

  // The first project opens by default.
  useEffect(() => {
    if (app?.state === 'ready' && route.name === 'home' && projects.length > 0) navigate(`/p/${projects[0].key}`, true);
  }, [app?.state, route.name, projects]);

  // Global shortcuts (the list adds j / k / Enter).
  useEffect(() => {
    const on = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setCommandOpen((v) => !v);
        return;
      }
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      const el = e.target as HTMLElement;
      if (el.closest('input, textarea, select, [contenteditable], dialog')) return;
      const g = pending.current;
      pending.current = null;
      if (g === 'g' && project) {
        if (e.key === 'l') navigate(`/p/${project.key}`);
        else if (e.key === 'a') navigate(`/p/${project.key}/activity`);
        else if (e.key === 's') navigate(`/p/${project.key}/settings`);
        return;
      }
      if (e.key === 'g') pending.current = 'g';
      else if (e.key === '?') setShortcuts(true);
      else if (e.key === 'T' && e.shiftKey) toggleTheme();
      else if (e.key === 'n' && project) {
        e.preventDefault();
        if (route.name !== 'list') navigate(`/p/${project.key}`);
        setNewTaskSignal((n) => n + 1);
      } else if ((e.key === '[' || e.key === ']') && projects.length > 0) {
        const i = project ? projects.findIndex((p) => p.id === project.id) : -1;
        const next = projects[(i + (e.key === ']' ? 1 : projects.length - 1) + projects.length) % projects.length];
        navigate(`/p/${next.key}`);
      }
    };
    window.addEventListener('keydown', on);
    return () => window.removeEventListener('keydown', on);
  }, [project, projects, route.name]);

  // Pages shown before there is a workspace to open (or a session).
  if (route.name === 'signin') return <SignInPage />;
  if (route.name === 'setup-server') return <ServerSetupPage />;
  if (route.name === 'welcome') return <FirstLaunch />;
  if (!app) return <div className="center-page"><p className="muted">{error ?? 'Opening the workspace…'}</p></div>;
  if (app.state === 'recovery') return <Recovery app={app} />;
  if (app.state === 'setup') return <FirstLaunch />;

  let body: React.ReactNode;
  const page = route.name in PAGES ? PAGES[route.name as PageName] : undefined;
  if (route.name === 'task') body = <TaskPage taskKey={route.key} />;
  else if (page) body = page();
  else if (project && 'key' in route) {
    const tab = route.name;
    body = (
      <>
        <ProjectHeader project={project} tab={tab} />
        {tab === 'list' && <ListView project={project} newTaskSignal={newTaskSignal} />}
        {tab === 'board' && <BoardView project={project} />}
        {tab === 'timeline' && <TimelineView project={project} />}
        {tab === 'calendar' && <CalendarView project={project} />}
        {tab === 'activity' && <ActivityView project={project} />}
        {tab === 'project-settings' && <ProjectSettings project={project} />}
      </>
    );
  } else if (projects.length === 0) {
    body = (
      <div className="center-page">
        <div className="panel setup">
          <h1>Start with a project</h1>
          <p className="muted">A project holds tasks with planned dates, a deadline and the date each one finished.</p>
          <button type="button" className="btn primary big" onClick={() => setNewProject(true)}>New project</button>
        </div>
      </div>
    );
  } else body = <div className="view"><p className="muted">That project was not found.</p></div>;

  return (
    <>
      <Shell route={route} onNewProject={() => setNewProject(true)} onShortcuts={() => setShortcuts(true)}
        onCommand={() => setCommandOpen(true)}
        onNewTask={project ? () => { if (route.name !== 'list') navigate(`/p/${project.key}`); setNewTaskSignal((n) => n + 1); } : undefined}>
        {body}
      </Shell>
      <NewProjectDialog open={newProject} onClose={() => setNewProject(false)} />
      <ShortcutsDialog open={shortcuts} onClose={() => setShortcuts(false)} />
      <CommandPalette open={commandOpen} onClose={() => setCommandOpen(false)}
        onNewProject={() => setNewProject(true)} onShortcuts={() => setShortcuts(true)} />
    </>
  );
}
