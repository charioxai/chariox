// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-09 / MP-10 / MP-11 AV3-AV6 slice 1 — the page SDK shim, run exactly as the App document serializes it.
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { bootstrap } from '../bootstrap.mjs';
import { validateReservedCall } from '../call-bridge.mjs';

function createFakeClock({ earlyMs = 0 } = {}) {
  let nowMs = 0;
  let nextId = 1;
  const timers = new Map();
  const FakeDate = { now: () => nowMs };
  const fakeSetTimeout = (fn, delayMs = 0) => {
    const id = nextId++;
    const due = nowMs + Math.max(0, Number(delayMs) || 0);
    timers.set(id, { id, fn, due });
    return id;
  };
  const fakeClearTimeout = id => { timers.delete(id); };
  const flushTimers = async () => {
    for (let guard = 0; guard < 100; guard += 1) {
      // Let pending MessageChannel/microtask replies settle before advancing time.
      for (let i = 0; i < 6; i += 1) await new Promise(resolve => setImmediate(resolve));
      if (timers.size === 0) break;
      let earliest = null;
      for (const entry of timers.values()) {
        if (!earliest || entry.due < earliest.due) earliest = entry;
      }
      timers.delete(earliest.id);
      const fireAt = earlyMs > 0 && (earliest.due - nowMs) > earlyMs ? earliest.due - earlyMs : earliest.due;
      nowMs = fireAt;
      earliest.fn();
    }
  };
  return { Date: FakeDate, setTimeout: fakeSetTimeout, clearTimeout: fakeClearTimeout, now: () => nowMs, flushTimers };
}

function page(clock) {
  const listeners = [];
  const parent = {};
  const sandbox = {
    parent,
    MessageChannel,
    setTimeout: clock ? clock.setTimeout : setTimeout,
    clearTimeout: clock ? clock.clearTimeout : clearTimeout,
    ...(clock ? { Date: clock.Date } : {}),
    addEventListener: (type, listener) => listeners.push([type, listener]),
  };
  vm.createContext(sandbox);
  vm.runInContext('(' + bootstrap.toString() + ')();', sandbox);
  const deliver = (source, data, ports) => { for (const [, listener] of listeners) listener({ source, data, ports }); };
  return { sandbox, parent, deliver, chariox: sandbox.chariox };
}
function trackChannel(t, channel = new MessageChannel()) {
  t?.after(() => { channel.port1.close(); channel.port2.close(); });
  return channel;
}
const portMessage = { type: 'chariox.app-view.port' };
const next = port => new Promise(resolve => { port.onmessage = event => resolve(event.data); });

test('window.chariox is a frozen surface of the call, change feed, chrome UI, navigation, and handoff APIs', () => {
  const { sandbox, chariox } = page();
  assert.deepEqual(Object.keys(chariox), ['call', 'changes', 'ui', 'view', 'onNavigate']);
  assert.equal(Object.isFrozen(chariox), true);
  assert.equal(Object.isFrozen(chariox.ui), true);
  assert.equal(Object.isFrozen(chariox.view), true);
  assert.deepEqual(Object.keys(chariox.ui), ['setFooter', 'onFooterAction', 'setAgentPane', 'setAgentPanel', 'onExternalFiles', 'dictation', 'onDictation', 'pickAgent']);
  assert.deepEqual(Object.keys(chariox.view), ['initialDraft', 'beforeUpdate', 'beforeClose', 'setUnsavedChanges', 'onHandoff', 'onHandoffRestore', 'onHandoffInput', 'onHandoffAbort', 'handoffApplied', 'draftConflict']);
  assert.equal(chariox.view.initialDraft, null);
  assert.equal(Object.getOwnPropertyDescriptor(sandbox, 'chariox').configurable, false);
  assert.equal(Object.getOwnPropertyDescriptor(sandbox, 'chariox').writable, false);
});

test('a call made before the host delivers the port waits, then travels and resolves with the typed result', async t => {
  const { parent, deliver, chariox } = page();
  const channel = trackChannel(t);
  const seen = [];
  channel.port1.onmessage = event => seen.push(event.data);
  const first = chariox.call('add_note', { text: 'a' });
  const second = chariox.call('list_notes');
  await new Promise(resolve => setTimeout(resolve, 20));
  assert.deepEqual(seen, [], 'nothing is sent before the port arrives');
  deliver(parent, portMessage, [channel.port2]);
  while (seen.length < 2) await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(seen, [{ type: 'chariox.app-view.call', id: 0, method: 'add_note', input: { text: 'a' } }, { type: 'chariox.app-view.call', id: 1, method: 'list_notes', input: {} }]);
  channel.port1.postMessage({ type: 'chariox.app-view.result', id: 1, ok: true, result: [1, 2] });
  channel.port1.postMessage({ type: 'chariox.app-view.result', id: 0, ok: false, error: { code: 'INVALID_INPUT', message: 'text is too long' } });
  assert.deepEqual(await second, [1, 2]);
  await assert.rejects(first, error => error.code === 'INVALID_INPUT' && error.message === 'text is too long');
  channel.port1.close(); channel.port2.close();
});

