import { useEffect, useState } from 'react';
import { api, type Label, type Project } from '../api';
import { PROJECT_STATUS_NAMES } from '../format';
import { navigate } from '../router';
import { useAct, useFetch } from '../store';
import { LabelChip } from './bits';
import { ProjectMembers } from '../features/team';

export const COLOURS = ['#3A63C9', '#E59A5B', '#23756B', '#B9A2EA', '#B3261E', '#5E5A52'];

function LabelRow({ label }: { label: Label }) {
  const act = useAct();
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(label.name);
  if (editing)
    return (
      <li>
        <form className="inline" onSubmit={async (e) => {
          e.preventDefault();
          const ok = name === label.name || (await act(() => api.patch(`/api/labels/${label.id}`, { name })));
          if (ok) setEditing(false);
        }}>
          <label className="sr" htmlFor={`rename-${label.id}`}>New name for {label.name}</label>
          <input id={`rename-${label.id}`} autoFocus value={name} maxLength={40} onChange={(e) => setName(e.target.value)} />
          <button type="submit" className="btn small primary">Save</button>
          <button type="button" className="btn small" onClick={() => { setName(label.name); setEditing(false); }}>Cancel</button>
        </form>
      </li>
    );
  return (
    <li>
      <LabelChip name={label.name} colour={label.colour} />
      <button type="button" className="btn small" onClick={() => setEditing(true)}>Rename</button>
      <button type="button" className="btn small danger" onClick={() => act(() => api.del(`/api/labels/${label.id}`))}>Delete</button>
    </li>
  );
}

export function ProjectSettings({ project }: { project: Project }) {
  const act = useAct();
  const [form, setForm] = useState({ key: project.key, name: project.name, colour: project.colour, status: project.status, description: project.description });
  useEffect(() => setForm({ key: project.key, name: project.name, colour: project.colour, status: project.status, description: project.description }), [project]);
  const { data: labels } = useFetch<Label[]>(`/api/projects/${project.id}/labels`);
  const [newLabel, setNewLabel] = useState('');

  const save = async (e: React.FormEvent) => {
    e.preventDefault();
    const p = await act(() => api.patch<Project>(`/api/projects/${project.id}`, form));
    if (p && p.key !== project.key) navigate(`/p/${p.key}/settings`, true);
  };
  return (
    <div className="view settings-view">
      <form className="panel form" onSubmit={save}>
        <h2>Project</h2>
        <div className="grid">
          <label className="field">
            <span>Name</span>
            <input required value={form.name} maxLength={120} onChange={(e) => setForm({ ...form, name: e.target.value })} />
          </label>
          <label className="field">
            <span>Key (task keys start with it)</span>
            <input required className="mono" value={form.key} maxLength={6} onChange={(e) => setForm({ ...form, key: e.target.value.toUpperCase() })} />
          </label>
          <label className="field">
            <span>Status</span>
            <select value={form.status} onChange={(e) => setForm({ ...form, status: e.target.value })}>
              {Object.entries(PROJECT_STATUS_NAMES).map(([k, v]) => <option key={k} value={k}>{v}</option>)}
            </select>
          </label>
          <fieldset className="field colours">
            <legend>Colour</legend>
            {COLOURS.map((c) => (
              <label key={c} className="colour-option">
                <input type="radio" name="colour" value={c} checked={form.colour === c} onChange={() => setForm({ ...form, colour: c })} />
                <span className="swatch big" style={{ background: c }} aria-hidden="true" />
                <span className="sr">{c}</span>
              </label>
            ))}
          </fieldset>
          <label className="field wide">
            <span>Description</span>
            <textarea rows={4} value={form.description} onChange={(e) => setForm({ ...form, description: e.target.value })} />
          </label>
        </div>
        <div className="row">
          <button type="submit" className="btn primary">Save project</button>
        </div>
      </form>

      <ProjectMembers project={project} />

      <section className="panel form" aria-labelledby="h-labels">
        <h2 id="h-labels">Labels</h2>
        <ul className="label-list">
          {(labels ?? []).filter((l) => !l.deleted_at).map((l) => <LabelRow key={l.id} label={l} />)}
          {labels && labels.filter((l) => !l.deleted_at).length === 0 && <li className="muted small">No labels yet.</li>}
        </ul>
        <form className="add-task" onSubmit={async (e) => {
          e.preventDefault();
          if (!newLabel.trim()) return;
          const l = await act(() => api.post(`/api/projects/${project.id}/labels`, { name: newLabel }));
          if (l) setNewLabel('');
        }}>
          <label className="sr" htmlFor="new-label">New label name</label>
          <input id="new-label" value={newLabel} maxLength={40} onChange={(e) => setNewLabel(e.target.value)} placeholder="New label, e.g. Copy" />
          <button type="submit" className="btn">Add label</button>
        </form>
        <p className="muted small">Deleting a label takes it off its tasks. Both show in the Activity feed.</p>
      </section>

      <section className="panel form" aria-labelledby="h-delete">
        <h2 id="h-delete">Delete this project</h2>
        <p className="muted small">It moves to Deleted projects, with its tasks and history, and can be restored there.</p>
        <button type="button" className="btn danger" onClick={async () => {
          const r = await act(() => api.del(`/api/projects/${project.id}`));
          if (r) navigate('/deleted');
        }}>Delete {project.key} {project.name}</button>
      </section>
    </div>
  );
}
