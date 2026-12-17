import { api, type Project } from '../api';
import { navigate } from '../router';
import { useAct, useFetch } from '../store';
import { Swatch } from './bits';

export function DeletedProjects() {
  const { data } = useFetch<Project[]>('/api/projects?deleted=1');
  const act = useAct();
  const deleted = (data ?? []).filter((p) => p.deleted_at);
  return (
    <div className="view">
      <header className="page-header"><h1>Deleted projects</h1></header>
      <div className="panel">
        <ul className="plain-list">
          {deleted.map((p) => (
            <li key={p.id}>
              <Swatch colour={p.colour} />
              <span className="mono muted">{p.key}</span>
              <span className="grow">{p.name}</span>
              <span className="muted small">{p.tasks} tasks</span>
              <button type="button" className="btn" onClick={async () => {
                const r = await act(() => api.post<Project>(`/api/projects/${p.id}/restore`));
                if (r) navigate(`/p/${r.key}`);
              }}>Restore</button>
            </li>
          ))}
          {data && deleted.length === 0 && <li className="muted">No deleted projects.</li>}
        </ul>
      </div>
    </div>
  );
}
