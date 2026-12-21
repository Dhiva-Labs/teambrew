// Which article and which tip belong to each screen.
import type { Route } from '../../router';

/** A stable name for the screen a route shows: "board", "settings/backups". */
export function screenOf(route: Route): string {
  if (route.name === 'settings') return `settings/${route.section}`;
  return route.name;
}

/** The article the "?" button opens on each screen. */
const SCREEN_ARTICLE: Record<string, string> = {
  home: 'getting-started',
  list: 'projects-and-tasks',
  board: 'views',
  timeline: 'dependencies-and-auto-schedule',
  calendar: 'views',
  activity: 'history-and-undo',
  'project-settings': 'projects-and-tasks',
  task: 'projects-and-tasks',
  deleted: 'projects-and-tasks',
  'my-work': 'my-work-and-notifications',
  'my-team': 'roles-and-permissions',
  people: 'people-and-assigning',
  audit: 'history-and-undo',
  portfolio: 'reports-and-exports',
  workload: 'reports-and-exports',
  reports: 'reports-and-exports',
  review: 'where-your-workspace-lives',
  help: 'getting-started',
  'settings/profile': 'people-and-assigning',
  'settings/appearance': 'getting-started',
  'settings/notifications': 'my-work-and-notifications',
  'settings/shortcuts': 'keyboard-shortcuts',
  'settings/workspace': 'getting-started',
  'settings/holidays': 'dependencies-and-auto-schedule',
  'settings/connections': 'google-calendar-and-drive',
  'settings/where': 'where-your-workspace-lives',
  'settings/access': 'roles-and-permissions',
  'settings/backups': 'backups-and-restore',
  'settings/claude': 'connecting-claude',
  'settings/advanced': 'troubleshooting',
};

export function articleForRoute(route: Route): string {
  return SCREEN_ARTICLE[screenOf(route)] ?? 'getting-started';
}

export type Tip = { id: string; text: string; article: string };

/** One tip per screen, shown once. */
const SCREEN_TIP: Record<string, Tip> = {
  list: { id: 'list', article: 'projects-and-tasks', text: 'Press n to add a task, then j and k to move through the list and Enter to open one.' },
  board: { id: 'board', article: 'views', text: 'Drag a card to another column to change its status. Every move is in History, so it can be undone.' },
  timeline: { id: 'timeline', article: 'baselines-and-slippage', text: 'Take a baseline before the work starts. Reports can then show how far each task has drifted.' },
  calendar: { id: 'calendar', article: 'views', text: 'Drag a bar to another day to move a task, or drag its right end to make it longer.' },
  'my-work': { id: 'my-work', article: 'my-work-and-notifications', text: 'My Work lists your open tasks across every project, with overdue ones at the top.' },
  'my-team': { id: 'my-team', article: 'roles-and-permissions', text: 'Press Nudge to remind someone about a late task. On the Team calendar, drop a task on a person to assign it.' },
  people: { id: 'people', article: 'people-and-assigning', text: 'Add the people you plan for here, even if they never open Teambrew. You can invite them later.' },
  reports: { id: 'reports', article: 'reports-and-exports', text: 'Pick "Last week" in the Done report for a ready-made weekly update, then print it or save it as a PDF.' },
  audit: { id: 'audit', article: 'history-and-undo', text: 'Undoing a change writes a new change. Nothing in the log is ever erased.' },
  workload: { id: 'workload', article: 'reports-and-exports', text: 'Workload sets each person\'s estimated hours, week by week, against what the week holds. Over-allocated weeks are marked.' },
  portfolio: { id: 'portfolio', article: 'reports-and-exports', text: 'Portfolio shows every project side by side: its health, lead, progress and how many tasks are late.' },
  'settings/backups': { id: 'backups', article: 'backups-and-restore', text: 'A backup on the same disk is not enough. Copy the backups folder somewhere else now and then.' },
  'settings/claude': { id: 'claude', article: 'connecting-claude', text: 'Ask Claude to plan, report and reschedule here. Everything Claude changes shows in History, and you can undo it.' },
};

export function tipForRoute(route: Route): Tip | null {
  return SCREEN_TIP[screenOf(route)] ?? null;
}
