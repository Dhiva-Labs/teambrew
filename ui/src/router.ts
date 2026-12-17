import { useEffect, useState } from 'react';

// A small router over the History API. Routes:
//   /p/:key            the project's List
//   /p/:key/activity   its Activity feed
//   /p/:key/settings   its settings and labels
//   /t/:key            a task (WEB-12)
//   /settings          workspace settings
//   /deleted           deleted projects

export type Route =
  | { name: 'home' }
  | { name: 'list' | 'activity' | 'project-settings'; key: string }
  | { name: 'task'; key: string }
  | { name: 'settings' }
  | { name: 'deleted' };

export function parse(path: string): Route {
  const parts = path.split('/').filter(Boolean).map(decodeURIComponent);
  if (parts[0] === 'p' && parts[1]) {
    if (parts[2] === 'activity') return { name: 'activity', key: parts[1] };
    if (parts[2] === 'settings') return { name: 'project-settings', key: parts[1] };
    return { name: 'list', key: parts[1] };
  }
  if (parts[0] === 't' && parts[1]) return { name: 'task', key: parts[1] };
  if (parts[0] === 'settings') return { name: 'settings' };
  if (parts[0] === 'deleted') return { name: 'deleted' };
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
