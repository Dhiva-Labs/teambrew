import type { Project } from '../api';
import { PROJECT_STATUS_NAMES } from '../format';
import { linkProps, type ProjectTab } from '../router';
import { Swatch } from './bits';
import { ProjectLead } from '../features/team';

export type Tab = ProjectTab;

export function ProjectHeader({ project, tab }: { project: Project; tab: Tab }) {
  const tabs: [Tab, string, string][] = [
    ['list', 'List', `/p/${project.key}`],
    ['board', 'Board', `/p/${project.key}/board`],
    ['timeline', 'Timeline', `/p/${project.key}/timeline`],
    ['calendar', 'Calendar', `/p/${project.key}/calendar`],
    ['activity', 'Activity', `/p/${project.key}/activity`],
    ['project-settings', 'Settings', `/p/${project.key}/settings`],
  ];
  return (
    <header className="project-header">
      <div className="title-row">
        <Swatch colour={project.colour} size={14} />
        <span className="mono muted">{project.key}</span>
        <h1>{project.name}</h1>
        <span className={`pill status-${project.status}`}>{PROJECT_STATUS_NAMES[project.status] ?? project.status}</span>
        <span className="muted small">
          {project.tasks} task{project.tasks === 1 ? '' : 's'} · {project.open_tasks} open
        </span>
        <ProjectLead project={project} />
      </div>
      <div role="navigation" aria-label="Project views" className="tabs">
        {tabs.map(([t, label, href]) => (
          <a key={t} {...linkProps(href)} className="tab" aria-current={tab === t ? 'page' : undefined}>
            {label}
          </a>
        ))}
      </div>
    </header>
  );
}