test('only the first port from the parent is taken; other windows and later ports are ignored', async t => {
  const { parent, deliver, chariox } = page();
  const stranger = trackChannel(t), first = trackChannel(t), later = trackChannel(t);
  deliver({}, portMessage, [stranger.port2]);
  deliver(parent, { type: 'other' }, [stranger.port2]);
  deliver(parent, portMessage, []);
  deliver(parent, portMessage, [first.port2]);
  deliver(parent, portMessage, [later.port2]);
  const answered = next(first.port1);
  const call = chariox.call('list_notes', {});
  assert.deepEqual(await answered, { type: 'chariox.app-view.call', id: 0, method: 'list_notes', input: {} });
  first.port1.postMessage({ type: 'chariox.app-view.result', id: 0, ok: true, result: null });
  assert.equal(await call, null);
  let leaked = false;
  later.port1.onmessage = stranger.port1.onmessage = () => { leaked = true; };
  await new Promise(resolve => setTimeout(resolve, 30));
  assert.equal(leaked, false);
  for (const channel of [stranger, first, later]) { channel.port1.close(); channel.port2.close(); }
});

test('an input that cannot be sent rejects the call and leaves nothing waiting', async t => {
  const { parent, deliver, chariox } = page();
  const channel = trackChannel(t);
  deliver(parent, portMessage, [channel.port2]);
  await assert.rejects(chariox.call('add_note', { text: () => {} }), error => error.name === 'DataCloneError' || /clone/i.test(error.message));
  const answered = next(channel.port1);
  chariox.call('list_notes', {});
  assert.equal((await answered).id, 1, 'the next call is numbered after the refused one');
  channel.port1.close(); channel.port2.close();
});

test('an answer that is not for a waiting call is ignored', async t => {
  const { parent, deliver, chariox } = page();
  const channel = trackChannel(t);
  deliver(parent, portMessage, [channel.port2]);
  const sent = next(channel.port1);
  const call = chariox.call('list_notes', {});
  await sent;
  channel.port1.postMessage({ type: 'chariox.app-view.result', id: 77, ok: true, result: 'stray' });
  channel.port1.postMessage({ type: 'unrelated', id: 0 });
  channel.port1.postMessage({ type: 'chariox.app-view.result', id: 0, ok: true, result: 'mine' });
  assert.equal(await call, 'mine');
  channel.port1.close(); channel.port2.close();
});

// The change feed a page reads: `view_changes` through the same call, waiting up to `waitMs` for a change.
function feedPage(answers, { t, clock } = {}) {
  const { parent, deliver, chariox } = page(clock);
  const channel = trackChannel(t);
  const seen = [];
  const pollTimes = [];
  channel.port1.onmessage = event => {
    seen.push(event.data);
    pollTimes.push(clock ? clock.now() : Date.now());
    const answer = answers.length > 1 ? answers.shift() : answers[0];
    channel.port1.postMessage({ type: 'chariox.app-view.result', id: event.data.id, ok: true, result: answer });
  };
  deliver(parent, portMessage, [channel.port2]);
  return { chariox, seen, pollTimes, close: () => { channel.port1.close(); channel.port2.close(); } };
}
const quiet = { latest: 4, dropped: false, changes: [] };

test('changes reads the feed after a position and returns at once when there is something to apply', async t => {
  const change = { latest: 5, dropped: false, changes: [{ seq: 5, delta: { x: 1 } }] };
  const { chariox, seen, close } = feedPage([change], { t });
  assert.deepEqual(await chariox.changes(4, 5000), change);
  assert.deepEqual(seen.map(({ method, input }) => [method, input]), [['view_changes', { since: 4 }]]);
  close();
});

test('changes without a wait asks once, and with a wait asks again until a change arrives or the time is up', async t => {
  const change = { latest: 5, dropped: false, changes: [{ seq: 5, delta: {} }] };
  const once = feedPage([quiet], { t });
  assert.deepEqual(await once.chariox.changes(4), quiet);
  assert.equal(once.seen.length, 1);
  once.close();
  const waiting = feedPage([quiet, quiet, change], { t });
  assert.deepEqual(await waiting.chariox.changes(4, 5000), change);
  assert.equal(waiting.seen.length, 3);
  waiting.close();
  const expired = feedPage([quiet], { t });
  const started = Date.now();
  assert.deepEqual(await expired.chariox.changes(4, 1200), quiet);
  assert.ok(Date.now() - started >= 1100 && expired.seen.length >= 2 && expired.seen.length <= 3);
  expired.close();
});

test('a reader that fell behind is told at once, whatever it waits', async t => {
  const behind = { latest: 300, dropped: true, changes: [{ seq: 173, delta: {} }] };
  const { chariox, seen, close } = feedPage([behind], { t });
  assert.deepEqual(await chariox.changes(0, 5000), behind);
  assert.equal(seen.length, 1);
  close();
});

