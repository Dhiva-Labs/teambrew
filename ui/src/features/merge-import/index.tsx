// Project export, merge import and email-match confirmation (plan, M7).
import { useState } from 'react';
import { api } from '../../api';
import { Swatch } from '../../components/bits';
import { linkProps } from '../../router';
import { useAct, useFetch, useStore } from '../../store';
import './styles.css';

type ImportedProject = {
  id: string;
  name: string;
  original_key: string;
  key: string;
  renamed: boolean;
  repeat: boolean;
};

type PersonRef = { source_user_id: string; name: string };

type EmailMatch = {
  source_user_id: string;
  name: string;
  email: string;
  member_id: string;
  member_name: string;
};

type Preview = {
  staged_id: string;
  source_workspace: string;
  source_mode: string;
  exported_at: string;
  exported_by: string | null;
  projects: ImportedProject[];
  people_without_email: PersonRef[];
  email_matches: EmailMatch[];
  people_known: number;
  holidays_merged: number;
  holidays_new: number;
  labels_merged: number;
  events: number;
  events_dropped: number;
};

type ImportedPerson = {
  source_user_id: string;
  name: string;
  user_id: string;
  status: string;
  mapping_id: string;
  match_user_id: string | null;
};

type ImportConflict = {
  entity_type: string;
  entity_id?: string;
  field?: string;
  fields?: string[];
  added_since?: number;
  reason?: string;
};

type ImportReport = {
  import_batch_id: string | null;
  projects: ImportedProject[];
  created: Record<string, number>;
  updated: Record<string, number>;
  events_imported: number;
  events_already_here: number;
  events_dropped: number;
  events_merged: number;
  labels_merged: number;
  dependencies_merged: number;
  holidays_merged: number;
  people: ImportedPerson[];
  conflicts: ImportConflict[];
  nothing_new: boolean;
};

type ImportRecord = {
  id: string;
  source_workspace_name: string;
  source_mode: string;
  exported_at: string;
  imported_by: string | null;
  imported_by_name: string | null;
  imported_at: string;
  undone_at: string | null;
  undone_by: string | null;
  report: ImportReport;
  people: ImportedPerson[];
};

type PendingPerson = {
  mapping_id: string;
  source_name: string;
  source_workspace: string;
  email: string | null;
  placeholder_id: string;
  tasks: number;
};

type UndoOutcome = {
  undone: boolean;
  conflicts: ImportConflict[];
  removed: Record<string, number>;
  restored: number;
  kept_people: string[];
};

function when(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' });
}

function conflictSummary(c: ImportConflict): string {
  if (c.added_since) return `${c.added_since} ${c.entity_type}(s) ${c.reason ?? 'added since the import'}`;
  const f = c.fields?.join(', ') ?? c.field;
  return `${c.entity_type}${f ? ` (${f})` : ''}: ${c.reason ?? 'changed here since the import'}`;
}

/** Banner shown anywhere in the app when an imported person matched the
 * signed-in member's email and is waiting for their confirmation. */
export function PendingMatchesBanner() {
  const { data: pending } = useFetch<PendingPerson[]>('/api/imports/people/pending');
  const act = useAct();
  const [busy, setBusy] = useState<string | null>(null);
  if (!pending || pending.length === 0) return null;

  const answer = async (mappingId: string, accept: boolean) => {
    setBusy(mappingId);
    try {
      await act(() => api.post(`/api/imports/people/${mappingId}`, { accept }));
    } finally {
      setBusy(null);
    }
  };

  return (
    <>
      {pending.map((m) => (
        <div key={m.mapping_id} className="banner mi-match" role="status" aria-label="Confirm imported person match">
          <span className="grow">
            <strong>Confirm imported identity:</strong> Projects imported from{' '}
            <strong>{m.source_workspace || 'another workspace'}</strong> name{' '}
            <strong>{m.source_name}</strong>
            {m.email ? ` (${m.email})` : ''}
            {m.tasks > 0 ? ` with ${m.tasks} open task${m.tasks === 1 ? '' : 's'}` : ''}. Is this you?
          </span>
          <button
            type="button"
            className="btn small primary"
            disabled={busy === m.mapping_id}
            onClick={() => answer(m.mapping_id, true)}
          >
            Confirm, that’s me
          </button>
          <button
            type="button"
            className="btn small"
            disabled={busy === m.mapping_id}
            onClick={() => answer(m.mapping_id, false)}
          >
            Not me
          </button>
        </div>
      ))}
    </>
  );
}

