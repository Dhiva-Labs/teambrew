import type { Project } from '../api';
import { EventLog } from '../features/team/audit';

/** The project's Activity feed: every event with this project's id, with
 * the log's filters, revert and export. */
export function ActivityView({ project }: { project: Project }) {
  return (
    <div className="view">
      <p className="muted small">
        Every change to this project, newest first. A task moved between projects shows here and in the other
        project's feed. Numbers are each event's place in the log.
      </p>
      <EventLog project={project} />
    </div>
  );
}