test('changes refuses a position and a wait that are not numbers', async t => {
  const { chariox, seen, close } = feedPage([quiet], { t });
  await assert.rejects(chariox.changes('4'), error => error.name === 'TypeError');
  await assert.rejects(chariox.changes(4, -1), error => error.name === 'TypeError');
  assert.deepEqual(seen, []);
  close();
});

test('chariox.call normalizes bounded snake_case and camelCase call options and rejects invalid options cleanly', async t => {
  const { parent, deliver, chariox } = page();
  const channel = trackChannel(t);
  const seen = [];
  channel.port1.onmessage = event => {
    seen.push(event.data);
    channel.port1.postMessage({ type: 'chariox.app-view.result', id: event.data.id, ok: true, result: { ok: true } });
  };
  deliver(parent, portMessage, [channel.port2]);

  await chariox.call('save_doc', { body: 'camel' }, {
    handoffReplay: true,
    operationId: 'handoff:h-1:0:0:0',
    expectedStateRevision: 'rev-1',
    draftRef: {
      refId: 'ref-1',
      totalBytes: 512,
      sha256: 'c'.repeat(64),
      entityId: 'doc-1',
      baseRevision: 'rev-1',
    },
  });
  await chariox.call('save_doc', { body: 'snake' }, {
    handoff_replay: false,
    operation_id: 'op-2',
    expected_state_revision: '',
    draft_ref: {
      ref_id: 'ref-2',
      total_bytes: 0,
      sha256: 'd'.repeat(64),
      entity_id: 'doc-2',
      base_revision: '',
    },
  });
  await chariox.call('plain_call', { a: 1 }, {});
  await chariox.call('plain_call_2', { a: 2 });

  assert.deepEqual(seen, [
    {
      type: 'chariox.app-view.call',
      id: 0,
      method: 'save_doc',
      input: { body: 'camel' },
      options: {
        handoff_replay: true,
        operation_id: 'handoff:h-1:0:0:0',
        expected_state_revision: 'rev-1',
        draft_ref: {
          ref_id: 'ref-1',
          total_bytes: 512,
          sha256: 'c'.repeat(64),
          entity_id: 'doc-1',
          base_revision: 'rev-1',
        },
      },
    },
    {
      type: 'chariox.app-view.call',
      id: 1,
      method: 'save_doc',
      input: { body: 'snake' },
      options: {
        handoff_replay: false,
        operation_id: 'op-2',
        expected_state_revision: '',
        draft_ref: {
          ref_id: 'ref-2',
          total_bytes: 0,
          sha256: 'd'.repeat(64),
          entity_id: 'doc-2',
          base_revision: '',
        },
      },
    },
    { type: 'chariox.app-view.call', id: 2, method: 'plain_call', input: { a: 1 } },
    { type: 'chariox.app-view.call', id: 3, method: 'plain_call_2', input: { a: 2 } },
  ]);

  const badOptions = [
    null,
    [],
    'bad',
    { unknown: 1 },
    { scope_id: 'spoofed' },
    { handoff_replay: true, handoffReplay: true },
    { operation_id: '' },
    { operationId: 'o'.repeat(129) },
    { expectedStateRevision: 'r'.repeat(257) },
    { draftRef: { refId: 'r', totalBytes: 2 * 1024 * 1024 + 1, sha256: 'a'.repeat(64), entityId: 'e', baseRevision: '1' } },
    { draftRef: { refId: 'r', totalBytes: 10, sha256: 'not-hex', entityId: 'e', baseRevision: '1' } },
    { draftRef: { refId: 'bad/ref', totalBytes: 10, sha256: 'a'.repeat(64), entityId: 'e', baseRevision: '1' } },
    { draftRef: { refId: 'r', totalBytes: 10, sha256: 'a'.repeat(64), entityId: 'e', baseRevision: '1', extra: true } },
  ];
  for (const bad of badOptions) {
    await assert.rejects(chariox.call('save_doc', {}, bad), error => error.code === 'INVALID_CALL');
  }
  assert.equal(seen.length, 4, 'rejected options must never post a frame');

  channel.port1.close(); channel.port2.close();
});

