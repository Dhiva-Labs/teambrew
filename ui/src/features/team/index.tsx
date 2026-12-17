// The team slice: people, My Work, Board, audit, notifications, and the
// task page's people and comments.
import './styles.css';
import { NotBuilt, type ProjectViewProps, type TaskSlotProps } from '../slots';

export function PeoplePage() {
  return <NotBuilt what="People" page />;
}

export function MyWorkPage() {
  return <NotBuilt what="My Work" page />;
}

export function BoardView(_props: ProjectViewProps) {
  return <div className="view"><NotBuilt what="Board" /></div>;
}

export function AuditPage() {
  return <NotBuilt what="Audit" page />;
}

export function NotificationsBell() {
  return <span className="muted small not-built">Notifications: not built yet.</span>;
}

/** Assignee and watchers, under the task's fields. */
export function TaskPeople(_props: TaskSlotProps) {
  return <NotBuilt what="Assignee and watchers" />;
}

export function TaskComments(_props: TaskSlotProps) {
  return <NotBuilt what="Comments" />;
}
