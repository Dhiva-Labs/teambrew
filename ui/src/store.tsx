import { createContext, useCallback, useContext, useEffect, useState } from 'react';
import { api, type AppState, type Project } from './api';

type Store = {
  app: AppState | null;
  projects: Project[];
  /** Bumped after every change; views refetch when it moves. */
  version: number;
  refresh: () => void;
  error: string | null;
  setError: (e: string | null) => void;
  toast: string | null;
  notify: (msg: string) => void;
};

const Ctx = createContext<Store | null>(null);

export function StoreProvider({ children }: { children: React.ReactNode }) {
  const [app, setApp] = useState<AppState | null>(null);
  const [projects, setProjects] = useState<Project[]>([]);
  const [version, setVersion] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const refresh = useCallback(() => setVersion((v) => v + 1), []);
  const notify = useCallback((msg: string) => {
    setToast(msg);
  }, []);
  useEffect(() => {
    if (!toast) return;
    const t = setTimeout(() => setToast(null), 2800);
    return () => clearTimeout(t);
  }, [toast]);

  useEffect(() => {
    let live = true;
    api
      .get<AppState>('/api/state')
      .then(async (s) => {
        if (!live) return;
        setApp(s);
        if (s.state === 'ready') setProjects(await api.get<Project[]>('/api/projects'));
      })
      .catch((e) => live && setError(String(e.message ?? e)));
    return () => {
      live = false;
    };
  }, [version]);

  // Live updates (the team slice's stream, /api/events/live): every
  // committed event, from this window, other windows or other processes
  // (`teambrew mcp`). Views refetch through useFetch when the version moves;
  // a burst of events causes one refresh. On "reload" the history this page
  // shows is no longer the file's (a restore), so the page reloads.
  useEffect(() => {
    if (app?.state !== 'ready') return;
    const es = new EventSource('/api/events/live');
    let timer: ReturnType<typeof setTimeout> | undefined;
    const soon = () => {
      clearTimeout(timer);
      timer = setTimeout(refresh, 120);
    };
    es.addEventListener('change', soon);
    es.addEventListener('refresh', soon);
    es.addEventListener('reload', () => location.reload());
    return () => {
      clearTimeout(timer);
      es.close();
    };
  }, [app?.state, refresh]);

  return <Ctx.Provider value={{ app, projects, version, refresh, error, setError, toast, notify }}>{children}</Ctx.Provider>;
}

export function useStore(): Store {
  const s = useContext(Ctx);
  if (!s) throw new Error('no store');
  return s;
}

/** GETs `path` and refetches when the store's version moves. */
export function useFetch<T>(path: string | null): { data: T | null; error: string | null; loading: boolean } {
  const { version } = useStore();
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [shownPath, setShownPath] = useState<string | null>(path);
  if (shownPath !== path) {
    // A different resource: never show the previous one's data.
    setShownPath(path);
    setData(null);
    setError(null);
  }
  useEffect(() => {
    if (!path) return;
    let live = true;
    setLoading(true);
    api
      .get<T>(path)
      .then((d) => {
        if (live) {
          setData(d);
          setError(null);
        }
      })
      .catch((e) => live && setError(String(e.message ?? e)))
      .finally(() => live && setLoading(false));
    return () => {
      live = false;
    };
  }, [path, version]);
  return { data, error, loading };
}

/** Runs a change and refreshes; errors go to the banner. */
export function useAct() {
  const { refresh, setError } = useStore();
  return useCallback(
    async <T,>(f: () => Promise<T>): Promise<T | undefined> => {
      try {
        const r = await f();
        setError(null);
        refresh();
        return r;
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
        return undefined;
      }
    },
    [refresh, setError],
  );
}
