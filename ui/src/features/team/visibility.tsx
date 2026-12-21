// "What they can see": a lead's or manager's own reach in Reports & charts,
// Workload, the audit log and exports (features/server/roles.rs, Visibility).
// Owners and admins set it, when someone is made a lead (a project's
// Members) or a manager (People), and later in People or Admin.
import { useState } from 'react';
import { api } from '../../api';
import { useAct, useStore } from '../../store';
import type { PersonRow, Visibility, VisibilityScope } from './types';

export const SCOPES: [VisibilityScope, string][] = [
  ['own', 'Their own work only'],
  ['led', 'Projects they lead'],
  ['reports', 'People who report to them'],
  ['both', 'Both projects they lead and people who report to them'],
  ['all', 'Whole workspace'],
];

export const AREAS: [keyof Omit<Visibility, 'scope'>, string][] = [
  ['reports', 'Reports & charts'],
  ['workload', 'Workload'],
  ['audit', 'Audit log'],
  ['exports', 'Exports'],
];

/** Whether the person signed in may set what others can see. */
export function useSetsVisibility(): boolean {
  const { app } = useStore();
  return app?.me?.role === 'owner' || app?.me?.role === 'admin';
}

/** It applies to members: owners and admins see everything, guests only their projects. */
export function hasVisibility(p: Pick<PersonRow, 'role'>): boolean {
  return p.role === 'member';
}

/** What the workspace default gives them today, written out. */
export function suggestedScope(p: Pick<PersonRow, 'leads' | 'reports'>): VisibilityScope {
  const lead = (p.leads ?? 0) > 0;
  const manager = (p.reports ?? 0) > 0;
  return lead && manager ? 'both' : lead ? 'led' : manager ? 'reports' : 'own';
}

/** "Can see: …" for a profile line. */
export function CanSee({ person }: { person: Pick<PersonRow, 'can_see'> }) {
  if (!person.can_see) return null;
  return <span className="muted can-see">Can see: {person.can_see}</span>;
}

/**
 * The chooser. `suggest` preselects a scope for someone who follows the
 * workspace default (as when they were just made a lead or a manager);
 * nothing is saved until Save.
 */
export function VisibilityEditor({ person, suggest, onDone, named = true }: {
  person: PersonRow;
  suggest?: VisibilityScope;
  onDone?: () => void;
  /** Name the person in its labels (off where their name is the row's, as in Admin). */
  named?: boolean;
}) {
  const who = named ? person.name : 'they';
  const act = useAct();
  const cur = person.visibility ?? null;
  const [scope, setScope] = useState<VisibilityScope | ''>(cur?.scope ?? suggest ?? '');
  const [on, setOn] = useState<Omit<Visibility, 'scope'>>({
    reports: cur?.reports ?? true,
    workload: cur?.workload ?? true,
    audit: cur?.audit ?? true,
    exports: cur?.exports ?? true,
  });
  const idp = `vis-${person.id}`;
  const save = async () => {
    const visibility = scope ? { scope, ...on } : null;
    const ok = await act(() => api.patch(`/api/people/${person.id}`, { visibility }));
    if (ok) onDone?.();
  };
  return (
    <fieldset className="field visibility-editor" aria-label={`What ${who} can see`}>
      <legend>What {who} can see</legend>
      <label className="field">
        <span>In Reports, Workload, the audit log and exports</span>
        <select id={`${idp}-scope`} value={scope} onChange={(e) => setScope(e.target.value as VisibilityScope | '')}>
          <option value="">Workspace default (See Workload and Reports for everyone)</option>
          {SCOPES.map(([k, label]) => <option key={k} value={k}>{label}</option>)}
        </select>
      </label>
      {scope && (
        <div className="row wrap visibility-areas" role="group" aria-label="Where it applies">
          {AREAS.map(([k, label]) => (
            <label key={k} className="check">
              <input type="checkbox" checked={on[k]} onChange={(e) => setOn({ ...on, [k]: e.target.checked })} />
              {label}
            </label>
          ))}
        </div>
      )}
      <p className="muted small">
        {scope
          ? 'Where a switch is off they see only their own work there; with Exports off they download nothing.'
          : 'Leads see their projects and managers their reports, as the workspace permissions say.'}
      </p>
      <div className="row end">
        {onDone && <button type="button" className="btn" onClick={onDone}>Cancel</button>}
        <button type="button" className="btn primary" onClick={save}>Save what {who} can see</button>
      </div>
    </fieldset>
  );
}
