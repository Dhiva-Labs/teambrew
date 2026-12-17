import { DoneReport, ExportPanel } from '../features/calendar';
import { SlippageReport } from '../features/schedule';

/** Reports: what got done (calendar), what slipped (schedule), and export
 * and import (calendar). Each part brings its own heading. */
export function ReportsPage() {
  return (
    <div className="view">
      <header className="page-header"><h1>Reports</h1></header>
      <DoneReport />
      <SlippageReport />
      <ExportPanel />
    </div>
  );
}
