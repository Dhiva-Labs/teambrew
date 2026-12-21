// Tip preferences, kept on this computer (like the theme): whether tips show
// at all, and which ones were already seen.
import { useSyncExternalStore } from 'react';

const OFF_KEY = 'teambrew.help.tipsOff';
const SEEN_KEY = 'teambrew.help.tipsSeen';

type Prefs = { off: boolean; seen: string[] };

function read(): Prefs {
  try {
    const seen = JSON.parse(localStorage.getItem(SEEN_KEY) ?? '[]');
    return { off: localStorage.getItem(OFF_KEY) === '1', seen: Array.isArray(seen) ? seen.filter((s) => typeof s === 'string') : [] };
  } catch {
    return { off: false, seen: [] };
  }
}

let current = read();
const listeners = new Set<() => void>();

function write(next: Prefs) {
  current = next;
  try {
    if (next.off) localStorage.setItem(OFF_KEY, '1');
    else localStorage.removeItem(OFF_KEY);
    localStorage.setItem(SEEN_KEY, JSON.stringify(next.seen));
  } catch {
    // Private windows may refuse storage; the choice lasts for this session.
  }
  listeners.forEach((l) => l());
}

export function useTipPrefs(): Prefs {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => current,
  );
}

export function setTipsOff(off: boolean) {
  write({ ...current, off });
}

export function markTipSeen(id: string) {
  if (!current.seen.includes(id)) write({ ...current, seen: [...current.seen, id] });
}

export function resetTips() {
  write({ off: false, seen: [] });
}
