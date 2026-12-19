import { useEffect, useRef } from 'react';

export const SHORTCUTS: [string, string][] = [
  ['Ctrl+K', 'Quick jump to any project, page, or action'],
  ['n', 'New task in this project'],
  ['j / k', 'Next / previous task in the list'],
  ['Enter or o', 'Open the selected task'],
  ['Esc', 'Back to the list from a task'],
  ['g then l', 'Go to the List'],
  ['g then a', 'Go to the Activity feed'],
  ['g then s', 'Go to project settings'],
  ['[ / ]', 'Previous / next project'],
  ['Shift+T', 'Switch between light and dark'],
  ['?', 'Show these shortcuts'],
];

export function ShortcutList() {
  return (
    <table className="shortcuts">
      <tbody>
        {SHORTCUTS.map(([k, v]) => (
          <tr key={k}>
            <th scope="row"><kbd>{k}</kbd></th>
            <td>{v}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

export function ShortcutsDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) d.showModal();
    if (!open && d.open) d.close();
  }, [open]);
  return (
    <dialog ref={ref} className="dialog" onClose={onClose} aria-labelledby="h-shortcuts">
      <h2 id="h-shortcuts">Keyboard shortcuts</h2>
      <ShortcutList />
      <div className="row end">
        <button type="button" className="btn" onClick={onClose} autoFocus>Close</button>
      </div>
    </dialog>
  );
}
