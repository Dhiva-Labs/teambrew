import { useState } from 'react';
import { useStore } from '../../store';
import { downloadFile } from './types';

/** A button that downloads `path`; errors go to the banner. */
export function DownloadButton({ path, children, className = 'btn', disabled }: {
  path: string;
  children: React.ReactNode;
  className?: string;
  disabled?: boolean;
}) {
  const { setError } = useStore();
  const [busy, setBusy] = useState(false);
  return (
    <button
      type="button"
      className={className}
      disabled={disabled || busy}
      onClick={async () => {
        setBusy(true);
        try {
          await downloadFile(path);
          setError(null);
        } catch (e) {
          setError(e instanceof Error ? e.message : String(e));
        } finally {
          setBusy(false);
        }
      }}
    >
      {children}
    </button>
  );
}
