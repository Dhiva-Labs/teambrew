---
title: Reports and exports
summary: Charts, the What we delivered report, the Done report, slippage, Portfolio and Workload, and getting your data out as CSV, JSON or PDF.
group: Planning
keywords: report, chart, charts, delivered, what we delivered, present, meeting, burn-up, throughput, done report, weekly, export, csv, json, pdf, print, import, portfolio, workload, slippage, year end, drive, download, can see, restricted
---
## The Reports page

[Reports](/reports) has these parts, in this order:

1. **Overview**: charts for a period. See below.
2. **What we delivered**: the report for a year-end or quarterly meeting. See below.
3. **Done**: what finished in a period, and what's still open. Pick **This week**, **Last week**, **This month** or a **Custom range**, and group by project or assignee. Each finished task shows its planned end, deadline and finish, so late work stands out.
4. **Slippage**: drift against a baseline. See [Baselines and slippage](help:baselines-and-slippage).
5. **Export and import**: your tasks and workspace as files.

## The charts

Pick **Last 4 weeks**, **Last 12 weeks**, **This quarter**, **This year** or a **Custom range**, and filter by project, person, team or **Reports to**. The Overview shows:

- tasks finished per week, split into on time, late and no date;
- on time against late, with the average days late;
- **Burn-up** for each project against its latest baseline (dashed), by tasks or by estimated hours;
- planned hours against capacity for the next 8 weeks, one small chart per person, with weeks over capacity marked;
- **Slippage by project**: baseline end, planned end and actual finish on one date line.

Every chart has a legend and a note on each point. Tab to a chart and use the arrow keys, [[Home]] and [[End]] to move between points. **Show table** shows the same numbers as a table.

## What we delivered

Pick **This year**, **Last year**, **A quarter** or a **Custom range**, and filter by project, person, team or **Reports to** if you like. It shows the totals, the on-time rate, average days late, milestones hit out of those planned, the charts, a table by project or by person, the milestones, and the 10 biggest slips with each task's latest comment.

- **Present** opens it full screen, one chart per slide. Move with the arrow keys, [[PageUp]] and [[PageDown]], [[Home]] and [[End]]; [[Esc]] leaves.
- **Print or save as PDF** prints just this report.
- **Download CSV** and **Download page** save it as files. The page keeps its charts and opens in any browser.
- With Google Drive connected, **Save report to Google Drive** and **Save report CSV to Google Drive**.

> **Tip:** For the year-end meeting, pick **Last year**, check the biggest slips, then press **Present**.

On a team server, a lead sees the projects they lead and a manager the people who report to them; owners and admins see everything. An owner or admin can give someone their own **What they can see**: their own work, the projects they lead, their reports, both, or the whole workspace, with Reports & charts, Workload, the audit log and exports each on or off. See [Roles and permissions](help:roles-and-permissions).

## Share a report

From the Done report:

- **Print or save as PDF** opens a page that prints cleanly. Choose "Save as PDF" in the print dialog.
- **Download CSV** for a spreadsheet.
- With Google Drive connected, **Save CSV to Google Drive** and **Save page to Google Drive**. You can also have last week's report saved to Drive every Monday. See [Google Calendar and Drive](help:google-calendar-and-drive).

> **Tip:** For a weekly update, pick **Last week**, group by project, and print it. That's your status report.

## Export

- **Download tasks CSV**: the tasks of one project or all of them, with a status filter.
- **Download JSON**: the whole workspace as JSON, for owners and admins.
- On a team server, someone whose **What they can see** has **Exports** off downloads none of these, and nothing is saved to Google Drive for them. With it on, report downloads count what their Reports count.
- **Export projects** (in [Settings → Backups & data](/settings/backups)): one or more projects as a file another Teambrew workspace can import, with their history.

## Import

- **Import tasks from CSV**: choose the file, then match its columns to Teambrew's fields (**Goes into**), check the first values, and pick the project. The whole import is one change, so **Undo this import** takes it back.
- **Import projects** (in [Settings → Backups & data](/settings/backups)): bring in projects exported from another workspace. People are matched by email; you confirm each match, and a project key that's already used gets renamed.

## Portfolio and Workload

- [Portfolio](/portfolio) shows every project's health, lead, progress, planned window, late tasks and next milestone.
- [Workload](/workload) shows each person's estimated hours per week against their capacity (working days times hours per day). Over-allocated weeks are marked.