test('chariox.view.beforeClose reports dirty leave decision with zero writes when unsaved changes exist', async t => {
  const { parent, deliver, chariox } = page();
  const channel = trackChannel(t);
  const seen = [];
  const nextDone = () => new Promise(resolve => {
    const prev = channel.port1.onmessage;
    channel.port1.onmessage = event => {
      seen.push(event.data);
      if (event.data.type === 'chariox.app-view.before-close-done') {
        channel.port1.onmessage = prev;
        resolve(event.data);
      }
    };
  });
  deliver(parent, portMessage, [channel.port2]);

  // 1. Dirty-only (no beforeClose handler registered): refuses with dirty:true and zero backend calls.
  chariox.view.setUnsavedChanges(true);
  const done1Promise = nextDone();
  channel.port1.postMessage({ type: 'chariox.app-view.before-close', id: 7 });
  const done1 = await done1Promise;
  assert.deepEqual(done1, {
    type: 'chariox.app-view.before-close-done',
    ok: false,
    dirty: true,
    id: 7,
    reason: 'You have unsaved changes',
  });

  // 2. Clean after clearing dirty: reports ok:true, dirty:false with zero backend calls.
  chariox.view.setUnsavedChanges(false);
  const done2Promise = nextDone();
  channel.port1.postMessage({ type: 'chariox.app-view.before-close', id: 8 });
  const done2 = await done2Promise;
  assert.deepEqual(done2, {
    type: 'chariox.app-view.before-close-done',
    ok: true,
    dirty: false,
    id: 8,
  });

  // 3. Async beforeClose handler marks dirty while returning ok:true -> bootstrap still reports ok:false, dirty:true.
  const unsub = chariox.view.beforeClose(async () => {
    await Promise.resolve();
    chariox.view.setUnsavedChanges(true);
    return { ok: true };
  });
  const done3Promise = nextDone();
  channel.port1.postMessage({ type: 'chariox.app-view.before-close', id: 9 });
  const done3 = await done3Promise;
  assert.deepEqual(done3, {
    type: 'chariox.app-view.before-close-done',
    ok: false,
    dirty: true,
    id: 9,
    reason: 'You have unsaved changes',
  });
  unsub();
  assert.equal(seen.filter(item => item.type === 'chariox.app-view.call').length, 0, 'leave-decision close must write nothing');
  channel.port1.close(); channel.port2.close();
});

test('chariox.view.beforeClose reports ok:false when a handler rejects or returns false, and setUnsavedChanges forwards boolean dirty state', async t => {
  const { parent, deliver, chariox } = page();
  const channel = trackChannel(t);
  const frames = [];
  channel.port1.onmessage = event => frames.push(event.data);
  deliver(parent, portMessage, [channel.port2]);

  const unsub1 = chariox.view.beforeClose(async () => ({ ok: false, reason: 'conflict kept locally' }));
  channel.port1.postMessage({ type: 'chariox.app-view.before-close', id: 1 });
  while (frames.length < 1) await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(frames[0], {
    type: 'chariox.app-view.before-close-done',
    ok: false,
    dirty: false,
    id: 1,
    reason: 'conflict kept locally',
  });
  unsub1();

  chariox.view.beforeClose(async () => { throw new Error('storage unavailable'); });
  channel.port1.postMessage({ type: 'chariox.app-view.before-close', id: 2 });
  while (frames.length < 2) await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(frames[1], {
    type: 'chariox.app-view.before-close-done',
    ok: false,
    dirty: false,
    id: 2,
    reason: 'storage unavailable',
  });

  // 2-phase Stay: before-close-cancel ACKs idempotently while keeping guest paused;
  // before-close-resume commits Stay and aborts the handler's signal, suppressing any late before-close-done reply.
  let observedSignal = null;
  let releaseSlow;
  const { parent: p2, deliver: d2, chariox: c2 } = page();
  const ch2 = trackChannel(t);
  const f2 = [];
  ch2.port1.onmessage = event => f2.push(event.data);
  d2(p2, portMessage, [ch2.port2]);
  c2.view.beforeClose(async ({ signal }) => {
    observedSignal = signal;
    await new Promise(resolve => { releaseSlow = resolve; });
  });
  ch2.port1.postMessage({ type: 'chariox.app-view.before-close', id: 9 });
  while (!observedSignal) await new Promise(resolve => setTimeout(resolve, 5));
  assert.equal(observedSignal.aborted, false);
  ch2.port1.postMessage({ type: 'chariox.app-view.before-close-cancel', id: 9 });
  while (f2.length < 1) await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(f2, [{ type: 'chariox.app-view.before-close-cancelled', id: 9 }]);
  assert.equal(observedSignal.aborted, false, 'cancel ACK alone must keep guest paused until before-close-resume');
  // Duplicate cancel retry is idempotent and still does not abort before resume.
  ch2.port1.postMessage({ type: 'chariox.app-view.before-close-cancel', id: 9 });
  while (f2.length < 2) await new Promise(resolve => setTimeout(resolve, 5));
  assert.equal(observedSignal.aborted, false);
  ch2.port1.postMessage({ type: 'chariox.app-view.before-close-resume', id: 9 });
  while (!observedSignal.aborted) await new Promise(resolve => setTimeout(resolve, 5));
  releaseSlow();
  await new Promise(resolve => setTimeout(resolve, 20));
  assert.deepEqual(f2, [
    { type: 'chariox.app-view.before-close-cancelled', id: 9 },
    { type: 'chariox.app-view.before-close-cancelled', id: 9 },
  ]);
  ch2.port1.close(); ch2.port2.close();

  chariox.view.setUnsavedChanges(true);
  chariox.view.setUnsavedChanges(false);
  while (frames.length < 4) await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(frames.slice(2), [
    { type: 'chariox.app-view.unsaved-state', dirty: true },
    { type: 'chariox.app-view.unsaved-state', dirty: false },
  ]);

  channel.port1.close(); channel.port2.close();
});

