// Export and import on Reports: tasks as CSV, the whole workspace as JSON,
// and tasks from a CSV file into a project, with a preview and the columns
// matched to fields. An import is one change, so it can be undone as one.
import { useState } from 'react';
import { api, ApiError, type Person } from '../../api';
import { linkProps } from '../../router';
import { useFetch, useStore } from '../../store';
import { DownloadButton } from './DownloadButton';
import { ReportsSavedFiles, SaveToDrive } from './Drive';
import { IMPORT_FIELD_NAMES, type ImportPreview, type ImportResult, qs } from './types';

/** The server takes request bodies up to 1 MB. */
const MAX_FILE = 900 * 1024;

function TasksCsv() {
  const { projects } = useStore();
  const { data: people } = useFetch<Person[]>('/api/calendar/people');
  const [f, setF] = useState({ project: '', status: '', assignee: '', from: '', to: '' });
  const live = projects.filter((p) => !p.deleted_at);
  return (
    <div className="cal-block" role="group" aria-labelledby="h-tasks-csv">
      <h3 id="h-tasks-csv">Tasks as CSV</h3>
      <p className="muted small cal-text">For a spreadsheet. Choose which tasks; leave a filter empty for all.</p>
      <div className="grid cal-filters">
        <label className="field">
          <span>Project</span>
          <select value={f.project} onChange={(e) => setF({ ...f, project: e.target.value })}>
            <option value="">All projects</option>
            {live.map((p) => <option key={p.id} value={p.key}>{p.key} {p.name}</option>)}
          </select>
        </label>
        <label className="field">
          <span>Status</span>
          <select value={f.status} onChange={(e) => setF({ ...f, status: e.target.value })}>
            <option value="">Any status</option>
            <option value="open">Open (not done)</option>
            <option value="todo">Not started</option>
            <option value="active">In progress</option>
            <option value="done">Done</option>
          </select>
        </label>
        <label className="field">
          <span>Assignee</span>
          <select value={f.assignee} onChange={(e) => setF({ ...f, assignee: e.target.value })}>
            <option value="">Anyone</option>
            <option value="none">Nobody assigned</option>
            {(people ?? []).map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
          </select>
        </label>
        <label className="field">
          <span>Dates from</span>
          <input type="date" value={f.from} onChange={(e) => setF({ ...f, from: e.target.value })} />
        </label>
        <label className="field">
          <span>Dates to</span>
          <input type="date" value={f.to} onChange={(e) => setF({ ...f, to: e.target.value })} />
        </label>
      </div>
      <div className="row">
        <DownloadButton className="btn primary" path={`/api/calendar/export/tasks.csv${qs(f)}`}>Download tasks CSV</DownloadButton>
        <SaveToDrive body={{ what: 'tasks_csv', filter: Object.fromEntries(Object.entries(f).filter(([, v]) => v)) }} />
      </div>
    </div>
  );
}

function WorkspaceJson() {
  return (
    <div className="cal-block" role="group" aria-labelledby="h-json">
      <h3 id="h-json">The whole workspace as JSON</h3>
      <p className="muted small cal-text">
        Every project, task, label and person, with the full history of changes. Passwords, sign-ins, tokens,
        calendar links and Google connections are never in it.
      </p>
      <div className="row">
        <DownloadButton path="/api/calendar/export/workspace.json">Download JSON</DownloadButton>
        <SaveToDrive body={{ what: 'workspace_json' }} />
      </div>
    </div>
  );
}

function CsvImport() {
  const { projects, refresh, setError } = useStore();
  const live = projects.filter((p) => !p.deleted_at);
  const [project, setProject] = useState('');
  const [csv, setCsv] = useState<string | null>(null);
  const [fileName, setFileName] = useState('');
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [mapping, setMapping] = useState<(string | null)[]>([]);
  const [result, setResult] = useState<ImportResult | null>(null);
  const [busy, setBusy] = useState(false);
  const [undo, setUndo] = useState<string | null>(null);

  const load = async (text: string, proj: string, map?: (string | null)[]) => {
    if (!proj) return;
    try {
      const p = await api.post<ImportPreview>('/api/calendar/import/preview', { project: proj, csv: text, mapping: map ?? null });
      setPreview(p);
      setMapping(p.mapping);
      setError(null);
    } catch (e) {
      setPreview(null);
      setError(e instanceof Error ? e.message : String(e));
    }
  };
  const choose = async (file: File | undefined) => {
    setResult(null);
    setUndo(null);
    setPreview(null);
    if (!file) return;
    setFileName(file.name);
    if (file.size > MAX_FILE) {
      setCsv(null);
      setError('This file is larger than the 1 MB one import takes. Split it into smaller files.');
      return;
    }
    const text = await file.text();
    setCsv(text);
    await load(text, project);
  };
  const remap = (i: number, field: string) => {
    const next = mapping.map((m, j) => (j === i ? field || null : m === field && field ? null : m));
    setMapping(next);
    if (csv) load(csv, project, next);
  };
  const run = async () => {
    if (!csv || !preview) return;
    setBusy(true);
    try {
      const r = await api.post<ImportResult>('/api/calendar/import', { project, csv, mapping });
      setResult(r);
      setPreview(null);
      setCsv(null);
      setError(null);
      refresh();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  const undoImport = async () => {
    if (!result?.event_id) return;
    try {
      // The team slice's revert: the whole batch, as one new change. With
      // confirm false, nothing is written if a task changed since.
      const r = await api.post<{ reverted: boolean; conflicts: unknown[] }>(`/api/events/${result.event_id}/revert`, { batch: true, confirm: false });
      setUndo(r.reverted ? 'The import was undone.' : "Some of these tasks changed since the import. Undo it from the project's Activity, where the changes are listed.");
      refresh();
    } catch (e) {
      setUndo(
        e instanceof ApiError
          ? `It could not be undone: ${e.message}`
          : "Undo isn't available in this build yet. Delete the imported tasks from the project's List instead.",
      );
    }
  };
  const key = live.find((p) => p.id === project)?.key;
  return (
    <div className="cal-block" role="group" aria-labelledby="h-import">
      <h3 id="h-import">Import tasks from CSV</h3>
      <p className="muted small cal-text">
        The first row names the columns. Teambrew matches them to task fields; check the match before importing.
        Dates are YYYY-MM-DD. The whole file goes in as one change, so it can be undone as one.
      </p>
      <div className="grid">
        <label className="field">
          <span>Into project</span>
          <select value={project} onChange={(e) => { setProject(e.target.value); if (csv) load(csv, e.target.value); }}>
            <option value="">Choose a project</option>
            {live.map((p) => <option key={p.id} value={p.id}>{p.key} {p.name}</option>)}
          </select>
        </label>
        <label className="field">
          <span>CSV file (up to 1 MB)</span>
          <input type="file" accept=".csv,text/csv" disabled={!project} onChange={(e) => choose(e.target.files?.[0])} />
        </label>
      </div>
      {!project && <p className="muted small cal-text">Choose a project first.</p>}
      {preview && (
        <div className="cal-preview">
          <p className="small">
            <strong>{fileName}</strong>: {preview.rows} row{preview.rows === 1 ? '' : 's'}.{' '}
            {preview.has_title
              ? `${preview.ready} ready to import${preview.problem_count ? `, ${preview.problem_count} with problems (skipped)` : ''}.`
              : 'Choose which column holds the title.'}
          </p>
          <div className="table-wrap">
            <table className="tasks cal-map">
              <thead>
                <tr>
                  <th scope="col">Column</th>
                  <th scope="col">Goes into</th>
                  <th scope="col">First values</th>
                </tr>
              </thead>
              <tbody>
                {preview.headers.map((h, i) => (
                  <tr key={i}>
                    <th scope="row">{h || <span className="muted">(no name)</span>}</th>
                    <td>
                      <label className="select">
                        <span className="sr">Field for column {h}</span>
                        <select value={mapping[i] ?? ''} onChange={(e) => remap(i, e.target.value)}>
                          <option value="">Don't import</option>
                          {preview.fields.map((fld) => <option key={fld} value={fld}>{IMPORT_FIELD_NAMES[fld] ?? fld}</option>)}
                        </select>
                      </label>
                    </td>
                    <td className="muted small cal-sample">
                      {preview.sample.map((r) => r[i]).filter(Boolean).slice(0, 3).join(' · ')}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {preview.problems.length > 0 && (
            <ul className="cal-problems small" aria-label="Rows with problems">
              {preview.problems.map((p) => <li key={p.row}>Row {p.row}: {p.message}</li>)}
              {preview.problem_count > preview.problems.length && <li>and {preview.problem_count - preview.problems.length} more</li>}
            </ul>
          )}
          {preview.too_many && <p className="error-text">One import takes at most {preview.max_rows} rows.</p>}
          <div className="row">
            <button type="button" className="btn primary" disabled={busy || !preview.has_title || preview.ready === 0 || preview.too_many} onClick={run}>
              Import {preview.ready} task{preview.ready === 1 ? '' : 's'}
            </button>
            <button type="button" className="btn" onClick={() => { setPreview(null); setCsv(null); }}>Cancel</button>
          </div>
        </div>
      )}
      {result && (
        <div className="cal-done" role="status">
          <p>
            Imported {result.created} task{result.created === 1 ? '' : 's'} into{' '}
            {key ? <a {...linkProps(`/p/${key}`)}>{key}</a> : 'the project'} as one change.
            {result.skipped.length > 0 && ` ${result.skipped.length} row${result.skipped.length === 1 ? ' was' : 's were'} skipped.`}
          </p>
          {result.skipped.length > 0 && (
            <ul className="cal-problems small">
              {result.skipped.slice(0, 20).map((p) => <li key={p.row}>Row {p.row}: {p.message}</li>)}
            </ul>
          )}
          <div className="row">
            {result.event_id && <button type="button" className="btn small" onClick={undoImport}>Undo this import</button>}
            {undo && <span className="small" role="status">{undo}</span>}
          </div>
        </div>
      )}
    </div>
  );
}

export function ExportPanelBody() {
  return (
    <section className="panel form cal-export" aria-labelledby="h-export">
      <h2 id="h-export">Export and import</h2>
      <TasksCsv />
      <WorkspaceJson />
      <CsvImport />
      <ReportsSavedFiles />
    </section>
  );
}
