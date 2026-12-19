// The moves slice: the first-launch chooser, where the workspace lives, the
// move to a server, and the teams this computer has joined.
import './styles.css';
import { useFetch, useStore } from '../../store';
import { FirstLaunchPage } from './FirstLaunch';
import { WherePage } from './Where';
import { host, type MovesStatus } from './movesApi';

export { MovedBanner } from './Where';
/** For History (team slice): the mark on an event an import brought in. */
export { ImportedMark } from './ImportedMark';
export { TeamsGroup } from './Teams';

export function FirstLaunch() {
  return <FirstLaunchPage />;
}

/** The page at /where, or (variant "summary") the sidebar's "Kept on" line. */
export function WhereItLives({ variant = 'page' }: { variant?: 'page' | 'summary' }) {
  if (variant === 'summary') return <KeptOnLine />;
  return <WherePage />;
}

function KeptOnLine() {
  const { app } = useStore();
  const { data } = useFetch<MovesStatus>('/api/moves/status');
  const locked = data?.locked === true;
  // On a team server, the workspace is kept on the server this page came from.
  const keptOn = data?.desktop === false ? location.host : data?.kept_on ?? app?.kept_on;
  return (
    <>
      <span className={`dot${locked ? ' moved' : ''}`} aria-hidden="true" />
      {locked ? <>Moved to: {host(data?.lock?.moved_to)}</> : <>Kept on: {keptOn}</>}
    </>
  );
}
export { JoinTeamDialog } from './Teams';
export type { MovesStatus } from './movesApi';