test('changes pauses view_changes polling while host marks the view hidden and wakes immediately on resume', async t => {
  const { parent, deliver, chariox } = page();
  const channel = trackChannel(t);
  const seen = [];
  const change = { latest: 5, dropped: false, changes: [{ seq: 5, delta: { kind: 'sync' } }] };
  channel.port1.onmessage = event => {
    seen.push(event.data);
    const answer = seen.length === 1 ? change : quiet;
    channel.port1.postMessage({ type: 'chariox.app-view.result', id: event.data.id, ok: true, result: answer });
  };
  deliver(parent, portMessage, [channel.port2]);

  // Mark view hidden (e.g., Mail open on an inactive Desk or behind Phone home screen).
  channel.port1.postMessage({ type: 'chariox.app-view.visibility', visible: false });
  await new Promise(resolve => setTimeout(resolve, 20));

  const hiddenResult = await chariox.changes(4, 250);
  assert.deepEqual(
    { latest: hiddenResult.latest, dropped: hiddenResult.dropped, changes: [...hiddenResult.changes] },
    { latest: 4, dropped: false, changes: [] },
  );
  assert.equal(seen.length, 0, 'hidden view must make zero view_changes polls');

  // While waiting hidden, becoming visible must wake immediately and poll view_changes at once.
  const started = Date.now();
  const pending = chariox.changes(4, 1500);
  setTimeout(() => {
    channel.port1.postMessage({ type: 'chariox.app-view.visibility', visible: true });
  }, 80);
  const resumed = await pending;
  const elapsed = Date.now() - started;
  assert.deepEqual(resumed, change);
  assert.equal(seen.length, 1);
  assert.ok(elapsed < 1000, `expected immediate wake on visibility=true, took ${elapsed}ms`);

  channel.port1.close(); channel.port2.close();
});

test('chariox.view.beforeClose rejects excess overlapping requests without evicting earlier Stay controllers', async t => {
  const { parent, deliver, chariox } = page();
  const channel = trackChannel(t);
  const frames = [];
  channel.port1.onmessage = event => frames.push(event.data);
  deliver(parent, portMessage, [channel.port2]);

  let handlerCalls = 0;
  const aborted = [];
  chariox.view.beforeClose(({ signal }) => {
    const ordinal = ++handlerCalls;
    signal.addEventListener('abort', () => aborted.push(ordinal), { once: true });
    return { ok: true };
  });

  // Send 17 overlapping close requests (IDs 1..17) without cancelling any first.
  for (let id = 1; id <= 17; id += 1) {
    channel.port1.postMessage({ type: 'chariox.app-view.before-close', id });
  }
  while (frames.length < 17) await new Promise(resolve => setTimeout(resolve, 5));

  // Only the first 16 invoked the guest handler; the 17th was explicitly rejected before running handlers.
  assert.equal(handlerCalls, 16);
  const reply17 = frames.find(f => f.type === 'chariox.app-view.before-close-done' && f.id === 17);
  assert.deepEqual(reply17, {
    type: 'chariox.app-view.before-close-done',
    ok: false,
    dirty: false,
    id: 17,
    reason: 'Too many concurrent close requests',
  });

  // Unnumbered close requests are rejected BEFORE invoking guest handlers.
  const unnumberedFramesBefore = frames.length;
  channel.port1.postMessage({ type: 'chariox.app-view.before-close' });
  while (frames.length < unnumberedFramesBefore + 1) await new Promise(resolve => setTimeout(resolve, 5));
  assert.equal(handlerCalls, 16);
  assert.deepEqual(frames[unnumberedFramesBefore], {
    type: 'chariox.app-view.before-close-done',
    ok: false,
    dirty: false,
    reason: 'Close request requires a numeric id',
  });

  // Cancelling then resuming all 16 accepted IDs (including ID 1) emits cancel ACKs and fires every abort listener 1..16!
  for (let id = 1; id <= 16; id += 1) {
    channel.port1.postMessage({ type: 'chariox.app-view.before-close-cancel', id });
  }
  while (frames.filter(f => f.type === 'chariox.app-view.before-close-cancelled').length < 16) {
    await new Promise(resolve => setTimeout(resolve, 5));
  }
  assert.deepEqual(aborted, [], 'cancel ACKs alone keep all 16 controllers paused');
  for (let id = 1; id <= 16; id += 1) {
    channel.port1.postMessage({ type: 'chariox.app-view.before-close-resume', id });
  }
  while (aborted.length < 16) await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(aborted, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);

  // host-disconnected from parent aborts active controllers with VIEW_DISCONNECTED reason
  // and terminally ignores any later cancel or resume for that closeId.
  let disconnectedReason = null;
  let abortCount99 = 0;
  chariox.view.beforeClose(({ signal }) => {
    signal.addEventListener('abort', () => {
      abortCount99 += 1;
      disconnectedReason = signal.reason;
    }, { once: true });
    return { ok: false, reason: 'dirty' };
  });
  channel.port1.postMessage({ type: 'chariox.app-view.before-close', id: 99 });
  while (!frames.some(f => f.type === 'chariox.app-view.before-close-done' && f.id === 99)) {
    await new Promise(resolve => setTimeout(resolve, 5));
  }
  deliver(parent, { type: 'chariox.app-view.host-disconnected', id: 99 }, []);
  assert.equal(disconnectedReason?.code, 'VIEW_DISCONNECTED');
  const cancelsBeforeLate = frames.filter(f => f.type === 'chariox.app-view.before-close-cancelled').length;
  channel.port1.postMessage({ type: 'chariox.app-view.before-close-cancel', id: 99 });
  channel.port1.postMessage({ type: 'chariox.app-view.before-close-resume', id: 99 });
  await new Promise(resolve => setTimeout(resolve, 25));
  assert.equal(frames.filter(f => f.type === 'chariox.app-view.before-close-cancelled').length, cancelsBeforeLate);
  assert.equal(abortCount99, 1);

  channel.port1.close(); channel.port2.close();
});

