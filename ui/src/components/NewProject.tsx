import { useEffect, useRef, useState } from 'react';
import { api, type Project } from '../api';
import { navigate } from '../router';
import { useAct } from '../store';
import { COLOURS } from './ProjectSettings';

function suggestKey(name: string): string {
  const words = name.toUpperCase().replace(/[^A-Z0-9 ]/g, '').split(/\s+/).filter(Boolean);
  if (words.length >= 2) return words.slice(0, 3).map((w) => w[0]).join('').padEnd(2, 'X');
  return (words[0] ?? '').slice(0, 3);
}

export function NewProjectDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  const [name, setName] = useState('');
  const [key, setKey] = useState('');
  const [keyEdited, setKeyEdited] = useState(false);
  const [colour, setColour] = useState(COLOURS[0]);
  const act = useAct();
  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) {
      setName('');
      setKey('');
      setKeyEdited(false);
      d.showModal();
    }
    if (!open && d.open) d.close();
  }, [open]);
  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    const p = await act(() => api.post<Project>('/api/projects', { name, key, colour }));
    if (p) {
      onClose();
      navigate(`/p/${p.key}`);
    }
  };
  return (
    <dialog ref={ref} className="dialog" onClose={onClose} aria-labelledby="h-new-project">
      <form onSubmit={submit}>
        <h2 id="h-new-project">New project</h2>
        <label className="field">
          <span>Name</span>
          <input autoFocus required value={name} maxLength={120} onChange={(e) => {
            setName(e.target.value);
            if (!keyEdited) setKey(suggestKey(e.target.value));
          }} placeholder="Website relaunch" />
        </label>
        <label className="field">
          <span>Key: 2 to 6 capital letters or digits. Task keys start with it, like {key || 'WEB'}-1.</span>
          <input required className="mono" value={key} maxLength={6} onChange={(e) => {
            setKeyEdited(true);
            setKey(e.target.value.toUpperCase());
          }} />
        </label>
        <fieldset className="field colours">
          <legend>Colour</legend>
          {COLOURS.map((c) => (
            <label key={c} className="colour-option">
              <input type="radio" name="new-colour" checked={colour === c} onChange={() => setColour(c)} />
              <span className="swatch big" style={{ background: c }} aria-hidden="true" />
              <span className="sr">{c}</span>
            </label>
          ))}
        </fieldset>
        <div className="row end">
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="submit" className="btn primary">Create project</button>
        </div>
      </form>
    </dialog>
  );
}