function ExportSection() {
  const { projects } = useStore();
  const [selected, setSelected] = useState<Record<string, boolean>>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);

  const chosen = projects.filter((p) => selected[p.id]).map((p) => p.id);
  const toggle = (id: string) => setSelected((s) => ({ ...s, [id]: !s[id] }));
  const setAll = (on: boolean) => setSelected(Object.fromEntries(projects.map((p) => [p.id, on])));

  const runExport = async () => {
    if (chosen.length === 0) return;
    setBusy(true);
    setError(null);
    setDone(null);
    try {
      const res = await fetch('/api/imports/export', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', 'X-Client-Op-Id': crypto.randomUUID() },
        body: JSON.stringify({ projects: chosen }),
      });
      if (!res.ok) {
        const body = await res.json().catch(() => null);
        throw new Error((body && body.error) || `Export failed (${res.status})`);
      }
      const blob = await res.blob();
      const cd = res.headers.get('content-disposition') ?? '';
      const m = /filename="([^"]+)"/.exec(cd);
      const name = m ? m[1] : `crewline-projects-${new Date().toISOString().slice(0, 10)}.tar`;
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = name;
      document.body.append(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
      setDone(`Exported ${chosen.length} project${chosen.length === 1 ? '' : 's'} to ${name}.`);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="panel form" aria-labelledby="h-mi-export">
      <h2 id="h-mi-export">Export projects</h2>
      <p className="muted small">
        Write chosen projects, with their tasks, labels, comments, baselines, holidays and full history, into a project
        bundle to merge into another Crewline workspace or server. Passwords, sessions, tokens and calendar links are
        never included.
      </p>
      {projects.length === 0 ? (
        <p className="muted small">No projects in this workspace yet.</p>
      ) : (
        <>
          <div className="row">
            <button type="button" className="btn small" onClick={() => setAll(true)}>Select all</button>
            <button type="button" className="btn small" onClick={() => setAll(false)}>Clear</button>
          </div>
          <ul className="mi-project-list">
            {projects.map((p) => (
              <li key={p.id}>
                <label>
                  <input type="checkbox" checked={!!selected[p.id]} onChange={() => toggle(p.id)} />
                  <Swatch colour={p.colour} />
                  <span className="mono">{p.key}</span>
                  <span className="grow">{p.name}</span>
                  <span className="muted small">{p.tasks} task{p.tasks === 1 ? '' : 's'}</span>
                </label>
              </li>
            ))}
          </ul>
          {error && <p className="error-text" role="alert">{error}</p>}
          {done && <p className="muted small" role="status">{done}</p>}
          <div className="row">
            <button type="button" className="btn primary" disabled={busy || chosen.length === 0} onClick={runExport}>
              {busy ? 'Exporting…' : `Export ${chosen.length || ''} project${chosen.length === 1 ? '' : 's'}`}
            </button>
          </div>
        </>
      )}
    </section>
  );
}

