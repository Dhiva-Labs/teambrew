// Epochs (plan, D17): each window remembers the highest epoch it has seen
// for each server, reloads when the server's is newer (after a restore),
// and refuses to go on when it is lower (an older copy answering).
import type { Epoch } from './client';

export type Verdict = 'same' | 'newer' | 'older';

export function compareEpoch(seen: Epoch | null, now: Epoch): Verdict {
  if (!seen) return 'same';
  if (now.counter < seen.counter) return 'older';
  if (now.counter > seen.counter || now.nonce !== seen.nonce) return 'newer';
  return 'same';
}

const key = (instance: string) => `crewline.epoch.${instance}`;

export function seenEpoch(instance: string): Epoch | null {
  try {
    const v = JSON.parse(localStorage.getItem(key(instance)) ?? 'null');
    return v && typeof v.counter === 'number' && typeof v.nonce === 'string' ? v : null;
  } catch {
    return null;
  }
}

export function rememberEpoch(instance: string, e: Epoch) {
  const seen = seenEpoch(instance);
  // Never lower what this browser remembers.
  if (seen && e.counter < seen.counter) return;
  localStorage.setItem(key(instance), JSON.stringify(e));
}
