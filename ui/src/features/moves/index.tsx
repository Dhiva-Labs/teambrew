// The moves slice: the first-launch chooser and where the workspace lives.
import './styles.css';
import { useStore } from '../../store';
import { NotBuilt } from '../slots';

export function FirstLaunch() {
  return <NotBuilt what="Welcome to Crewline" page />;
}

/** The page at /where, or (variant "summary") the sidebar's "Kept on" line. */
export function WhereItLives({ variant = 'page' }: { variant?: 'page' | 'summary' }) {
  const { app } = useStore();
  if (variant === 'summary') {
    return (
      <>
        <span className="dot" aria-hidden="true" />
        Kept on: {app?.kept_on}
      </>
    );
  }
  return <NotBuilt what="Where this workspace lives" page />;
}
