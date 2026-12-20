// The task page's team blocks: assignee and watchers under the fields, and
// comments above History.
import { useId, useLayoutEffect, useRef, useState } from 'react';
import { api, ApiError, type Task } from '../../api';
import { Avatar } from '../../components/bits';
import { clock, dayHeading, localDay } from '../../format';
import { linkProps } from '../../router';
import { useAct, useFetch, useStore } from '../../store';
import type { TaskSlotProps } from '../slots';
import { Markdown } from './markdown';
import { mentionsToNames, namesToMentions, usePeople } from './people';
import { AskLead, TaskResponsibility } from './responsibility';
import type { Comment, PersonRow } from './types';

/** The assignee picker, shared by the task page and the List (which
 * passes the people in, so its rows don't each fetch them). */
export function AssigneeSelect({ task, label, compact, people }: {
  task: Task;
  label: string;
  compact?: boolean;
  people: { live: PersonRow[]; byId: Map<string, PersonRow> };
}) {
  const { live, byId } = people;
  const act = useAct();
  const { refresh, setError } = useStore();
  // A refused reassignment offers "Ask the lead" instead.
  const [refused, setRefused] = useState<{ to: string | null; why: string } | null>(null);
  const current = task.assignee_id ? byId.get(task.assignee_id) : undefined;
  const assign = async (to: string | null) => {
    try {
      await api.patch<Task>(`/api/tasks/${task.id}`, { assignee_id: to });
      setRefused(null);
      setError(null);
      refresh();
    } catch (e) {
      if (e instanceof ApiError && e.status === 403) setRefused({ to, why: e.message });
      else await act(() => Promise.reject(e));
    }
  };
  return (
    <>
      <select aria-label={label} className={compact ? 'assignee-inline' : undefined} value={task.assignee_id ?? ''}
        disabled={!!task.deleted_at}
        onChange={(e) => assign(e.target.value || null)}>
        <option value="">Unassigned</option>
        {current && !live.some((p) => p.id === current.id) && (
          <option value={current.id}>{current.name} ({current.disabled && !current.deleted_at ? 'disabled' : 'removed'})</option>
        )}
        {live.map((p) => <option key={p.id} value={p.id}>{p.name}{!compact && p.job_title ? ` · ${p.job_title}` : ''}</option>)}
      </select>
      {refused && (
        <AskLead taskId={task.id} kind="assign" payload={{ assignee_id: refused.to }} why={refused.why}
          summary={refused.to ? `Assign to ${byId.get(refused.to)?.name ?? 'them'}` : 'Unassign'}
          onDone={() => setRefused(null)} />
      )}
    </>
  );
}

/** Whether the task's assignee was removed or disabled since: the task
 * stays theirs until someone reassigns it (plan, section 8). */
export function needsReassigning(task: Task, byId: Map<string, PersonRow>): PersonRow | null {
  const p = task.assignee_id ? byId.get(task.assignee_id) : undefined;
  return p && (p.deleted_at || p.disabled) && !task.deleted_at ? p : null;
}

export function ReassignFlag({ task, byId }: { task: Task; byId: Map<string, PersonRow> }) {
  const p = needsReassigning(task, byId);
  if (!p) return null;
  return (
    <span className="pill reassign-pill" title={`${p.name} was ${p.disabled ? 'disabled' : 'removed'}; pick someone else`}>
      Reassign
    </span>
  );
}

