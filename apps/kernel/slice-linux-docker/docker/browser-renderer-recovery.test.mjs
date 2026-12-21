import test from 'node:test';
import assert from 'node:assert/strict';
import { BrowserRendererRecovery } from './browser-renderer-recovery.mjs';

for (const repeatedCrash of [true, false]) test(`MP-08/MP-10/MP-11: acknowledged reload retries until commit (second crash=${repeatedCrash})`, async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let reloads = 0;
  const connection = { send: async method => { assert.equal(method, 'Page.reload'); reloads++; } };
  const browser = { connection, memory: { requireHeadroom: async () => {} },
    targetsBySession: new Map([['s', 't']]), sessionsByTarget: new Map([['t', 's']]),
    documentIdsByTarget: new Map([['t', 'old']]), pageFramesByTarget: new Map(),
    focusWorldsByTarget: new Map(), snapshotStateByTarget: new Map() };
  const recovery = new BrowserRendererRecovery(browser);
  const crash = () => recovery.observe({ method: 'Inspector.targetCrashed', sessionId: 's' });
  try {
    crash(); t.mock.timers.tick(1000); await new Promise(setImmediate);
    assert.equal(reloads, 1);
    assert.equal(recovery.crashed.has('t'), true, 'acknowledgment is not a document commit');
    if (repeatedCrash) crash();
    t.mock.timers.tick(5000); await new Promise(setImmediate);
    assert.equal(reloads, 2, 'an uncommitted replacement renderer must get another bounded attempt');
    recovery.observe({ method: 'Page.frameNavigated', sessionId: 's', params: { frame: { loaderId: 'new' } } });
    t.mock.timers.tick(60000); await new Promise(setImmediate);
    assert.equal(reloads, 2, 'a committed replacement retires recovery');
    assert.equal(recovery.crashed.size, 0);
  } finally { recovery.close(); }
});

test('Row 1449: Target.targetDestroyed and detached/replaced sessions cancel crashed-tab reload retries', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  // 1. Target.targetDestroyed clears crashed/backoff and stops pending reload timer.
  {
    let reloads = 0;
    const connection = { send: async () => { reloads++; } };
    const browser = {
      connection,
      memory: { requireHeadroom: async () => {} },
      targetsBySession: new Map([['s1', 't1']]),
      sessionsByTarget: new Map([['t1', 's1']]),
      documentIdsByTarget: new Map([['t1', 'd1']]),
      pageFramesByTarget: new Map(),
      focusWorldsByTarget: new Map(),
      snapshotStateByTarget: new Map(),
    };
    const recovery = new BrowserRendererRecovery(browser);
    try {
      recovery.observe({ method: 'Inspector.targetCrashed', sessionId: 's1' });
      assert.equal(recovery.crashed.has('t1'), true);
      assert.equal(recovery.backoff.has('t1'), true);
      recovery.observe({ method: 'Target.targetDestroyed', params: { targetId: 't1' } });
      assert.equal(recovery.crashed.has('t1'), false, 'targetDestroyed must clear crashed entry');
      assert.equal(recovery.backoff.has('t1'), false, 'targetDestroyed must clear backoff entry');
      t.mock.timers.tick(60000); await new Promise(setImmediate);
      assert.equal(reloads, 0, 'destroyed tab must never trigger Page.reload');
    } finally { recovery.close(); }
  }

  // 2. Replaced/detached session in sessionsByTarget stops stale-session retry loop.
  {
    let reloads = 0;
    const connection = { send: async () => { reloads++; } };
    const browser = {
      connection,
      memory: { requireHeadroom: async () => {} },
      targetsBySession: new Map([['s1', 't1']]),
      sessionsByTarget: new Map([['t1', 's1']]),
      documentIdsByTarget: new Map([['t1', 'd1']]),
      pageFramesByTarget: new Map(),
      focusWorldsByTarget: new Map(),
      snapshotStateByTarget: new Map(),
    };
    const recovery = new BrowserRendererRecovery(browser);
    try {
      recovery.observe({ method: 'Inspector.targetCrashed', sessionId: 's1' });
      browser.sessionsByTarget.set('t1', 's2');
      t.mock.timers.tick(60000); await new Promise(setImmediate);
      assert.equal(reloads, 0, 'stale sessionId must not call Page.reload after session replacement');
      assert.equal(recovery.crashed.has('t1'), false, 'stale crashed entry must be retired when session changes');
    } finally { recovery.close(); }
  }
});
