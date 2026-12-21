// A project's members (lead, editor, commenter, viewer), and its "Require
// review" switch. Shown in the project's Settings, and the lead in its
// header.
import { useState } from 'react';
import { api, type Project } from '../../api';
import { Avatar } from '../../components/bits';
import { useAct, useFetch } from '../../store';
import { usePeople } from './people';
import type { Members, ProjectRoleName } from './types';
import { CanSee, VisibilityEditor, hasVisibility, suggestedScope, useSetsVisibility } from './visibility';

export const PROJECT_ROLES: [ProjectRoleName, string, string][] = [
  ['lead', 'Lead', 'Manages the project: assigns work, sets members, moves and shares it'],
  ['editor', 'Editor', 'Works on tasks: edits, comments, takes tasks'],
  ['commenter', 'Commenter', 'Reads and comments'],
  ['viewer', 'Viewer', 'Only reads'],
];

const ROLE_NAME = Object.fromEntries(PROJECT_ROLES.map(([k, n]) => [k, n])) as Record<string, string>;

export function ProjectMembers({ project }: { project: Project }) {
  const { data } = useFetch<Members>(`/api/team/projects/${project.id}/members`);
  const { live, byId } = usePeople();
  const act = useAct();
  const [adding, setAdding] = useState('');
  const [role, setRole] = useState<ProjectRoleName>('editor');
  // Whose "What they can see" is open, and whether they were just made lead.
  const [seeing, setSeeing] = useState<{ id: string; madeLead: boolean } | null>(null);
  const setsVisibility = useSetsVisibility();
  if (!data) return null;
  const inIt = new Set(data.members.map((m) => m.user_id));
  const others = live.filter((p) => !inIt.has(p.id));
  const setMember = async (uid: string, r: ProjectRoleName | null) => {
    const ok = await act(() => api.put(`/api/team/projects/${project.id}/members/${uid}`, { role: r }));
    // Made a lead: an owner or admin chooses what they can see (their own
    // choice stays if they have one).
    const p = byId.get(uid);
    if (ok && r === 'lead' && setsVisibility && p && hasVisibility(p) && !p.visibility) {
      setSeeing({ id: uid, madeLead: true });
    }
    return ok;
  };
  return (
    <section className="panel form members" aria-labelledby="h-members">
      <h2 id="h-members">Members</h2>
      <p className="muted small">
        Who works on {project.name}, and what they may do. The lead is the project's manager: they assign and reassign
        work, follow up on deadlines and approve requests. Owners and admins lead every project.
      </p>
      <ul className="plain-list member-list" aria-label={`Members of ${project.name}`}>
        {data.members.map((m) => (
          <li key={m.user_id}>
            <Avatar name={m.name} colour={m.colour} size={28} />
            <div className="grow">
              <div>{m.name}{m.job_title && <span className="muted small"> · {m.job_title}</span>}</div>
              <div className="muted small">
                {m.source === 'workspace'
                  ? `${m.workspace_role === 'owner' ? 'Owner' : 'Admin'} of the workspace: leads every project`
                  : m.source === 'named'
                    ? 'Named as the lead'
                    : PROJECT_ROLES.find((r) => r[0] === m.role)?.[2]}
              </div>
              {m.role === 'lead' && byId.get(m.user_id) && (
                <div className="small"><CanSee person={byId.get(m.user_id)!} /></div>
              )}
              {seeing?.id === m.user_id && byId.get(m.user_id) && (
                <VisibilityEditor person={byId.get(m.user_id)!}
                  suggest={seeing.madeLead ? suggestedScope({ ...byId.get(m.user_id)!, leads: Math.max(byId.get(m.user_id)!.leads ?? 0, 1) }) : undefined}
                  onDone={() => setSeeing(null)} />
              )}
            </div>
            {m.source === 'workspace' ? (
              <span className="pill role-pill">Lead</span>
            ) : (
              <>
                <label className="sr" htmlFor={`role-${m.user_id}`}>Role of {m.name}</label>
                <select id={`role-${m.user_id}`} value={m.role} disabled={!data.can_edit}
                  onChange={(e) => setMember(m.user_id, e.target.value as ProjectRoleName)}>
                  {PROJECT_ROLES.map(([k, n]) => <option key={k} value={k}>{n}</option>)}
                </select>
                {data.can_edit && m.source === 'row' && (
                  <button type="button" className="btn small" onClick={() => setMember(m.user_id, null)}>
                    Remove {m.name}
                  </button>
                )}
                {setsVisibility && m.role === 'lead' && m.workspace_role === 'member' && seeing?.id !== m.user_id && (
                  <button type="button" className="btn small" onClick={() => setSeeing({ id: m.user_id, madeLead: false })}>
                    What {m.name} can see
                  </button>
                )}
              </>
            )}
          </li>
        ))}
      </ul>
      {data.can_edit && others.length > 0 && (
        <form className="inline add-member" onSubmit={async (e) => {
          e.preventDefault();
          if (!adding) return;
          const ok = await setMember(adding, role);
          if (ok) setAdding('');
        }}>
          <label className="sr" htmlFor="add-member">Add a person</label>
          <select id="add-member" value={adding} onChange={(e) => setAdding(e.target.value)}>
            <option value="">Add a person…</option>
            {others.map((p) => <option key={p.id} value={p.id}>{p.name}{p.job_title ? ` (${p.job_title})` : ''}</option>)}
          </select>
          <label className="sr" htmlFor="add-member-role">Their role</label>
          <select id="add-member-role" value={role} onChange={(e) => setRole(e.target.value as ProjectRoleName)}>
            {PROJECT_ROLES.map(([k, n]) => <option key={k} value={k}>{n}</option>)}
          </select>
          <button type="submit" className="btn" disabled={!adding}>Add member</button>
        </form>
      )}
      {!data.can_edit && <p className="muted small">Only the project lead changes members.</p>}
      <p className="muted small">
        Everyone in the workspace who isn't a guest can see this project and works as an editor unless a role here says
        otherwise. On a team server these roles are enforced; on this computer they are kept and shown.
      </p>
      <label className="check review-switch">
        <input type="checkbox" checked={!!project.require_review} disabled={!data.can_edit}
          onChange={(e) => act(() => api.patch(`/api/projects/${project.id}`, { require_review: e.target.checked }))} />
        Require review: a task is done only once its reviewer approves it
      </label>
    </section>
  );
}

/** "Lead: Asha" for the project header. */
export function ProjectLead({ project }: { project: Project }) {
  const { byId } = usePeople();
  const lead = project.lead_id ? byId.get(project.lead_id) : undefined;
  if (!lead) return null;
  return (
    <span className="project-lead small muted" title={`${lead.name} leads ${project.name}`}>
      <Avatar name={lead.name} colour={lead.colour} size={18} /> Lead: {lead.name}
    </span>
  );
}

export { ROLE_NAME };
