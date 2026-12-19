import { useEffect, useState } from 'react';

// A small router over the History API. Routes:
//   /p/:key            the project's List
//   /p/:key/board      its Board (team)
//   /p/:key/timeline   its Timeline (schedule)
//   /p/:key/calendar   its Calendar (schedule)
//   /p/:key/activity   its Activity feed
//   /p/:key/settings   its settings and labels
//   /t/:key            a task (WEB-12)
//   /settings          workspace settings
//   /settings/calendar calendar feeds and Google (calendar)
//   /settings/claude   Connect Claude (ai)
//   /settings/projects Export & import projects (merge-import)
//   /deleted           deleted projects
//   /my-work, /people, /audit                    (team)
//   /portfolio, /workload                        (schedule)
//   /reports           Done, slippage and export (calendar, schedule)
//   /admin, /signin, /setup-server               (server)
//   /where, /welcome                             (moves)

export type ProjectTab = 'list' | 'board' | 'timeline' | 'calendar' | 'activity' | 'project-settings';

/** Pages that are not about one project or task. */
export type PageName =
  | 'profile'
  | 'settings'
  | 'settings-calendar'
  | 'settings-claude'
  | 'settings-projects'
  | 'settings-sharing'
  | 'deleted'
  | 'my-work'
  | 'people'
  | 'audit'
  | 'portfolio'
  | 'workload'
  | 'reports'
  | 'admin'
  | 'signin'
  | 'setup-server'
  | 'where'
  | 'welcome'
  | 'review';

export type Route =
  | { name: 'home' }
  | { name: ProjectTab; key: string }
  | { name: 'task'; key: string }
  | { name: PageName };

const PROJECT_VIEWS: Record<string, ProjectTab> = {
  board: 'board',
  timeline: 'timeline',
  calendar: 'calendar',
  activity: 'activity',
  settings: 'project-settings',
};

const PAGES: Record<string, PageName> = {
  profile: 'profile',
  deleted: 'deleted',
  'my-work': 'my-work',
  people: 'people',
  audit: 'audit',
  portfolio: 'portfolio',
  workload: 'workload',
  reports: 'reports',
  admin: 'admin',
  signin: 'signin',
  'setup-server': 'setup-server',
  where: 'where',
  welcome: 'welcome',
  review: 'review',
};

export function parse(path: string): Route {
  const parts = path.split('/').filter(Boolean).map(decodeURIComponent);
  if (parts[0] === 'p' && parts[1]) {
    const view = Object.hasOwn(PROJECT_VIEWS, parts[2] ?? '') ? PROJECT_VIEWS[parts[2]] : 'list';
    return { name: view, key: parts[1] };
  }
  if (parts[0] === 't' && parts[1]) return { name: 'task', key: parts[1] };
  if (parts[0] === 'settings') {
    if (parts[1] === 'calendar') return { name: 'settings-calendar' };
    if (parts[1] === 'claude') return { name: 'settings-claude' };
    if (parts[1] === 'projects') return { name: 'settings-projects' };
    if (parts[1] === 'sharing') return { name: 'settings-sharing' };
    return { name: 'settings' };
  }
  if (parts[0] && Object.hasOwn(PAGES, parts[0])) return { name: PAGES[parts[0]] };
  return { name: 'home' };
}

export function navigate(path: string, replace = false) {
  if (replace) history.replaceState(null, '', path);
  else history.pushState(null, '', path);
  window.dispatchEvent(new PopStateEvent('popstate'));
}

export function useRoute(): Route {
  const [route, setRoute] = useState(() => parse(location.pathname));
  useEffect(() => {
    const on = () => setRoute(parse(location.pathname));
    window.addEventListener('popstate', on);
    return () => window.removeEventListener('popstate', on);
  }, []);
  return route;
}

/** A link that routes inside the app. */
export function linkProps(path: string) {
  return {
    href: path,
    onClick: (e: React.MouseEvent) => {
      if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
      e.preventDefault();
      navigate(path);
    },
  };
}