test('row 1360: chariox.ui.dictation and onDictation round-trip actions and host dictation events cleanly', async () => {
  const { chariox, parent, deliver } = page();
  const channel = new MessageChannel();
  try {
    const receivedCalls = [];
    channel.port1.onmessage = event => {
      receivedCalls.push(event.data);
      channel.port1.postMessage({ type: 'chariox.app-view.result', id: event.data.id, ok: true, result: { ok: true } });
    };
    deliver(parent, portMessage, [channel.port2]);
    const events = [];
    const off = chariox.ui.onDictation(evt => events.push(evt));

    await chariox.ui.dictation('toggle');
    await chariox.ui.dictation({ action: 'stop' });
    await chariox.ui.dictation('cancel');
    assert.deepEqual(
      receivedCalls.map(c => [c.method, c.input]),
      [
        ['chariox.ui.dictation', { action: 'toggle' }],
        ['chariox.ui.dictation', { action: 'stop' }],
        ['chariox.ui.dictation', { action: 'cancel' }],
      ],
    );
    await assert.rejects(chariox.ui.dictation('bogus'), error => error.code === 'INVALID_DICTATION');

    channel.port1.postMessage({ type: 'chariox.app-view.dictation', phase: 'listening' });
    channel.port1.postMessage({ type: 'chariox.app-view.dictation', phase: 'transcribing' });
    channel.port1.postMessage({ type: 'chariox.app-view.dictation', phase: 'idle', words: 'hello mail' });
    channel.port1.postMessage({ type: 'chariox.app-view.dictation', phase: 'idle', error: 'No speech was heard.' });
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.deepEqual(events.map(e => ({ ...e })), [
      { phase: 'listening' },
      { phase: 'transcribing' },
      { phase: 'idle', words: 'hello mail' },
      { phase: 'idle', error: 'No speech was heard.' },
    ]);
    off();
  } finally {
    channel.port1.close(); channel.port2.close();
  }
});

test('chariox.ui.pickAgent gives the page the one chosen agent, or null when the person closed the list', async () => {
  const { chariox, parent, deliver } = page();
  const channel = new MessageChannel();
  try {
    const agent = { id: 'agent-1', kind: 'agent', name: 'Planner', roomId: 'room-1', roomName: 'Ops' };
    const answers = [{ ok: true, result: { agent } }, { ok: true, result: { agent: null } }, { ok: false, error: { code: 'AGENT_PICK_NOT_ALLOWED', message: 'No' } }];
    const calls = [];
    channel.port1.onmessage = event => {
      calls.push([event.data.method, event.data.input]);
      channel.port1.postMessage({ type: 'chariox.app-view.result', id: event.data.id, ...answers.shift() });
    };
    deliver(parent, portMessage, [channel.port2]);

    const picked = await chariox.ui.pickAgent();
    assert.deepEqual({ ...picked }, agent);
    assert.equal(Object.isFrozen(picked), true);
    assert.equal(await chariox.ui.pickAgent(), null);
    await assert.rejects(chariox.ui.pickAgent(), error => error.code === 'AGENT_PICK_NOT_ALLOWED');
    assert.deepEqual(calls, Array(3).fill(['chariox.ui.pickAgent', {}]));
    answers.push({ ok: true, result: { agent } });
    await chariox.ui.pickAgent({ id: 'agent-1', machineId: 'k-2' });
    assert.deepEqual(calls.at(-1), ['chariox.ui.pickAgent', { id: 'agent-1', machineId: 'k-2' }]);
  } finally {
    channel.port1.close(); channel.port2.close();
  }
});

