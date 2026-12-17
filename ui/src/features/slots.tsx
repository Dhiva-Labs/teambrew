// Shared by the six slices (docs/dev/SLICES.md): the props each slot gets,
// and the note a slot shows until its slice builds it. Each slice owns only
// its own features/<slice>/ folder; this file changes only by agreement.
import type { Project, Task } from '../api';

/** A project view: Board, Timeline, Calendar. */
export type ProjectViewProps = { project: Project };

/** A block on the task page: people, dependencies, comments. */
export type TaskSlotProps = { task: Task; project: Project };

/** The placeholder for a part not built yet: a page with its title, or a
 * one-line note inside another page. */
export function NotBuilt({ what, page }: { what: string; page?: boolean }) {
  if (page) {
    return (
      <div className="view">
        <header className="page-header"><h1>{what}</h1></header>
        <p className="muted small not-built">Not built yet.</p>
      </div>
    );
  }
  return <p className="muted small not-built">{what}: not built yet.</p>;
}
