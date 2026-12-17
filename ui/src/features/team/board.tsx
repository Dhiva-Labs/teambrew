// The Board: a column per status. Drag a card to another column or another
// place; or, with a card focused, Shift + arrow keys do the same.
import { useEffect, useMemo, useRef, useState } from 'react';
import { api, type Label, type Task } from '../../api';
import { Avatar, LabelChip } from '../../components/bits';
import { shortDate } from '../../format';
import { linkProps, navigate } from '../../router';
import { useAct, useFetch, useStore } from '../../store';
import type { ProjectViewProps } from '../slots';
import { TaskFilters, matches, useTaskFilters } from './filters';
import { usePeople } from './people';
import { ReassignFlag, needsReassigning } from './taskblocks';

function order(a: Task, b: Task): number {
  if (a.sort_key !== b.sort_key) return a.sort_key < b.sort_key ? -1 : 1;
  return a.number - b.number;
}

export function BoardView({ project }: ProjectViewProps) {
  const { data: tasks } = useFetch<Task[]>(`/api/projects/${project.id}/tasks`);
  const { data: labels } = useFetch<Label[]>(`/api/projects/${project.id}/labels`);
  const { byId, live: people } = usePeople();
  const { app } = useStore();
  const filters = useTaskFilters(project.id);
  const { f, filtering } = filters;
  const act = useAct();
  const [dragId, setDragId] = useState<string | null>(null);
  const [drop, setDrop] = useState<{ status: string; index: number } | null>(null);
  const [said, setSaid] = useState('');
  const focusNext = useRef<string | null>(null);
  const board = useRef<HTMLDivElement>(null);

  const labelMap = useMemo(() => new Map((labels ?? []).map((l) => [l.id, l])), [labels]);
  const keyOf = useMemo(() => new Map((tasks ?? []).map((t) => [t.id, t.key])), [tasks]);
  const columns = useMemo(() => {
    const known = new Set(project.statuses.map((s) => s.id));
    // The columns are the statuses, so a status filter doesn't apply here.
    const shown = (tasks ?? []).filter((t) => matches(t, { ...f, status: '' }, app?.me?.id));
    return project.statuses.map((s, i) => ({
      s,
      cards: shown.filter((t) => t.status === s.id || (i === 0 && !known.has(t.status))).sort(order),
    }));
  }, [tasks, project.statuses, f, app?.me?.id]);

  useEffect(() => {
    const id = focusNext.current;
    if (!id) return;
    const el = board.current?.querySelector<HTMLElement>(`[data-id="${id}"]`);
    if (el) {
      el.focus();
      focusNext.current = null;
    }
  }, [tasks]);

  const place = async (task: Task, col: number, index: number) => {
    const target = columns[col];
    const rest = target.cards.filter((c) => c.id !== task.id);
    const at = Math.max(0, Math.min(index, rest.length));
    const after = rest[at - 1]?.id;
    const before = after ? undefined : rest[at]?.id;
    if (target.s.id === task.status) {
      const cur = target.cards.findIndex((c) => c.id === task.id);
      if (cur === at) return;
    }
    focusNext.current = task.id;
    const ok = await act(() =>
      api.post<Task>(`/api/team/board/${task.id}/place`, { status: target.s.id, after: after ?? null, before: before ?? null }),
    );
    if (ok) setSaid(`Moved ${task.key} to ${target.s.name}, position ${at + 1} of ${rest.length + 1}.`);
  };

  const onKey = (e: React.KeyboardEvent, task: Task, col: number, index: number) => {
    if (e.target !== e.currentTarget) return;
    if (e.key === 'Enter') {
      navigate(`/t/${task.key}`);
      e.preventDefault();
      return;
    }
    if (!e.shiftKey) return;
    if (e.key === 'ArrowLeft' && col > 0) place(task, col - 1, columns[col - 1].cards.length);
    else if (e.key === 'ArrowRight' && col < columns.length - 1) place(task, col + 1, columns[col + 1].cards.length);
    else if (e.key === 'ArrowUp' && index > 0) place(task, col, index - 1);
    else if (e.key === 'ArrowDown' && index < columns[col].cards.length - 1) place(task, col, index + 1);
    else return;
    e.preventDefault();
  };

  const overIndex = (e: React.DragEvent, list: HTMLElement) => {
    const cards = [...list.querySelectorAll<HTMLElement>('[data-id]')].filter((c) => c.dataset.id !== dragId);
    const i = cards.findIndex((c) => {
      const r = c.getBoundingClientRect();
      return e.clientY < r.top + r.height / 2;
    });
    return i === -1 ? cards.length : i;
  };

  const total = (tasks ?? []).length;
  const now = new Date();
  const today = `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}-${String(now.getDate()).padStart(2, '0')}`;
  return (
    <div className="view board-view">
      <p className="muted small">
        Drag a card to change its status or its place. From the keyboard: Tab to a card, then Shift + Left or Right moves
        it to another column, Shift + Up or Down moves it within its column, and Enter opens it.
      </p>
      <TaskFilters filters={filters} project={project} people={people} labels={labels ?? []} me={app?.me?.id} showStatus={false} />
      {filtering && (
        <p className="muted small">
          Showing {columns.reduce((n, c) => n + c.cards.length, 0)} of {(tasks ?? []).length} tasks. Moving a card places
          it among the cards shown.
        </p>
      )}
      <div className="sr" role="status" aria-live="polite">{said}</div>
      <div className="board" ref={board}>
        {columns.map(({ s, cards }, col) => (
          <section key={s.id} className={`board-col${drop?.status === s.id ? ' over' : ''}`} aria-labelledby={`col-${s.id}`}
            onDragOver={(e) => {
              if (!dragId) return;
              e.preventDefault();
              const list = e.currentTarget.querySelector<HTMLElement>('ol');
              if (list) setDrop({ status: s.id, index: overIndex(e, list) });
            }}
            onDragLeave={(e) => {
              if (!e.currentTarget.contains(e.relatedTarget as Node)) setDrop(null);
            }}
            onDrop={(e) => {
              e.preventDefault();
              const t = (tasks ?? []).find((x) => x.id === dragId);
              const list = e.currentTarget.querySelector<HTMLElement>('ol');
              const index = list ? overIndex(e, list) : cards.length;
              setDrop(null);
              setDragId(null);
              if (t) place(t, col, index);
            }}>
            <h2 id={`col-${s.id}`} className="board-col-head">
              {s.name} <span className="count-pill">{cards.length}</span>
            </h2>
            <ol className="board-cards" aria-labelledby={`col-${s.id}`}>
              {cards.map((t, i) => {
                const who = t.assignee_id ? byId.get(t.assignee_id) : undefined;
                return (
                  <li key={t.id} data-id={t.id} tabIndex={0} draggable className={`card${dragId === t.id ? ' dragging' : ''}`}
                    aria-label={`${t.key} ${t.title}, ${s.name}, ${i + 1} of ${cards.length}`}
                    aria-describedby="board-help"
                    onDragStart={(e) => {
                      e.dataTransfer.setData('text/plain', t.id);
                      e.dataTransfer.effectAllowed = 'move';
                      setDragId(t.id);
                    }}
                    onDragEnd={() => {
                      setDragId(null);
                      setDrop(null);
                    }}
                    onKeyDown={(e) => onKey(e, t, col, i)}>
                    {drop?.status === s.id && drop.index === i && dragId !== t.id && <span className="drop-line" aria-hidden="true" />}
                    <div className="card-top">
                      <span className="mono muted small">{t.key}</span>
                      {t.parent_id && keyOf.get(t.parent_id) && (
                        <span className="muted small">↳ {keyOf.get(t.parent_id)}</span>
                      )}
                      {t.milestone && <span className="diamond" aria-label="Milestone" />}
                      <span className="push" />
                      {who && (
                        <span title={`Assigned to ${who.name}`}>
                          <Avatar name={who.name} colour={who.colour} size={22} />
                          <span className="sr">Assigned to {who.name}</span>
                        </span>
                      )}
                    </div>
                    <a {...linkProps(`/t/${t.key}`)} className="card-title" draggable={false}>{t.title}</a>
                    {(t.labels.length > 0 || t.deadline || needsReassigning(t, byId)) && (
                      <div className="card-meta">
                        {t.labels.map((id) => {
                          const l = labelMap.get(id);
                          return l ? <LabelChip key={id} name={l.name} colour={l.colour} /> : null;
                        })}
                        {t.deadline && (
                          <span className="deadline small"><span aria-hidden="true" className="deadline-mark" />Due {shortDate(t.deadline)}</span>
                        )}
                        {t.deadline && t.deadline < today && s.category !== 'done' && (
                          <span className="ap ap-late small">Overdue</span>
                        )}
                        <ReassignFlag task={t} byId={byId} />
                      </div>
                    )}
                  </li>
                );
              })}
              {drop?.status === s.id && drop.index >= cards.filter((c) => c.id !== dragId).length && (
                <li className="drop-line end" aria-hidden="true" />
              )}
              {cards.length === 0 && (
                <li className="board-empty muted small">
                  {filtering ? 'No matching tasks here.' : 'No tasks here.'} Drop a card to move it.
                </li>
              )}
            </ol>
          </section>
        ))}
      </div>
      <p id="board-help" className="sr">Shift and arrow keys move this card; Enter opens it.</p>
      {tasks && total === 0 && <p className="muted">No tasks yet. Add them from the List.</p>}
    </div>
  );
}