test('changes backs off idle view_changes polling while visible instead of hammering at 1 Hz', async t => {
  // Deterministic fake clock: with 1s -> 2s -> 4s backoff across a 3.4s window,
  // polls happen at t=0, t=1000, t=3000 (3 polls instead of 4-5 at fixed 1 Hz).
  const clock = createFakeClock();
  const { chariox, seen, pollTimes, close } = feedPage([quiet], { t, clock });
  const pending = chariox.changes(4, 3400);
  await clock.flushTimers();
  assert.deepEqual(await pending, quiet);
  assert.equal(clock.now(), 3400);
  assert.deepEqual(pollTimes, [0, 1000, 3000]);
  assert.equal(seen.length, 3, `expected 3 backed-off polls in 3.4s, got ${seen.length}`);
  close();

  // Regression: libuv/Node timers can fire 1ms early on the final deadline-capped sleep
  // (t=3399 < until=3400). A deadline-capped timer completion must not fire an extra poll.
  const earlyClock = createFakeClock({ earlyMs: 1 });
  const early = feedPage([quiet], { t, clock: earlyClock });
  const earlyPending = early.chariox.changes(4, 3400);
  await earlyClock.flushTimers();
  assert.deepEqual(await earlyPending, quiet);
  assert.equal(early.seen.length, 3, `early 1ms timer wake must stay at 3 polls, got ${early.seen.length}`);
  early.close();
});

test('row 1433: host visibility messages mirror onto document.hidden, document.visibilityState, and visibilitychange', async () => {
  const listeners = [];
  const docListeners = new Map();
  let nativeHidden = false;
  class FakeDocument {
    get hidden() { return nativeHidden; }
    get visibilityState() { return nativeHidden ? 'hidden' : 'visible'; }
    addEventListener(type, fn) {
      if (!docListeners.has(type)) docListeners.set(type, new Set());
      docListeners.get(type).add(fn);
    }
    dispatchEvent(event) {
      for (const fn of docListeners.get(event.type) ?? []) fn(event);
      return true;
    }
  }
  const fakeDoc = new FakeDocument();
  const parent = {};
  const sandbox = {
    parent,
    MessageChannel,
    setTimeout,
    clearTimeout,
    Event,
    Document: FakeDocument,
    document: fakeDoc,
    addEventListener: (type, listener) => listeners.push([type, listener]),
  };
  vm.createContext(sandbox);
  vm.runInContext('(' + bootstrap.toString() + ')();', sandbox);
  const deliver = (source, data, ports) => { for (const [, listener] of listeners) listener({ source, data, ports }); };

  const transitions = [];
  fakeDoc.addEventListener('visibilitychange', () => {
    transitions.push({ hidden: fakeDoc.hidden, state: fakeDoc.visibilityState });
  });

  const channel = new MessageChannel();
  try {
    deliver(parent, portMessage, [channel.port2]);
    assert.equal(fakeDoc.hidden, false);
    assert.equal(fakeDoc.visibilityState, 'visible');

    // Switching Desk / hiding AppView must immediately mark document.hidden = true and fire visibilitychange.
    channel.port1.postMessage({ type: 'chariox.app-view.visibility', visible: false });
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal(fakeDoc.hidden, true);
    assert.equal(fakeDoc.visibilityState, 'hidden');
    assert.deepEqual(transitions, [{ hidden: true, state: 'hidden' }]);

    // Duplicate hidden push does not spam redundant events.
    channel.port1.postMessage({ type: 'chariox.app-view.visibility', visible: false });
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal(transitions.length, 1);

    // If top-level tab is natively hidden, hostVisible=true must NOT report visible.
    nativeHidden = true;
    channel.port1.postMessage({ type: 'chariox.app-view.visibility', visible: true });
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal(fakeDoc.hidden, true);
    assert.equal(transitions.length, 1);

    // Returning to visible when top-level tab is visible restores document.hidden = false and fires visibilitychange.
    nativeHidden = false;
    channel.port1.postMessage({ type: 'chariox.app-view.visibility', visible: false });
    await new Promise(resolve => setTimeout(resolve, 20));
    channel.port1.postMessage({ type: 'chariox.app-view.visibility', visible: true });
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal(fakeDoc.hidden, false);
    assert.equal(fakeDoc.visibilityState, 'visible');
    assert.deepEqual(transitions.at(-1), { hidden: false, state: 'visible' });
  } finally {
    channel.port1.close(); channel.port2.close();
  }
});

