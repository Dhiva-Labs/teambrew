import { useEffect, useState } from 'react';
import { useStore } from '../../store';
import { undoBatch } from './lib';

export type ToastMsg = { text: string; eventId: string | null; id: number };

/** "Moved … [Undo]": the last change of this view, undone in one step. */
export function UndoToast({ msg, onDone }: { msg: ToastMsg | null; onDone: () => void }) {
  const { refresh, setError } = useStore();
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!msg) return;
    const t = window.setTimeout(onDone, 20_000);
    return () => window.clearTimeout(t);
  }, [msg, onDone]);
  if (!msg) return null;
  return (
    <div className="sched-toast" role="status">
      <span className="grow">{msg.text}</span>
      {msg.eventId && (
        <button type="button" className="btn small" disabled={busy} onClick={async () => {
          setBusy(true);
          try {
            await undoBatch(msg.eventId!);
            setError(null);
            onDone();
          } catch (e) {
            setError(e instanceof Error ? `Undo failed: ${e.message}` : 'Undo failed.');
          } finally {
            setBusy(false);
            refresh();
          }
        }}>Undo</button>
      )}
      <button type="button" className="btn small" onClick={onDone} aria-label="Dismiss">Dismiss</button>
    </div>
  );
}