function ImportSection({ onImported }: { onImported: () => void }) {
  const { refresh } = useStore();
  const [preview, setPreview] = useState<Preview | null>(null);
  const [keys, setKeys] = useState<Record<string, string>>({});
  const [emails, setEmails] = useState<Record<string, string>>({});
  const [confirmPlaceholders, setConfirmPlaceholders] = useState(false);
  const [report, setReport] = useState<ImportReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const buildChoices = () => {
    const cleanKeys: Record<string, string> = {};
    for (const [id, k] of Object.entries(keys)) {
      const trimmed = k.trim().toUpperCase();
      if (trimmed) cleanKeys[id] = trimmed;
    }
    const cleanEmails: Record<string, string> = {};
    for (const [id, e] of Object.entries(emails)) {
      const trimmed = e.trim();
      if (trimmed) cleanEmails[id] = trimmed;
    }
    return { keys: cleanKeys, emails: cleanEmails, confirm_placeholders: confirmPlaceholders };
  };

  const onFile = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    setBusy(true);
    setError(null);
    setReport(null);
    setPreview(null);
    setKeys({});
    setEmails({});
    setConfirmPlaceholders(false);
    try {
      const res = await fetch('/api/imports/preview', {
        method: 'POST',
        headers: { 'Content-Type': 'application/octet-stream', 'X-Client-Op-Id': crypto.randomUUID() },
        body: file,
      });
      const data = await res.json().catch(() => null);
      if (!res.ok) throw new Error((data && data.error) || `Preview failed (${res.status})`);
      setPreview(data as Preview);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
      e.target.value = '';
    }
  };

  const refreshPreview = async () => {
    if (!preview) return;
    setBusy(true);
    setError(null);
    try {
      const next = await api.post<Preview>('/api/imports/preview', {
        staged_id: preview.staged_id,
        choices: buildChoices(),
      });
      setPreview(next);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const runImport = async () => {
    if (!preview) return;
    setBusy(true);
    setError(null);
    try {
      const rep = await api.post<ImportReport>('/api/imports', {
        staged_id: preview.staged_id,
        choices: buildChoices(),
      });
      setReport(rep);
      setPreview(null);
      refresh();
      onImported();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const needsConfirm =
    preview &&
    preview.people_without_email.some((p) => !(emails[p.source_user_id] ?? '').trim()) &&
    !confirmPlaceholders;

  return (
    <section className="panel form" aria-labelledby="h-mi-import">
      <h2 id="h-mi-import">Import projects into this workspace</h2>
      <p className="muted small">
        Merge a project bundle into this workspace as one undoable batch. Project keys that clash are renamed cleanly,
        labels and holidays merge by name, and email matches wait for each matched member to confirm.
      </p>
      <label className="field">
        <span>Project bundle file (.tar)</span>
        <input type="file" accept=".tar,.bundle,application/x-tar" disabled={busy} onChange={onFile} />
      </label>

      {error && <p className="error-text" role="alert">{error}</p>}

      {preview && (
        <div className="form" aria-live="polite">
          <dl className="facts">
            <dt>From</dt>
            <dd>
              {preview.source_workspace} ({preview.source_mode})
              {preview.exported_by ? ` · exported by ${preview.exported_by}` : ''} on {when(preview.exported_at)}
            </dd>
            <dt>History</dt>
            <dd>
              {preview.events} event{preview.events === 1 ? '' : 's'}
              {preview.events_dropped > 0 ? ` (${preview.events_dropped} dropped)` : ''} · {preview.labels_merged} label
              {preview.labels_merged === 1 ? '' : 's'} merged · {preview.holidays_merged} holiday
              {preview.holidays_merged === 1 ? '' : 's'} merged ({preview.holidays_new} new)
            </dd>
          </dl>

          <table className="mi-table">
            <thead>
              <tr>
                <th>Project</th>
                <th>Original key</th>
                <th>Key here</th>
                <th>Status</th>
              </tr>
            </thead>
            <tbody>
              {preview.projects.map((p) => (
                <tr key={p.id}>
                  <td>{p.name}</td>
                  <td className="mono">{p.original_key}</td>
                  <td>
                    {p.repeat ? (
                      <span className="mono">{p.key}</span>
                    ) : (
                      <input
                        className="mono mi-key-input"
                        value={keys[p.id] ?? p.key}
                        maxLength={6}
                        aria-label={`Key for ${p.name}`}
                        onChange={(e) => setKeys({ ...keys, [p.id]: e.target.value })}
                      />
                    )}
                  </td>
                  <td>
                    {p.repeat ? (
                      <span className="mi-badge">Repeat import</span>
                    ) : p.renamed ? (
                      <span className="mi-badge renamed">Renamed ({p.original_key} → {p.key})</span>
                    ) : (
                      <span className="mi-badge ok">New</span>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>

          {preview.people_without_email.length > 0 && (
            <fieldset className="field">
              <legend>People without an email</legend>
              <p className="muted small">
                Give an email to match them to a member here (that member will be asked to confirm), or leave them as
                people without sign-in.
              </p>
              <div className="email-grid">
                {preview.people_without_email.map((p) => (
                  <label key={p.source_user_id} className="field">
                    <span>{p.name}</span>
                    <input
                      type="email"
                      placeholder="name@example.com"
                      value={emails[p.source_user_id] ?? ''}
                      onChange={(e) => setEmails({ ...emails, [p.source_user_id]: e.target.value })}
                    />
                  </label>
                ))}
              </div>
              <label className="mv-check">
                <input
                  type="checkbox"
                  checked={confirmPlaceholders}
                  onChange={(e) => setConfirmPlaceholders(e.target.checked)}
                />
                Leave people who still have no email as people without sign-in (placeholders).
              </label>
            </fieldset>
          )}

          {preview.email_matches.length > 0 && (
            <fieldset className="field">
              <legend>Email matches (waiting for member confirmation)</legend>
              <p className="muted small">
                These people match a member here by email. Their tasks and history stay on a placeholder until that
                member confirms the match.
              </p>
              <ul className="mi-project-list">
                {preview.email_matches.map((m) => (
                  <li key={m.source_user_id}>
                    <strong>{m.name}</strong>
                    <span className="muted">({m.email})</span>
                    <span>→ waits for <strong>{m.member_name}</strong></span>
                  </li>
                ))}
              </ul>
            </fieldset>
          )}

          <div className="row">
            <button type="button" className="btn" disabled={busy} onClick={refreshPreview}>
              Check choices
            </button>
            <button type="button" className="btn primary" disabled={busy || !!needsConfirm} onClick={runImport}>
              {busy ? 'Importing…' : 'Import projects'}
            </button>
            <button type="button" className="btn" disabled={busy} onClick={() => setPreview(null)}>
              Cancel
            </button>
          </div>
        </div>
      )}

      {report && (
        <div className="mi-import-card" role="status">
          <div className="mi-import-head">
            <h3>{report.nothing_new ? 'Nothing new to import' : 'Import finished'}</h3>
            {report.import_batch_id && <span className="mono muted small">batch {report.import_batch_id}</span>}
          </div>
          {!report.nothing_new && (
            <>
              <p className="small">
                Imported {report.projects.map((p) => `${p.key} (${p.name})`).join(', ')} · {report.events_imported}{' '}
                history event{report.events_imported === 1 ? '' : 's'}
                {report.labels_merged > 0 ? ` · ${report.labels_merged} label(s) merged` : ''}
                {report.holidays_merged > 0 ? ` · ${report.holidays_merged} holiday(s) merged` : ''}.
              </p>
              {report.people.some((p) => p.status === 'pending') && (
                <p className="muted small">
                  Email matches waiting for member confirmation:{' '}
                  {report.people.filter((p) => p.status === 'pending').map((p) => p.name).join(', ')}.
                </p>
              )}
              {report.people.some((p) => p.status === 'placeholder') && (
                <p className="muted small">
                  People without sign-in:{' '}
                  {report.people.filter((p) => p.status === 'placeholder').map((p) => p.name).join(', ')}. On a team
                  server, you can invite them to claim their tasks in <a {...linkProps('/admin#invites')}>Admin → Invites</a>.
                </p>
              )}
              {report.conflicts.length > 0 && (
                <div className="mi-conflicts">
                  <strong>Kept {report.conflicts.length} local change(s):</strong>
                  <ul>
                    {report.conflicts.map((c, i) => <li key={i}>{conflictSummary(c)}</li>)}
                  </ul>
                </div>
              )}
            </>
          )}
        </div>
      )}
    </section>
  );
}

function PastImportsSection({ reloadKey }: { reloadKey: number }) {
  const { data: imports, error } = useFetch<ImportRecord[]>(`/api/imports?_${reloadKey}`);
  const act = useAct();
  const [asking, setAsking] = useState<{ id: string; conflicts: ImportConflict[] } | null>(null);
  const [busy, setBusy] = useState<string | null>(null);

  const undo = async (id: string, confirm: boolean) => {
    setBusy(id);
    try {
      const out = await act(() => api.post<UndoOutcome>(`/api/imports/${id}/undo`, { confirm }));
      if (!out) return;
      if (out.undone) {
        setAsking(null);
      } else if (out.conflicts.length > 0) {
        setAsking({ id, conflicts: out.conflicts });
      }
    } finally {
      setBusy(null);
    }
  };

  return (
    <section className="panel form" aria-labelledby="h-mi-past">
      <h2 id="h-mi-past">Past imports</h2>
      {error && <p className="error-text" role="alert">{error}</p>}
      {!imports && !error && <p className="muted small">Loading…</p>}
      {imports && imports.length === 0 && <p className="muted small">No project bundles have been imported here yet.</p>}
      {imports && imports.map((rec) => (
        <div key={rec.id} className="mi-import-card">
          <div className="mi-import-head">
            <h3>{rec.source_workspace_name}</h3>
            <span className={`mi-badge${rec.undone_at ? '' : ' ok'}`}>{rec.undone_at ? 'Undone' : 'Active'}</span>
            <span className="muted small">
              Imported {when(rec.imported_at)}
              {rec.imported_by_name ? ` by ${rec.imported_by_name}` : ''}
            </span>
            <span className="push" />
            {!rec.undone_at && (
              <button
                type="button"
                className="btn small danger"
                disabled={busy === rec.id}
                onClick={() => undo(rec.id, false)}
              >
                Undo import
              </button>
            )}
          </div>
          <p className="small">
            Projects:{' '}
            {rec.report.projects.map((p) => (
              <span key={p.id} className="mono" style={{ marginRight: 8 }}>
                {p.renamed ? `${p.original_key}→${p.key}` : p.key}
              </span>
            ))}
            · {rec.report.events_imported} events imported
          </p>
          {rec.people.length > 0 && (
            <p className="muted small">
              People:{' '}
              {rec.people.map((p) => `${p.name} (${p.status})`).join(', ')}
            </p>
          )}
          {asking?.id === rec.id && (
            <div className="mi-conflicts" role="alert">
              <strong>Some values changed here since this import. Nothing was undone yet.</strong>
              <ul>
                {asking.conflicts.map((c, i) => <li key={i}>{conflictSummary(c)}</li>)}
              </ul>
              <div className="row">
                <button type="button" className="btn danger" disabled={busy === rec.id} onClick={() => undo(rec.id, true)}>
                  Undo import anyway
                </button>
                <button type="button" className="btn" onClick={() => setAsking(null)}>Cancel</button>
              </div>
            </div>
          )}
        </div>
      ))}
    </section>
  );
}

export function ProjectsTransferPage() {
  const [reloadKey, setReloadKey] = useState(0);
  return (
    <div className="view mi-view">
      <header className="page-header">
        <h1>Export &amp; import projects</h1>
        <p className="muted small">
          Move chosen projects between a desktop workspace, a desktop host and a team server without replacing existing
          data.
        </p>
      </header>
      <ExportSection />
      <ImportSection onImported={() => setReloadKey((k) => k + 1)} />
      <PastImportsSection reloadKey={reloadKey} />
      <p className="muted small"><a {...linkProps('/settings')}>Back to Settings</a></p>
    </div>
  );
}
