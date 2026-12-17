// The schedule slice: timeline, calendar view, portfolio, workload,
// dependencies, slippage and holidays.
import './styles.css';
import { NotBuilt, type ProjectViewProps, type TaskSlotProps } from '../slots';

export function TimelineView(_props: ProjectViewProps) {
  return <div className="view"><NotBuilt what="Timeline" /></div>;
}

export function CalendarView(_props: ProjectViewProps) {
  return <div className="view"><NotBuilt what="Calendar" /></div>;
}

export function PortfolioPage() {
  return <NotBuilt what="Portfolio" page />;
}

export function WorkloadPage() {
  return <NotBuilt what="Workload" page />;
}

export function TaskDependencies(_props: TaskSlotProps) {
  return <NotBuilt what="Dependencies" />;
}

/** On the Reports page. */
export function SlippageReport() {
  return <NotBuilt what="Slippage" />;
}

/** On the Settings page. */
export function HolidaysPanel() {
  return <NotBuilt what="Holidays" />;
}
