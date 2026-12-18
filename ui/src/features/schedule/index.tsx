// The schedule slice: timeline, calendar view, portfolio, workload,
// dependencies, slippage and holidays.
import './styles.css';
import type { ProjectViewProps, TaskSlotProps } from '../slots';
import { CalendarView as Calendar } from './Calendar';
import { Portfolio, Workload } from './Pages';
import { Dependencies, Holidays, Slippage } from './Panels';
import { TimelineView as Timeline } from './Timeline';

export function TimelineView(props: ProjectViewProps) {
  return <Timeline {...props} />;
}

export function CalendarView(props: ProjectViewProps) {
  return <Calendar {...props} />;
}

export function PortfolioPage() {
  return <Portfolio />;
}

export function WorkloadPage() {
  return <Workload />;
}

export function TaskDependencies(props: TaskSlotProps) {
  return <Dependencies {...props} />;
}

/** On the Reports page. */
export function SlippageReport() {
  return <Slippage />;
}

/** On the Settings page. */
export function HolidaysPanel() {
  return <Holidays />;
}
