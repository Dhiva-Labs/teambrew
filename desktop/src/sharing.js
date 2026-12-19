'use strict';
// Desktop host sharing controller (plan, 2.1 and 2.7):
// - Holds Electron's powerSaveBlocker ("prevent-app-suspension") only while
//   the local network listener is actively sharing.
// - Confirms "Stop sharing and quit?" when closing the last window or quitting
//   while sharing is active.

const QUIT_PROMPT = {
  type: 'question',
  title: 'Stop sharing and quit?',
  message: 'Stop sharing and quit?',
  detail: 'Teammates without an offline copy will lose access until you open Crewline again.',
  buttons: ['Stop sharing and quit', 'Keep open'],
  defaultId: 1,
  cancelId: 1,
  noLink: true,
};

/**
 * Tracks LAN sharing state from `crewline` stdout events, manages
 * `powerSaveBlocker`, and confirms quit while sharing is active.
 *
 * @param {{
 *   powerSaveBlocker: { start(mode: string): number, stop(id: number): void, isStarted?(id: number): boolean },
 *   showMessageBoxSync(win: unknown, opts: typeof QUIT_PROMPT): number,
 * }} deps
 */
function createSharingController({ powerSaveBlocker, showMessageBoxSync }) {
  let active = false;
  let status = 'stopped';
  let blockerId = null;
  let confirmedQuit = false;

  function syncBlocker() {
    if (active) {
      if (blockerId === null) {
        blockerId = powerSaveBlocker.start('prevent-app-suspension');
      }
    } else if (blockerId !== null) {
      const id = blockerId;
      blockerId = null;
      if (!powerSaveBlocker.isStarted || powerSaveBlocker.isStarted(id)) {
        powerSaveBlocker.stop(id);
      }
    }
  }

  function setActive(nextActive, nextStatus) {
    active = Boolean(nextActive);
    if (typeof nextStatus === 'string') status = nextStatus;
    else if (!active) status = 'stopped';
    else if (status === 'stopped') status = 'sharing';
    syncBlocker();
  }

  /** Consumes a parsed JSON message emitted on stdout by `crewline`. */
  function handleCoreMessage(msg) {
    if (!msg || typeof msg !== 'object') return false;
    if (msg.event === 'ready') {
      if (typeof msg.sharing === 'boolean') {
        setActive(msg.sharing, msg.sharing ? 'sharing' : 'stopped');
        return true;
      }
      return false;
    }
    if (msg.event === 'sharing') {
      setActive(Boolean(msg.active), typeof msg.status === 'string' ? msg.status : undefined);
      return true;
    }
    return false;
  }

  /**
   * Called before closing a window or quitting the app.
   * Returns `true` if closing/quitting may proceed, `false` to keep open.
   */
  function confirmStopAndQuit(win, { remainingWindows = 1 } = {}) {
    if (confirmedQuit || !active || remainingWindows > 1) return true;
    const choice = showMessageBoxSync(win || null, QUIT_PROMPT);
    if (choice === 0) {
      confirmedQuit = true;
      dispose();
      return true;
    }
    return false;
  }

  /** Releases any active powerSaveBlocker without altering confirmedQuit. */
  function dispose() {
    active = false;
    status = 'stopped';
    syncBlocker();
  }

  return {
    isActive: () => active,
    status: () => status,
    blockerId: () => blockerId,
    isConfirmedQuit: () => confirmedQuit,
    setActive,
    handleCoreMessage,
    confirmStopAndQuit,
    dispose,
  };
}

module.exports = { QUIT_PROMPT, createSharingController };