export function TaskPeople({ task }: TaskSlotProps) {
  const { app } = useStore();
  const people = usePeople();
  const { live, byId } = people;
  const act = useAct();
  const [adding, setAdding] = useState('');
  const me = app?.me?.id;
  const watching = !!me && task.watchers.includes(me);
  const watch = (user_id: string, on: boolean) =>
    act(() => api.post<Task>(`/api/tasks/${task.id}/watchers`, { user_id, watching: on }));
  const others = live.filter((p) => !task.watchers.includes(p.id));
  const disabled = !!task.deleted_at;

  return (
    <section className="task-people" aria-labelledby="h-people">
      <h2 id="h-people">People</h2>
      <div className="grid">
        <label className="field">
          <span>Assignee</span>
          <AssigneeSelect task={task} label="Assignee" people={people} />
          {needsReassigning(task, byId) && (
            <span className="small reassign-note">
              {needsReassigning(task, byId)?.name} is no longer here. The task stays theirs until you pick someone else.
            </span>
          )}
        </label>
        <div className="field">
          <span id="watchers-label">Watchers</span>
          <ul className="watchers" aria-labelledby="watchers-label">
            {task.watchers.length === 0 && <li className="muted small">Nobody is watching this task.</li>}
            {task.watchers.map((id) => {
              const p = byId.get(id);
              return (
                <li key={id}>
                  <Avatar name={p?.name ?? '?'} colour={p?.colour ?? '#E8D9C4'} size={22} />
                  <span>{p?.name ?? 'Someone removed'}</span>
                  {!disabled && (
                    <button type="button" className="icon-btn" aria-label={`Stop ${p?.name ?? 'them'} watching`}
                      onClick={() => watch(id, false)}>
                      ×
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
          {!disabled && (
            <div className="inline">
              {me && (
                <button type="button" className="btn small" aria-pressed={watching} onClick={() => watch(me, !watching)}>
                  {watching ? 'Stop watching' : 'Watch'}
                </button>
              )}
              {others.length > 0 && (
                <>
                  <label className="sr" htmlFor="add-watcher">Add a watcher</label>
                  <select id="add-watcher" value={adding} onChange={async (e) => {
                    const v = e.target.value;
                    setAdding('');
                    if (v) await watch(v, true);
                  }}>
                    <option value="">Add a watcher…</option>
                    {others.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
                  </select>
                </>
              )}
            </div>
          )}
        </div>
      </div>
      <TaskResponsibility task={task} people={people} />
      {live.length <= 1 && (
        <p className="muted small">
          Only you so far. Add teammates on the <a {...linkProps('/people')}>People</a> page to assign them tasks.
        </p>
      )}
    </section>
  );
}

/** "@" plus what was typed after it, right before the caret. */
function mentionQuery(text: string, caret: number): { start: number; q: string } | null {
  const before = text.slice(0, caret);
  // A name of up to three words.
  const m = /(^|\s)@([^\s@<>]{0,30}(?: [^\s@<>]{0,30}){0,2})$/.exec(before);
  if (!m) return null;
  return { start: caret - m[2].length - 1, q: m[2].toLowerCase() };
}

/** A textarea that offers people after "@". */
function MentionBox({ value, onChange, people, label, id, onSubmit }: {
  value: string;
  onChange: (v: string) => void;
  people: PersonRow[];
  label: string;
  id: string;
  onSubmit: () => void;
}) {
  const ref = useRef<HTMLTextAreaElement>(null);
  const [query, setQuery] = useState<{ start: number; q: string } | null>(null);
  const [active, setActive] = useState(0);
  const listId = useId();
  // Exact names first, then names that start with what was typed.
  const rank = (name: string) => (name === query?.q ? 0 : name.startsWith(query?.q ?? '') ? 1 : 2);
  const matches = query
    ? people
        .filter((p) => p.name.toLowerCase().includes(query.q))
        .sort((a, b) => rank(a.name.toLowerCase()) - rank(b.name.toLowerCase()))
        .slice(0, 6)
    : [];
  const open = matches.length > 0;

  const update = (v: string, caret: number) => {
    onChange(v);
    setQuery(mentionQuery(v, caret));
    setActive(0);
  };
  // Where the caret goes once a picked name is in the text.
  const caretAfter = useRef<number | null>(null);
  useLayoutEffect(() => {
    if (caretAfter.current !== null && ref.current) {
      ref.current.focus();
      ref.current.setSelectionRange(caretAfter.current, caretAfter.current);
      caretAfter.current = null;
    }
  }, [value]);
  const pick = (p: PersonRow) => {
    if (!query || !ref.current) return;
    const caret = ref.current.selectionStart;
    const next = `${value.slice(0, query.start)}@${p.name} ${value.slice(caret)}`;
    caretAfter.current = query.start + p.name.length + 2;
    onChange(next);
    setQuery(null);
  };

  return (
    <div className="mention-box">
      <textarea id={id} ref={ref} rows={3} value={value} placeholder="Type @ to mention someone. **bold**, *italic*, `code`, [links](https://…) and - lists work."
        aria-label={label} role="combobox" aria-expanded={open} aria-controls={listId} aria-autocomplete="list"
        aria-activedescendant={open ? `${listId}-${active}` : undefined}
        onChange={(e) => update(e.target.value, e.target.selectionStart)}
        onKeyDown={(e) => {
          if (open) {
            if (e.key === 'ArrowDown') setActive((a) => (a + 1) % matches.length);
            else if (e.key === 'ArrowUp') setActive((a) => (a - 1 + matches.length) % matches.length);
            else if (e.key === 'Enter' || e.key === 'Tab') pick(matches[active]);
            else if (e.key === 'Escape') setQuery(null);
            else return;
            e.preventDefault();
            e.stopPropagation();
          } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
            e.preventDefault();
            onSubmit();
          }
        }}
        onBlur={() => setTimeout(() => setQuery(null), 150)} />
      <ul id={listId} role="listbox" className="mention-list" hidden={!open} aria-label="People to mention">
        {matches.map((p, i) => (
          <li key={p.id} id={`${listId}-${i}`} role="option" aria-selected={i === active}
            onMouseDown={(e) => {
              e.preventDefault();
              pick(p);
            }}>
            <Avatar name={p.name} colour={p.colour} size={20} />
            {p.name}
          </li>
        ))}
      </ul>
    </div>
  );
}

function when(at: string): string {
  const h = dayHeading(localDay(at));
  return `${h.rel || h.date} ${clock(at)}`;
}

function CommentItem({ c, byId, live, me }: { c: Comment; byId: Map<string, PersonRow>; live: PersonRow[]; me?: string }) {
  const act = useAct();
  const [editing, setEditing] = useState<string | null>(null);
  const mention = (id: string) => byId.get(id)?.name ?? 'someone';
  const mine = !!me && c.author_id === me;
  return (
    <li className="comment">
      <Avatar name={c.author_name ?? '?'} colour={c.author_colour ?? '#E8D9C4'} size={28} />
      <div className="comment-body">
        <div className="comment-head">
          <span className="name">{c.author_name ?? 'Someone'}</span>
          <span className="muted small" title={new Date(c.created_at).toString()}>{when(c.created_at)}</span>
          {c.updated_at !== c.created_at && <span className="muted small">(edited)</span>}
          {mine && editing === null && (
            <span className="push inline">
              <button type="button" className="link-btn" onClick={() => setEditing(mentionsToNames(c.body, byId))}>Edit</button>
              <button type="button" className="link-btn" onClick={() => act(() => api.del(`/api/team/comments/${c.id}`))}>Delete</button>
            </span>
          )}
        </div>
        {editing === null ? (
          <Markdown src={c.body} mention={mention} />
        ) : (
          <form className="comment-form" onSubmit={async (e) => {
            e.preventDefault();
            const ok = await act(() => api.patch(`/api/team/comments/${c.id}`, { body: namesToMentions(editing, live) }));
            if (ok) setEditing(null);
          }}>
            <MentionBox id={`edit-${c.id}`} label="Edit comment" value={editing} onChange={setEditing} people={live}
              onSubmit={() => {}} />
            <div className="row end">
              <button type="button" className="btn" onClick={() => setEditing(null)}>Cancel</button>
              <button type="submit" className="btn primary">Save</button>
            </div>
          </form>
        )}
      </div>
    </li>
  );
}

export function TaskComments({ task }: TaskSlotProps) {
  const { app } = useStore();
  const { data } = useFetch<Comment[]>(`/api/tasks/${task.id}/comments`);
  const { live, byId } = usePeople();
  const act = useAct();
  const [text, setText] = useState('');
  const comments = data ?? [];
  const send = async () => {
    if (!text.trim()) return;
    const ok = await act(() => api.post(`/api/tasks/${task.id}/comments`, { body: namesToMentions(text, live) }));
    if (ok) setText('');
  };
  return (
    <section className="comments" aria-labelledby="h-comments">
      <h2 id="h-comments">
        Comments <span className="muted count">{comments.length}</span>
      </h2>
      {comments.length > 0 ? (
        <ol className="comment-list panel">
          {comments.map((c) => <CommentItem key={c.id} c={c} byId={byId} live={live} me={app?.me?.id} />)}
        </ol>
      ) : (
        <p className="muted small">No comments yet.</p>
      )}
      {!task.deleted_at && (
        <form className="comment-form" onSubmit={(e) => {
          e.preventDefault();
          send();
        }}>
          <label htmlFor="new-comment" className="strong-label">Add a comment</label>
          <MentionBox id="new-comment" label="Add a comment" value={text} onChange={setText} people={live} onSubmit={send} />
          <div className="row end">
            <span className="muted small">Ctrl+Enter to send</span>
            <button type="submit" className="btn primary" disabled={!text.trim()}>Comment</button>
          </div>
        </form>
      )}
    </section>
  );
}
