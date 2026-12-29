// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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

test('Row 1322: repeated rapid renderer crashes quarantine the tab instead of reloading forever, and forget clears quarantine', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let reloads = 0;
  const quarantined = [];
  const connection = { send: async method => { assert.equal(method, 'Page.reload'); reloads++; } };
  const browser = { connection, memory: { requireHeadroom: async () => {} },
    targetsBySession: new Map([['s', 't']]), sessionsByTarget: new Map([['t', 's']]),
    documentIdsByTarget: new Map([['t', 'old']]), pageFramesByTarget: new Map(),
    focusWorldsByTarget: new Map(), snapshotStateByTarget: new Map() };
  const recovery = new BrowserRendererRecovery(browser, { onQuarantine: info => quarantined.push(info) });
  const crash = () => recovery.observe({ method: 'Inspector.targetCrashed', sessionId: 's' });
  const commit = id => recovery.observe({ method: 'Page.frameNavigated', sessionId: 's', params: { frame: { loaderId: id } } });
  try {
    // 1st rapid crash -> reloads automatically and commits.
    crash(); t.mock.timers.tick(1000); await new Promise(setImmediate);
    assert.equal(reloads, 1);
    commit('l1');
    assert.equal(recovery.crashed.size, 0);

    // 2nd rapid crash within 60s -> reloads once more and commits.
    t.mock.timers.tick(5000);
    crash(); t.mock.timers.tick(2000); await new Promise(setImmediate);
    assert.equal(reloads, 2);
    commit('l2');
    assert.equal(recovery.crashed.size, 0);

    // 3rd rapid crash within 60s -> quarantines the tab and stops automatic Page.reload.
    t.mock.timers.tick(5000);
    crash();
    t.mock.timers.tick(300_000); await new Promise(setImmediate);
    assert.equal(reloads, 2, 'quarantined tab must stop automatic Page.reload loops');
    assert.equal(recovery.isQuarantined('t'), true);
    assert.equal(recovery.crashed.has('t'), true);
    assert.equal(quarantined.length, 1);
    assert.equal(quarantined[0].rapidCrashes, 3);

    // Explicit forget (navigate away or close) clears quarantine and backoff.
    recovery.forget('t');
    assert.equal(recovery.isQuarantined('t'), false);
    assert.equal(recovery.crashed.has('t'), false);
  } finally { recovery.close(); }
});

test('Row 1322: repeated uncommitted reload retries quarantine instead of spinning Page.reload every 5s forever', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let reloads = 0;
  const quarantined = [];
  const connection = { send: async method => { assert.equal(method, 'Page.reload'); reloads++; } };
  const browser = { connection, memory: { requireHeadroom: async () => {} },
    targetsBySession: new Map([['s', 't']]), sessionsByTarget: new Map([['t', 's']]),
    documentIdsByTarget: new Map([['t', 'old']]), pageFramesByTarget: new Map(),
    focusWorldsByTarget: new Map(), snapshotStateByTarget: new Map() };
  const recovery = new BrowserRendererRecovery(browser, { onQuarantine: info => quarantined.push(info) });
  try {
    recovery.observe({ method: 'Inspector.targetCrashed', sessionId: 's' });
    t.mock.timers.tick(1000); await new Promise(setImmediate);
    assert.equal(reloads, 1);
    t.mock.timers.tick(5000); await new Promise(setImmediate);
    assert.equal(reloads, 2);
    // After the bounded uncommitted retries fail to commit, quarantine instead of reloading every 5s forever.
    t.mock.timers.tick(120_000); await new Promise(setImmediate);
    assert.equal(reloads, 2, 'must stop reloading after bounded uncommitted retries');
    assert.equal(recovery.isQuarantined('t'), true);
    assert.equal(quarantined.length, 1);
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

test('Row 2285 v6: crashed background target defers Page.reload until resumed on open, while front target reloads immediately', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const reloaded = [];
  const connection = { send: async (method, _params, sid) => { assert.equal(method, 'Page.reload'); reloaded.push(sid); } };
  const browser = {
    connection,
    memory: { requireHeadroom: async () => {} },
    targetsBySession: new Map([['s-front', 't-front'], ['s-bg', 't-bg']]),
    sessionsByTarget: new Map([['t-front', 's-front'], ['t-bg', 's-bg']]),
    documentIdsByTarget: new Map([['t-front', 'd1'], ['t-bg', 'd2']]),
    pageFramesByTarget: new Map(),
    focusWorldsByTarget: new Map(),
    snapshotStateByTarget: new Map(),
  };
  let frontTarget = 't-front';
  const recovery = new BrowserRendererRecovery(browser, {
    shouldAutoReload: tid => tid === frontTarget,
  });
  try {
    // Both front and background targets crash at once (e.g. OOM/heat kill).
    recovery.observe({ method: 'Inspector.targetCrashed', sessionId: 's-front' });
    recovery.observe({ method: 'Inspector.targetCrashed', sessionId: 's-bg' });
    assert.equal(recovery.crashed.get('t-bg')?.deferred, true, 'background crash is marked deferred');
    assert.equal(recovery.crashed.get('t-front')?.deferred, false, 'front crash is scheduled immediately');

    // After 60 seconds, only the front target auto-reloaded; background target stays quiet (0 reloads).
    t.mock.timers.tick(1000); await new Promise(setImmediate);
    assert.deepEqual(reloaded, ['s-front'], 'front tab reloads within 1s');
    recovery.observe({ method: 'Page.frameNavigated', sessionId: 's-front', params: { frame: { loaderId: 'd1-new' } } });
    t.mock.timers.tick(60_000); await new Promise(setImmediate);
    assert.deepEqual(reloaded, ['s-front'], 'unwatched background tab must never auto-reload while in background');

    // When the user opens the background tab, resumeDeferred reloads it immediately once.
    frontTarget = 't-bg';
    assert.equal(recovery.resumeDeferred('t-bg'), true);
    t.mock.timers.tick(10); await new Promise(setImmediate);
    assert.deepEqual(reloaded, ['s-front', 's-bg'], 'opening deferred crashed background tab reloads it immediately');
    recovery.observe({ method: 'Page.frameNavigated', sessionId: 's-bg', params: { frame: { loaderId: 'd2-new' } } });
    assert.equal(recovery.crashed.size, 0);
  } finally { recovery.close(); }
});
