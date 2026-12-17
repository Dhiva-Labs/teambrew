// The calendar slice: iCal feeds and Google Calendar settings, the Done
// report, and export and import.
import './styles.css';
import { CalendarSettingsPageBody } from './CalendarSettingsPage';
import { DoneReportBody } from './DoneReport';
import { ExportPanelBody } from './ExportPanel';

export function CalendarSettingsPage() {
  return <CalendarSettingsPageBody />;
}

/** On the Reports page. */
export function DoneReport() {
  return <DoneReportBody />;
}

/** On the Reports page. */
export function ExportPanel() {
  return <ExportPanelBody />;
}
