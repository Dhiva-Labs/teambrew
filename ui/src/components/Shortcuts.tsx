import { useEffect, useRef } from 'react';
import { navigate } from '../router';

/** The shortcuts, grouped for Settings -> Keyboard shortcuts. */
export const SHORTCUT_GROUPS: { id: string; title: string; rows: [string, string][] }[] = [
  {
    id: 'general', title: 'Anywhere', rows: [
      ['Ctrl+K', 'Quick jump to any project, page, or action'],
      ['?', 'Show these shortcuts'],
      ['F1', 'Open the Help centre'],
      ['Shift+F1', 'Help for the page you are on'],
      ['Shift+T', 'Switch between light and dark'],
    ],
  },
  {
    id: 'nav', title: 'Moving around', rows: [
      ['[ / ]', 'Previous / next project'],
      ['g then l', 'Go to the List'],
      ['g then a', 'Go to the Activity feed'],
      ['g then s', 'Go to project settings'],
    ],
  },
  {
    id: 'tasks', title: 'Tasks and the List', rows: [
      ['n', 'New task in this project'],
      ['j / k', 'Next / previous task in the list'],
      ['Enter or o', 'Open the selected task'],
      ['Esc', 'Back to the list from a task'],
    ],
  },
];

export const SHORTCUTS: [string, string][] = SHORTCUT_GROUPS.flatMap((g) => g.rows);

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
        <a href="/help" className="btn" onClick={(e) => { e.preventDefault(); onClose(); navigate('/help'); }}>Open the Help centre</a>
        <button type="button" className="btn" onClick={onClose} autoFocus>Close</button>
      </div>
    </dialog>
  );
}
