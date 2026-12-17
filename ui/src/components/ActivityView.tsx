import { useEffect, useState } from 'react';
import { api, type LogEvent, type Project } from '../api';
import { useNames } from '../names';
import { useStore } from '../store';
import { EventList } from './EventList';

/** The project's Activity feed: every event with this project's id. */
export function ActivityView({ project }: { project: Project }) {
  const { version } = useStore();
  const names = useNames(project.id);
  const [events, setEvents] = useState<LogEvent[]>([]);
  const [more, setMore] = useState(false);
  useEffect(() => {
    let live = true;
    api.get<LogEvent[]>(`/api/projects/${project.id}/activity?limit=100`).then((e) => {
      if (live) {
        setEvents(e);
        setMore(e.length === 100);
      }
    });
    return () => {
      live = false;
    };
  }, [project.id, version]);
  const older = async () => {
    const last = events[events.length - 1];
    const e = await api.get<LogEvent[]>(`/api/projects/${project.id}/activity?limit=100&before=${last.seq}`);
    setEvents([...events, ...e]);
    setMore(e.length === 100);
  };
  return (
    <div className="view">
      <p className="muted small">
        Every change to this project, newest first. A task moved between projects shows here and in the other
        project's feed. Numbers are each event's place in the log.
      </p>
      <div className="panel">
        <EventList events={events} names={names} showSubject label={`${project.name} activity`} />
      </div>
      {more && (
        <button type="button" className="btn" onClick={older}>
          Show older events
        </button>
      )}
    </div>
  );
}
