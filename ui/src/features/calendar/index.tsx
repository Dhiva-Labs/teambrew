// The calendar slice: iCal feeds and the Google Calendar and Google Drive
// cards in Settings -> Connections, the Done report, and export and import.
import './styles.css';
import { DoneReportBody } from './DoneReport';
import { ExportPanelBody } from './ExportPanel';

export { CalendarFeedsCard, GoogleCalendarCard } from './CalendarSettingsPage';
export { DriveBackupsBlock, DriveCard } from './Drive';

/** On the Reports page. */
export function DoneReport() {
  return <DoneReportBody />;
}

/** On the Reports page. */
export function ExportPanel() {
  return <ExportPanelBody />;
}
