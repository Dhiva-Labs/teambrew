// The calendar slice: iCal feeds and the Google Calendar and Google Drive
// cards in Settings -> Connections, the Done report, and export and import.
import './styles.css';
import { DoneReportBody } from './DoneReport';
import { ReportsOverview } from './DoneReportCharts';
import { DeliveredReport } from './DoneReportDelivered';
import { ExportPanelBody } from './ExportPanel';

export { CalendarFeedsCard, GoogleCalendarCard } from './CalendarSettingsPage';
export { DriveBackupsBlock, DriveCard } from './Drive';

/** On the Reports page: the charts, "What we delivered", then Done. */
export function DoneReport() {
  return (
    <>
      <ReportsOverview />
      <DeliveredReport />
      <DoneReportBody />
    </>
  );
}

/** On the Reports page. */
export function ExportPanel() {
  return <ExportPanelBody />;
}
