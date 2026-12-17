import { useEffect, useMemo, useState } from 'react';
import { api, type Label, type Project, type Task } from './api';
import type { Names } from './format';
import { useStore } from './store';

/** Everything events need to name ids: projects (deleted too), every
 * project's labels, this project's tasks, and people. */
export function useNames(projectId: string | null): Names {
  const { version, app } = useStore();
  const [projects, setProjects] = useState<Project[]>([]);
  const [labels, setLabels] = useState<Label[]>([]);
  const [tasks, setTasks] = useState<Task[]>([]);
  useEffect(() => {
    let live = true;
    (async () => {
      const ps = await api.get<Project[]>('/api/projects?deleted=1');
      const ls = (await Promise.all(ps.map((p) => api.get<Label[]>(`/api/projects/${p.id}/labels`)))).flat();
      const ts = projectId ? await api.get<Task[]>(`/api/projects/${projectId}/tasks?deleted=1`) : [];
      if (live) {
        setProjects(ps);
        setLabels(ls);
        setTasks(ts);
      }
    })().catch(() => {});
    return () => {
      live = false;
    };
  }, [projectId, version]);
  return useMemo(() => {
    const pm = new Map(projects.map((p) => [p.id, p]));
    return {
      projects: pm,
      labels: new Map(labels.map((l) => [l.id, l])),
      tasks: new Map(tasks.map((t) => [t.id, t])),
      people: new Map(app?.me ? [[app.me.id, app.me.name]] : []),
      statuses: (pid: string | null) => (pid ? pm.get(pid)?.statuses ?? [] : []),
    };
  }, [projects, labels, tasks, app?.me]);
}