test('row 2254: content-ready waits past 1.2s for late-starting boot calls and skeleton overlays, then fires once real content paints', async t => {
  const clock = createFakeClock();
  const listeners = [];
  const posted = [];
  const parent = { postMessage: msg => posted.push({ at: clock.now(), msg }) };
  let phase = 'empty'; // 'empty' -> 'skeleton' -> 'canvas'
  const skeletonEl = { closest: sel => sel.includes('aria-busy') || sel.includes('skeleton') ? skeletonEl : null };
  const canvasEl = { width: 390, height: 700, getBoundingClientRect: () => ({ width: 390, height: 700 }) };
  const fakeDoc = {
    body: {
      get innerText() { return ''; },
      get textContent() { return ''; },
    },
    elementFromPoint: () => phase === 'skeleton' ? skeletonEl : null,
    querySelectorAll: sel => sel === 'canvas' && phase === 'canvas' ? [canvasEl] : [],
    querySelector: () => null,
  };
  const sandbox = {
    parent,
    MessageChannel,
    setTimeout: clock.setTimeout,
    clearTimeout: clock.clearTimeout,
    Date: clock.Date,
    innerWidth: 390,
    innerHeight: 844,
    document: fakeDoc,
    addEventListener: (type, listener) => listeners.push([type, listener]),
  };
  vm.createContext(sandbox);
  vm.runInContext('(' + bootstrap.toString() + ')();', sandbox);
  const deliver = (source, data, ports) => { for (const [, listener] of listeners) listener({ source, data, ports }); };

  const channel = trackChannel(t);
  let loadCallId = null;
  channel.port1.onmessage = event => {
    if (event.data?.type === 'chariox.app-view.call' && event.data.method === 'load_workbook') {
      loadCallId = event.data.id;
    }
  };
  deliver(parent, portMessage, [channel.port2]);

  // Simulate a large module that finishes parsing at t=120ms (after the first two 32ms frames),
  // shows a skeleton overlay while loading, receives load_workbook at t=900ms, and paints the
  // canvas at t=2600ms (past the old 1200ms visualDeadline).
  let loadPromise = null;
  clock.setTimeout(() => {
    phase = 'skeleton';
    loadPromise = sandbox.chariox.call('load_workbook', { offset: 0 });
  }, 120);
  clock.setTimeout(() => {
    assert.notEqual(loadCallId, null, 'late boot call must reach the host port');
    channel.port1.postMessage({ type: 'chariox.app-view.result', id: loadCallId, ok: true, result: { text: null, version: null, done: true } });
  }, 900);
  clock.setTimeout(() => {
    assert.deepEqual(posted, [], 'must not post content-ready at t=2000ms while skeleton is still covering the viewport');
  }, 2000);
  clock.setTimeout(() => {
    phase = 'canvas';
  }, 2600);

  await clock.flushTimers();
  assert.deepEqual(await loadPromise, { text: null, version: null, done: true });
  assert.equal(posted.length, 1);
  assert.equal(posted[0].msg?.type, 'chariox.app-view.content-ready');
  assert.ok(posted[0].at >= 2600 && posted[0].at <= 2700, `expected content-ready right after canvas painted at 2600ms, got ${posted[0].at}ms`);
});

test('row 2254: content-ready stays bounded when a page stays aria-busy forever', async t => {
  const clock = createFakeClock();
  const listeners = [];
  const posted = [];
  const parent = { postMessage: msg => posted.push({ at: clock.now(), msg }) };
  const stuckEl = { closest: sel => sel.includes('aria-busy') ? stuckEl : null };
  const sandbox = {
    parent,
    MessageChannel,
    setTimeout: clock.setTimeout,
    clearTimeout: clock.clearTimeout,
    Date: clock.Date,
    innerWidth: 390,
    innerHeight: 844,
    document: {
      body: { innerText: '', textContent: '' },
      elementFromPoint: () => stuckEl,
      querySelectorAll: () => [],
      querySelector: () => null,
    },
    addEventListener: (type, listener) => listeners.push([type, listener]),
  };
  vm.createContext(sandbox);
  vm.runInContext('(' + bootstrap.toString() + ')();', sandbox);
  const deliver = (source, data, ports) => { for (const [, listener] of listeners) listener({ source, data, ports }); };
  const channel = trackChannel(t);
  deliver(parent, portMessage, [channel.port2]);

  // Run enough fake-clock ticks to cross the bounded settle deadline (5500ms / 32ms ~ 175 ticks).
  for (let i = 0; i < 3; i += 1) await clock.flushTimers();
  assert.equal(posted.length, 1);
  assert.equal(posted[0].msg?.type, 'chariox.app-view.content-ready');
  assert.ok(posted[0].at >= 5000 && posted[0].at <= 6000, `expected bounded deadline around 5.5s, got ${posted[0].at}ms`);
});

test('the notification picker carries an optional workflow choice and only the known agent', () => {
  const request = input => validateReservedCall('chariox.ui.pickAgent', input).input;
  assert.deepEqual(request({ includeWorkflows: true, extra: 'ignored' }), { includeWorkflows: true });
  assert.deepEqual(request({ id: 'planner', includeWorkflows: true }), { id: 'planner', includeWorkflows: true });
  assert.deepEqual(request({ includeWorkflows: false }), {});
  assert.throws(() => request({ includeWorkflows: 'yes' }), { code: 'INVALID_AGENT_PICK' });
});

test('notification picker forwards only bounded field coordinates', () => {
  const request = anchor => validateReservedCall('chariox.ui.pickAgent', { includeWorkflows: true, anchor }).input;
  const anchor = { left: 0.3, right: 0.7, top: 0.1, bottom: 0.2 };
  assert.deepEqual(request({ ...anchor, unknown: 1 }), { includeWorkflows: true, anchor });
  for (const bad of [null, {}, { ...anchor, left: -1 }, { ...anchor, bottom: 1.1 }, { ...anchor, top: 0.8 }]) {
    assert.throws(() => request(bad), { code: 'INVALID_AGENT_PICK' });
  }
});
