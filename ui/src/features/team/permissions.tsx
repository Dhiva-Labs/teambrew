// Who may do the sensitive actions (features/server/roles.rs, Action): a
// table with the defaults, which owners and admins can change.
import { api } from '../../api';
import { useAct, useFetch } from '../../store';
import type { Permissions } from './types';

export function PermissionsPanel() {
  const { data } = useFetch<Permissions>('/api/team/permissions');
  const act = useAct();
  if (!data) return null;
  const set = (key: string, who: string[]) => act(() => api.patch<Permissions>('/api/team/permissions', { [key]: who }));
  return (
    <section className="panel pad permissions" aria-labelledby="h-perms">
      <h2 id="h-perms">Who may do what</h2>
      <p className="muted small">
        Editors work on tasks. A few changes affect other people, so they are kept for the people below. The owner may
        always do everything. Someone who can't is offered "Ask the lead" instead, and the lead approves it in one
        click. On this computer you are the owner; these rules apply to everyone once the workspace is on a team
        server.
      </p>
      <div className="table-wrap">
        <table className="perm-table">
          <caption className="sr">Who may do each sensitive action</caption>
          <thead>
            <tr>
              <th scope="col">Action</th>
              {data.choices.map(([k, label]) => <th key={k} scope="col">{label}</th>)}
              <th scope="col"><span className="sr">Reset</span></th>
            </tr>
          </thead>
          <tbody>
            {data.actions.map((a) => {
              const isDefault = a.who.length === a.default.length && a.who.every((w) => a.default.includes(w));
              return (
                <tr key={a.key}>
                  <th scope="row">
                    {a.label}
                    {a.key === 'assign' && <span className="muted small block">Anyone who edits a task can take it themselves.</span>}
                  </th>
                  {data.choices.map(([k, label]) => (
                    <td key={k}>
                      <input type="checkbox" checked={a.who.includes(k)} disabled={!data.can_edit}
                        aria-label={`${label} may: ${a.label}`}
                        onChange={(e) => set(a.key, e.target.checked ? [...a.who, k] : a.who.filter((w) => w !== k))} />
                    </td>
                  ))}
                  <td>
                    {data.can_edit && !isDefault && (
                      <button type="button" className="btn small" onClick={() => act(() => api.patch('/api/team/permissions', { [a.key]: null }))}>
                        Reset
                      </button>
                    )}
                    {isDefault && <span className="muted small">Default</span>}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {!data.can_edit && <p className="muted small">Only owners and admins change these.</p>}
    </section>
  );
}
