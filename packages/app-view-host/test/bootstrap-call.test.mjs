// MP-08 / MP-09 / MP-10 / MP-11 AV3-AV6 slice 1 — the page SDK shim, run exactly as the App document serializes it.
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { bootstrap } from '../bootstrap.mjs';

function page() {
  const listeners = [];
  const parent = {};
  const sandbox = { parent, MessageChannel, setTimeout, addEventListener: (type, listener) => listeners.push([type, listener]) };
  vm.createContext(sandbox);
  vm.runInContext('(' + bootstrap.toString() + ')();', sandbox);
  const deliver = (source, data, ports) => { for (const [, listener] of listeners) listener({ source, data, ports }); };
  return { sandbox, parent, deliver, chariox: sandbox.chariox };
}
const portMessage = { type: 'chariox.app-view.port' };
const next = port => new Promise(resolve => { port.onmessage = event => resolve(event.data); });

test('window.chariox is a frozen surface of the call, change feed, chrome UI, navigation, and handoff APIs', () => {
  const { sandbox, chariox } = page();
  assert.deepEqual(Object.keys(chariox), ['call', 'changes', 'ui', 'view', 'onNavigate']);
  assert.equal(Object.isFrozen(chariox), true);
  assert.equal(Object.isFrozen(chariox.ui), true);
  assert.equal(Object.isFrozen(chariox.view), true);
  assert.deepEqual(Object.keys(chariox.ui), ['setFooter', 'onFooterAction', 'setAgentPane', 'setAgentPanel', 'onExternalFiles']);
  assert.deepEqual(Object.keys(chariox.view), ['initialDraft', 'beforeUpdate', 'onHandoff', 'onHandoffRestore', 'onHandoffInput', 'onHandoffAbort', 'handoffApplied', 'draftConflict']);
  assert.equal(chariox.view.initialDraft, null);
  assert.equal(Object.getOwnPropertyDescriptor(sandbox, 'chariox').configurable, false);
  assert.equal(Object.getOwnPropertyDescriptor(sandbox, 'chariox').writable, false);
});

test('a call made before the host delivers the port waits, then travels and resolves with the typed result', async () => {
  const { parent, deliver, chariox } = page();
  const channel = new MessageChannel();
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

test('only the first port from the parent is taken; other windows and later ports are ignored', async () => {
  const { parent, deliver, chariox } = page();
  const stranger = new MessageChannel(), first = new MessageChannel(), later = new MessageChannel();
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

test('an input that cannot be sent rejects the call and leaves nothing waiting', async () => {
  const { parent, deliver, chariox } = page();
  const channel = new MessageChannel();
  deliver(parent, portMessage, [channel.port2]);
  await assert.rejects(chariox.call('add_note', { text: () => {} }), error => error.name === 'DataCloneError' || /clone/i.test(error.message));
  const answered = next(channel.port1);
  chariox.call('list_notes', {});
  assert.equal((await answered).id, 1, 'the next call is numbered after the refused one');
  channel.port1.close(); channel.port2.close();
});

test('an answer that is not for a waiting call is ignored', async () => {
  const { parent, deliver, chariox } = page();
  const channel = new MessageChannel();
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
function feedPage(answers) {
  const { parent, deliver, chariox } = page();
  const channel = new MessageChannel();
  const seen = [];
  channel.port1.onmessage = event => {
    seen.push(event.data);
    const answer = answers.length > 1 ? answers.shift() : answers[0];
    channel.port1.postMessage({ type: 'chariox.app-view.result', id: event.data.id, ok: true, result: answer });
  };
  deliver(parent, portMessage, [channel.port2]);
  return { chariox, seen, close: () => { channel.port1.close(); channel.port2.close(); } };
}
const quiet = { latest: 4, dropped: false, changes: [] };

test('changes reads the feed after a position and returns at once when there is something to apply', async () => {
  const change = { latest: 5, dropped: false, changes: [{ seq: 5, delta: { x: 1 } }] };
  const { chariox, seen, close } = feedPage([change]);
  assert.deepEqual(await chariox.changes(4, 5000), change);
  assert.deepEqual(seen.map(({ method, input }) => [method, input]), [['view_changes', { since: 4 }]]);
  close();
});

test('changes without a wait asks once, and with a wait asks again until a change arrives or the time is up', async () => {
  const change = { latest: 5, dropped: false, changes: [{ seq: 5, delta: {} }] };
  const once = feedPage([quiet]);
  assert.deepEqual(await once.chariox.changes(4), quiet);
  assert.equal(once.seen.length, 1);
  once.close();
  const waiting = feedPage([quiet, quiet, change]);
  assert.deepEqual(await waiting.chariox.changes(4, 5000), change);
  assert.equal(waiting.seen.length, 3);
  waiting.close();
  const expired = feedPage([quiet]);
  const started = Date.now();
  assert.deepEqual(await expired.chariox.changes(4, 1200), quiet);
  assert.ok(Date.now() - started >= 1100 && expired.seen.length >= 2 && expired.seen.length <= 3);
  expired.close();
});

test('a reader that fell behind is told at once, whatever it waits', async () => {
  const behind = { latest: 300, dropped: true, changes: [{ seq: 173, delta: {} }] };
  const { chariox, seen, close } = feedPage([behind]);
  assert.deepEqual(await chariox.changes(0, 5000), behind);
  assert.equal(seen.length, 1);
  close();
});

test('changes refuses a position and a wait that are not numbers', async () => {
  const { chariox, seen, close } = feedPage([quiet]);
  await assert.rejects(chariox.changes('4'), error => error.name === 'TypeError');
  await assert.rejects(chariox.changes(4, -1), error => error.name === 'TypeError');
  assert.deepEqual(seen, []);
  close();
});

test('chariox.call normalizes bounded snake_case and camelCase call options and rejects invalid options cleanly', async () => {
  const { parent, deliver, chariox } = page();
  const channel = new MessageChannel();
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

test('changes pauses view_changes polling while host marks the view hidden and wakes immediately on resume', async () => {
  const { parent, deliver, chariox } = page();
  const channel = new MessageChannel();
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

test('changes backs off idle view_changes polling while visible instead of hammering at 1 Hz', async () => {
  const { chariox, seen, close } = feedPage([quiet]);
  const started = Date.now();
  assert.deepEqual(await chariox.changes(4, 3400), quiet);
  const elapsed = Date.now() - started;
  assert.ok(elapsed >= 3300, `expected full wait window, got ${elapsed}ms`);
  // With 1s -> 2s -> 4s backoff: t=0, t=1s, t=3s (3 polls instead of 4-5 at fixed 1 Hz).
  assert.ok(seen.length <= 3, `expected <= 3 backed-off polls in 3.4s, got ${seen.length}`);
  close();
});
