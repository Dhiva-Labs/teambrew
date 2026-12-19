'use strict';
const test = require('node:test');
const assert = require('node:assert');
const { QUIT_PROMPT, createSharingController } = require('../src/sharing');

function fakePowerSave() {
  let nextId = 1;
  const active = new Map();
  return {
    started: [],
    stopped: [],
    start(mode) {
      const id = nextId++;
      active.set(id, mode);
      this.started.push({ id, mode });
      return id;
    },
    stop(id) {
      active.delete(id);
      this.stopped.push(id);
    },
    isStarted(id) {
      return active.has(id);
    },
  };
}

test('powerSaveBlocker starts only while sharing is active and stops when paused or disposed', () => {
  const ps = fakePowerSave();
  const ctl = createSharingController({
    powerSaveBlocker: ps,
    showMessageBoxSync: () => 1,
  });

  assert.strictEqual(ctl.isActive(), false);
  assert.strictEqual(ps.started.length, 0);

  ctl.handleCoreMessage({ event: 'ready', sharing: true });
  assert.strictEqual(ctl.isActive(), true);
  assert.strictEqual(ps.started.length, 1);
  assert.strictEqual(ps.started[0].mode, 'prevent-app-suspension');

  // Repeated active message does not start a second blocker.
  ctl.handleCoreMessage({ event: 'sharing', active: true, status: 'sharing' });
  assert.strictEqual(ps.started.length, 1);

  // Pausing releases the blocker.
  ctl.handleCoreMessage({ event: 'sharing', active: false, status: 'paused' });
  assert.strictEqual(ctl.isActive(), false);
  assert.strictEqual(ctl.status(), 'paused');
  assert.deepStrictEqual(ps.stopped, [1]);

  // Resuming starts a fresh blocker, and dispose releases it.
  ctl.handleCoreMessage({ event: 'sharing', active: true, status: 'sharing' });
  assert.strictEqual(ps.started.length, 2);
  ctl.dispose();
  assert.deepStrictEqual(ps.stopped, [1, 2]);
});

test('confirmStopAndQuit prompts only on the last window while sharing', () => {
  const ps = fakePowerSave();
  let prompts = 0;
  let answer = 1; // Keep open
  const ctl = createSharingController({
    powerSaveBlocker: ps,
    showMessageBoxSync: (_win, opts) => {
      prompts += 1;
      assert.strictEqual(opts.title, QUIT_PROMPT.title);
      return answer;
    },
  });

  // Not sharing -> closes without prompting.
  assert.strictEqual(ctl.confirmStopAndQuit(null, { remainingWindows: 1 }), true);
  assert.strictEqual(prompts, 0);

  ctl.handleCoreMessage({ event: 'sharing', active: true, status: 'sharing' });
  // More than one window open -> closes without prompting.
  assert.strictEqual(ctl.confirmStopAndQuit(null, { remainingWindows: 2 }), true);
  assert.strictEqual(prompts, 0);

  // Last window with "Keep open" -> cancels close and keeps blocker active.
  assert.strictEqual(ctl.confirmStopAndQuit(null, { remainingWindows: 1 }), false);
  assert.strictEqual(prompts, 1);
  assert.strictEqual(ctl.isActive(), true);

  // Last window with "Stop sharing and quit" -> confirms, releases blocker, and doesn't re-prompt on before-quit.
  answer = 0;
  assert.strictEqual(ctl.confirmStopAndQuit(null, { remainingWindows: 1 }), true);
  assert.strictEqual(prompts, 2);
  assert.strictEqual(ctl.isActive(), false);
  assert.strictEqual(ctl.confirmStopAndQuit(null, { remainingWindows: 1 }), true);
  assert.strictEqual(prompts, 2);
});
