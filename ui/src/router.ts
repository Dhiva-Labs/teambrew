import { useEffect, useState } from 'react';

// A small router over the History API. Routes:
//   /p/:key            the project's List
//   /p/:key/board      its Board (team)
//   /p/:key/timeline   its Timeline (schedule)
//   /p/:key/calendar   its Calendar (schedule)
//   /p/:key/activity   its Activity feed
//   /p/:key/settings   its settings and labels
//   /t/:key            a task (WEB-12)
//   /settings/:section one Settings area with its own sub-navigation
//                      (SETTINGS_SECTIONS); /settings opens Profile.
//                      Old paths still work: /profile, /where,
//                      /settings/calendar (now Connections), /settings/sharing
//                      (Connections, the Sharing card open), /settings/projects
//                      (Backups & data).
//   /deleted           deleted projects
//   /my-work, /people, /audit, /my-team          (team)
//   /portfolio, /workload                        (schedule)
//   /reports           Done, slippage and export (calendar, schedule)
//   /admin, /signin, /setup-server               (server)
//   /where, /welcome                             (moves)
//   /help, /help/:article                        (help)

export type ProjectTab = 'list' | 'board' | 'timeline' | 'calendar' | 'activity' | 'project-settings';

/** Pages that are not about one project or task. */
export type PageName =
  | 'deleted'
  | 'my-work'
  | 'people'
  | 'audit'
  | 'portfolio'
  | 'workload'
  | 'reports'
  | 'signin'
  | 'setup-server'
  | 'welcome'
  | 'review'
  | 'my-team'
  | 'help';

export type Route =
  | { name: 'home' }
  | { name: ProjectTab; key: string }
  | { name: 'task'; key: string }
  | { name: 'settings'; section: SettingsSection; open?: string }
  | { name: PageName };

/** The sections of Settings, in sub-navigation order. */
export const SETTINGS_SECTIONS = [
  'profile', 'appearance', 'notifications', 'shortcuts',
  'workspace', 'holidays', 'connections', 'where', 'access', 'backups', 'claude', 'advanced',
] as const;
export type SettingsSection = (typeof SETTINGS_SECTIONS)[number];

/** Old Settings paths, and where each lives now. */
const SETTINGS_ALIASES: Record<string, { section: SettingsSection; open?: string }> = {
  calendar: { section: 'connections' },
  sharing: { section: 'connections', open: 'sharing' },
  projects: { section: 'backups' },
};

/** The canonical path of a settings route. */
export function settingsPath(section: SettingsSection) {
  return `/settings/${section}`;
}

const PROJECT_VIEWS: Record<string, ProjectTab> = {
  board: 'board',
  timeline: 'timeline',
  calendar: 'calendar',
  activity: 'activity',
  settings: 'project-settings',
};

const PAGES: Record<string, PageName> = {
  deleted: 'deleted',
  'my-work': 'my-work',
  people: 'people',
  audit: 'audit',
  portfolio: 'portfolio',
  workload: 'workload',
  reports: 'reports',
  signin: 'signin',
  'setup-server': 'setup-server',
  welcome: 'welcome',
  review: 'review',
  'my-team': 'my-team',
  help: 'help',
};

export function parse(path: string): Route {
  const parts = path.split('/').filter(Boolean).map(decodeURIComponent);
  if (parts[0] === 'p' && parts[1]) {
    const view = Object.hasOwn(PROJECT_VIEWS, parts[2] ?? '') ? PROJECT_VIEWS[parts[2]] : 'list';
    return { name: view, key: parts[1] };
  }
  if (parts[0] === 't' && parts[1]) return { name: 'task', key: parts[1] };
  if (parts[0] === 'settings') {
    const sub = parts[1] ?? 'profile';
    if (Object.hasOwn(SETTINGS_ALIASES, sub)) return { name: 'settings', ...SETTINGS_ALIASES[sub] };
    const section = (SETTINGS_SECTIONS as readonly string[]).includes(sub) ? (sub as SettingsSection) : 'profile';
    return { name: 'settings', section };
  }
  if (parts[0] === 'profile') return { name: 'settings', section: 'profile' };
  if (parts[0] === 'where') return { name: 'settings', section: 'where' };
  if (parts[0] === 'admin') return { name: 'settings', section: 'access' };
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
