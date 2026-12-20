// MP-08 / MP-09 / MP-10 / MP-11 AV3-AV6 slice 1 — the page-to-backend call port, without a browser.
import test from 'node:test';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import {
  BEFORE_CLOSE,
  BEFORE_CLOSE_CANCEL,
  BEFORE_CLOSE_CANCELLED,
  BEFORE_CLOSE_DONE,
  BEFORE_CLOSE_RESUME,
  EXTERNAL_FILES,
  VISIBILITY,
  MAX_CALL_ENTITY_ID_CHARS,
  MAX_CALL_OPERATION_ID_CHARS,
  MAX_CALL_REVISION_CHARS,
  MAX_EXTERNAL_FILES,
  MAX_EXTERNAL_FILE_NAME_CHARS,
  MAX_HOST_DRAFT_BYTES,
  MAX_INPUT_BYTES,
  MAX_METHOD_LENGTH,
  MAX_PENDING_CALLS,
  UNSAVED_STATE,
  readAnswer,
  readBeforeCloseCancelled,
  readBeforeCloseDone,
  readCall,
  readHostEvent,
  readUnsavedState,
  relayCalls,
  sendExternalFiles,
  sendHostEvent,
  serveCalls,
} from '../call-bridge.mjs';

const call = (id, method = 'add_note', input = { text: 'a' }) => ({ type: 'chariox.app-view.call', id, method, input });
const next = port => new Promise(resolve => { port.onmessage = event => resolve(event.data); });
const close = (...ports) => { for (const port of ports) port.close(); };

test('only a well-formed call is read; the method and input are bounded', () => {
  assert.deepEqual(readCall(call(1)), { id: 1, method: 'add_note', input: { text: 'a' } });
  assert.deepEqual(readCall(call(0, 'list_notes', {})), { id: 0, method: 'list_notes', input: {} });
  for (const bad of [null, 'x', [], call(-1), call(1.5), call(2 ** 53), call('1'), call(1, ''), call(1, 7), call(1, 'm'.repeat(MAX_METHOD_LENGTH + 1)),
    { ...call(1), extra: true }, { ...call(1), type: 'other' }, { ...call(1), input: undefined }, call(1, 'm', () => {}), call(1, 'm', 1n),
    call(1, 'm', 'x'.repeat(MAX_INPUT_BYTES + 1))]) assert.equal(readCall(bad), null, String(bad?.input ?? bad).slice(0, 60));
  const cycle = {}; cycle.self = cycle;
  assert.equal(readCall(call(1, 'm', cycle)), null);
});

test('only a well-formed answer is read', () => {
  assert.deepEqual(readAnswer({ type: 'chariox.app-view.result', id: 3, ok: true, result: { a: 1 } }), { id: 3, ok: true, result: { a: 1 } });
  assert.deepEqual(readAnswer({ type: 'chariox.app-view.result', id: 3, ok: false, error: { code: 'INVALID_INPUT', message: 'bad' } }), { id: 3, ok: false, error: { code: 'INVALID_INPUT', message: 'bad' } });
  for (const bad of [null, { type: 'chariox.app-view.result', id: 3 }, { type: 'chariox.app-view.result', id: 3, ok: false }, { type: 'chariox.app-view.result', id: 3, ok: false, error: { code: 1, message: 'x' } },
    { type: 'chariox.app-view.result', id: -3, ok: true, result: null }]) assert.equal(readAnswer(bad), null);
});

test('a served call answers the typed result, and a failure as a coded error without internals', async () => {
  const { port1: client, port2: peer } = new MessageChannel();
  const stop = serveCalls(client, async (method, input) => {
    if (method === 'ok') return { echoed: input };
    if (method === 'coded') throw Object.assign(new Error('Input does not match the declared schema'), { code: 'INVALID_INPUT' });
    throw new Error('/home/owner/secret.db: permission denied');
  });
  peer.postMessage(call(1, 'ok', { v: 1 }));
  assert.deepEqual(await next(peer), { type: 'chariox.app-view.result', id: 1, ok: true, result: { echoed: { v: 1 } } });
  peer.postMessage(call(2, 'coded', {}));
  assert.deepEqual(await next(peer), { type: 'chariox.app-view.result', id: 2, ok: false, error: { code: 'INVALID_INPUT', message: 'Input does not match the declared schema' } });
  peer.postMessage(call(3, 'boom', {}));
  assert.deepEqual(await next(peer), { type: 'chariox.app-view.result', id: 3, ok: false, error: { code: 'CALL_FAILED', message: 'The call did not complete' } });
  stop(); close(client, peer);
});

test('a malformed message on the served port is ignored and a flood is refused beyond the pending bound', async () => {
  const { port1: client, port2: peer } = new MessageChannel();
  const release = [];
  const stop = serveCalls(client, () => new Promise(resolve => release.push(resolve)));
  peer.postMessage({ nonsense: true });
  const answers = [];
  peer.onmessage = event => answers.push(event.data);
  for (let id = 0; id < MAX_PENDING_CALLS + 2; id++) peer.postMessage(call(id));
  while (answers.length < 2) await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(answers.map(row => [row.ok, row.error?.code]), [[false, 'TOO_MANY_CALLS'], [false, 'TOO_MANY_CALLS']]);
  assert.equal(release.length, MAX_PENDING_CALLS);
  stop(); close(client, peer);
});

test('the relay gives each call its own number toward the client and returns the answer under the page number', async () => {
  const app = new MessageChannel(), client = new MessageChannel();
  const stop = relayCalls(app.port1, client.port1);
  app.port2.postMessage(call(7, 'list_notes', {}));
  app.port2.postMessage(call(7, 'list_notes', { again: true }));
  const seen = [];
  client.port2.onmessage = event => seen.push(event.data);
  while (seen.length < 2) await new Promise(resolve => setTimeout(resolve, 5));
  assert.notEqual(seen[0].id, seen[1].id, 'a page cannot collide its own call numbers');
  const answers = [];
  app.port2.onmessage = event => answers.push(event.data);
  client.port2.postMessage({ type: 'chariox.app-view.result', id: seen[1].id, ok: true, result: 'second' });
  client.port2.postMessage({ type: 'chariox.app-view.result', id: seen[0].id, ok: true, result: 'first' });
  client.port2.postMessage({ type: 'chariox.app-view.result', id: 9999, ok: true, result: 'unknown' });
  while (answers.length < 2) await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(answers, [{ type: 'chariox.app-view.result', id: 7, ok: true, result: 'second' }, { type: 'chariox.app-view.result', id: 7, ok: true, result: 'first' }]);
  stop(); close(app.port1, app.port2, client.port1, client.port2);
});

test('the relay refuses a malformed page call by number and ends pending calls when stopped', async () => {
  const app = new MessageChannel(), client = new MessageChannel();
  const stop = relayCalls(app.port1, client.port1);
  const answers = [];
  app.port2.onmessage = event => answers.push(event.data);
  app.port2.postMessage(call(1, 'x'.repeat(MAX_METHOD_LENGTH + 1)));
  app.port2.postMessage(call(2));
  while (answers.length < 1) await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(answers[0], { type: 'chariox.app-view.result', id: 1, ok: false, error: { code: 'INVALID_CALL', message: 'The call is not a method name and a JSON input' } });
  stop();
  while (answers.length < 2) await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(answers[1], { type: 'chariox.app-view.result', id: 2, ok: false, error: { code: 'VIEW_CLOSED', message: 'The App view closed' } });
  close(app.port1, app.port2, client.port1, client.port2);
});

test('a call without an integer number cannot be answered, so it is dropped', async () => {
  const app = new MessageChannel(), client = new MessageChannel();
  const stop = relayCalls(app.port1, client.port1);
  const answers = [];
  app.port2.onmessage = event => answers.push(event.data);
  app.port2.postMessage({ type: 'chariox.app-view.call', method: 'm', input: {} });
  await new Promise(resolve => setTimeout(resolve, 30));
  assert.deepEqual(answers, []);
  stop(); close(app.port1, app.port2, client.port1, client.port2);
});

test('readCall validates bounded allow-listed call options and rejects unknown or malformed fields', () => {
  const validDraftRef = {
    ref_id: 'draft-ref-1',
    total_bytes: MAX_HOST_DRAFT_BYTES,
    sha256: 'a'.repeat(64),
    entity_id: 'doc-1',
    base_revision: 'rev-3',
  };
  const validOptions = {
    handoff_replay: true,
    operation_id: 'handoff:h-1:0:0:0',
    expected_state_revision: 'rev-3',
    draft_ref: validDraftRef,
  };
  assert.deepEqual(
    readCall({ ...call(4, 'save_doc', { body: 'v2' }), options: validOptions }),
    { id: 4, method: 'save_doc', input: { body: 'v2' }, options: validOptions },
  );
  assert.deepEqual(
    readCall({
      ...call(5, 'save_doc', {}),
      options: {
        expected_state_revision: '',
        draft_ref: { ...validDraftRef, total_bytes: 0, base_revision: '' },
      },
    }),
    {
      id: 5,
      method: 'save_doc',
      input: {},
      options: {
        expected_state_revision: '',
        draft_ref: { ...validDraftRef, total_bytes: 0, base_revision: '' },
      },
    },
  );
  // Empty options object normalizes to omitted options.
  assert.deepEqual(readCall({ ...call(6, 'list_notes', {}), options: {} }), { id: 6, method: 'list_notes', input: {} });

  const invalidOptions = [
    null,
    undefined,
    'bad',
    [],
    { extra: true },
    { scope_id: 'spoofed' },
    { prepare_save: true },
    { handoffReplay: true },
    { handoff_replay: 'yes' },
    { operation_id: '' },
    { operation_id: '   ' },
    { operation_id: 'x'.repeat(MAX_CALL_OPERATION_ID_CHARS + 1) },
    { operation_id: 'op\n1' },
    { expected_state_revision: 123 },
    { expected_state_revision: 'r'.repeat(MAX_CALL_REVISION_CHARS + 1) },
    { expected_state_revision: 'rev\x001' },
    { draft_ref: null },
    { draft_ref: { ...validDraftRef, extra: 1 } },
    { draft_ref: { ...validDraftRef, ref_id: '' } },
    { draft_ref: { ...validDraftRef, ref_id: 'bad/ref' } },
    { draft_ref: { ...validDraftRef, ref_id: 'bad ref' } },
    { draft_ref: { ...validDraftRef, ref_id: 'r'.repeat(MAX_CALL_OPERATION_ID_CHARS + 1) } },
    { draft_ref: { ...validDraftRef, total_bytes: -1 } },
    { draft_ref: { ...validDraftRef, total_bytes: 1.5 } },
    { draft_ref: { ...validDraftRef, total_bytes: MAX_HOST_DRAFT_BYTES + 1 } },
    { draft_ref: { ...validDraftRef, sha256: 'a'.repeat(63) } },
    { draft_ref: { ...validDraftRef, sha256: 'A'.repeat(64) } },
    { draft_ref: { ...validDraftRef, sha256: 'g'.repeat(64) } },
    { draft_ref: { ...validDraftRef, sha256: 'sha256:' + 'a'.repeat(64) } },
    { draft_ref: { ...validDraftRef, entity_id: '' } },
    { draft_ref: { ...validDraftRef, entity_id: 'e'.repeat(MAX_CALL_ENTITY_ID_CHARS + 1) } },
    { draft_ref: { ...validDraftRef, base_revision: 'b'.repeat(MAX_CALL_REVISION_CHARS + 1) } },
    { draft_ref: { ref_id: 'r1', total_bytes: 10, sha256: 'a'.repeat(64), entity_id: 'e1' } },
  ];
  for (const options of invalidOptions) {
    assert.equal(readCall({ ...call(1, 'save_doc', {}), options }), null, `expected rejection for ${JSON.stringify(options)}`);
  }
});

test('relayCalls and serveCalls forward validated call options as a 3rd arg and keep 2-arg calls compatible', async () => {
  const app = new MessageChannel();
  const client = new MessageChannel();
  const received = [];
  const stopRelay = relayCalls(app.port1, client.port1);
  const stopServe = serveCalls(client.port2, async (...args) => {
    received.push({ argCount: args.length, method: args[0], input: args[1], options: args[2] });
    return { ok: true, argCount: args.length };
  });

  const options = {
    handoff_replay: true,
    operation_id: 'handoff:h-42:1:0:0',
    expected_state_revision: 'rev-7',
    draft_ref: {
      ref_id: 'ref-42',
      total_bytes: 256,
      sha256: 'b'.repeat(64),
      entity_id: 'doc-42',
      base_revision: 'rev-7',
    },
  };
  app.port2.postMessage(call(1, 'plain_call', { x: 1 }));
  assert.deepEqual(await next(app.port2), { type: 'chariox.app-view.result', id: 1, ok: true, result: { ok: true, argCount: 2 } });

  app.port2.postMessage({ ...call(2, 'replay_call', { x: 2 }), options });
  assert.deepEqual(await next(app.port2), { type: 'chariox.app-view.result', id: 2, ok: true, result: { ok: true, argCount: 3 } });

  // Malformed options frame is rejected by relayCalls with INVALID_CALL and never reaches serveCalls.
  app.port2.postMessage({ ...call(3, 'evil_call', {}), options: { scope_id: 'other-view' } });
  assert.deepEqual(await next(app.port2), {
    type: 'chariox.app-view.result',
    id: 3,
    ok: false,
    error: { code: 'INVALID_CALL', message: 'The call is not a method name and a JSON input' },
  });

  assert.deepEqual(received, [
    { argCount: 2, method: 'plain_call', input: { x: 1 }, options: undefined },
    { argCount: 3, method: 'replay_call', input: { x: 2 }, options },
  ]);
  stopServe();
  stopRelay();
  close(app.port1, app.port2, client.port1, client.port2);
});

test('readHostEvent and sendExternalFiles validate bounded external-files envelopes and reject paths or malformed payloads', async () => {
  assert.deepEqual(
    readHostEvent({ type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: 'notes.txt', bytes: 42 }] }),
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: 'notes.txt', bytes: 42 }] },
  );
  assert.deepEqual(
    readHostEvent({
      type: EXTERNAL_FILES,
      grant_ids: ['g-1'],
      files: [
        { name: 'a..b.txt', bytes: 10 },
        { name: 'draft...pdf', bytes: 20 },
        { name: '2025..2026.csv', bytes: 30 },
      ],
    }),
    {
      type: EXTERNAL_FILES,
      grant_ids: ['g-1'],
      files: [
        { name: 'a..b.txt', bytes: 10 },
        { name: 'draft...pdf', bytes: 20 },
        { name: '2025..2026.csv', bytes: 30 },
      ],
    },
  );
  assert.deepEqual(
    readHostEvent({ type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [] }),
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [] },
  );

  const invalidEnvelopes = [
    { type: EXTERNAL_FILES, grant_ids: [], files: [] },
    { type: EXTERNAL_FILES, grant_ids: Array.from({ length: MAX_EXTERNAL_FILES + 1 }, (_, i) => `g-${i}`), files: [] },
    { type: EXTERNAL_FILES, grant_ids: [''], files: [] },
    { type: EXTERNAL_FILES, grant_ids: ['   '], files: [] },
    { type: EXTERNAL_FILES, grant_ids: ['g'.repeat(MAX_CALL_OPERATION_ID_CHARS + 1)], files: [] },
    { type: EXTERNAL_FILES, grant_ids: ['g\n1'], files: [] },
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: Array.from({ length: MAX_EXTERNAL_FILES + 1 }, (_, i) => ({ name: `f${i}.txt`, bytes: 1 })) },
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: '/Users/owner/secret.txt', bytes: 10 }] },
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: 'dir\\secret.txt', bytes: 10 }] },
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: '../secret.txt', bytes: 10 }] },
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: '..', bytes: 10 }] },
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: '.', bytes: 10 }] },
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: 'bad\x00.txt', bytes: 10 }] },
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: 'x'.repeat(MAX_EXTERNAL_FILE_NAME_CHARS + 1), bytes: 10 }] },
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: 'notes.txt', bytes: -1 }] },
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: 'notes.txt', bytes: 1.5 }] },
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: 'notes.txt', bytes: 42, extra: true }] },
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [], extra: true },
  ];
  for (const bad of invalidEnvelopes) {
    assert.equal(readHostEvent(bad), null, `expected rejection for ${JSON.stringify(bad)}`);
  }

  const { port1: host, port2: peer } = new MessageChannel();
  const seen = [];
  peer.onmessage = event => seen.push(event.data);

  await sendExternalFiles(host, { grantIds: ['g-1'], files: [{ name: 'notes.txt', bytes: 42 }] });
  await sendExternalFiles(host, { grant_ids: ['g-2'], files: [{ name: 'budget.csv', bytes: 0 }] });
  while (seen.length < 2) await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(seen, [
    { type: EXTERNAL_FILES, grant_ids: ['g-1'], files: [{ name: 'notes.txt', bytes: 42 }] },
    { type: EXTERNAL_FILES, grant_ids: ['g-2'], files: [{ name: 'budget.csv', bytes: 0 }] },
  ]);

  const badPayloads = [
    null,
    { grantIds: [], files: [] },
    { grantIds: ['g-1'], grant_ids: ['g-1'], files: [] },
    { grantIds: ['g-1'], files: [{ name: '/etc/passwd', bytes: 1 }] },
    { grantIds: ['g-1'], files: [{ name: 'a.txt', bytes: -5 }] },
    { grantIds: ['g-1'], files: [], extra: 1 },
  ];
  for (const bad of badPayloads) {
    await assert.rejects(sendExternalFiles(host, bad), error => error.code === 'INVALID_HOST_EVENT');
  }
  await new Promise(resolve => setTimeout(resolve, 20));
  assert.equal(seen.length, 2, 'rejected external-files payloads must not post any message');

  close(host, peer);
});

test('before-close-done and unsaved-state frames are validated and relayed cleanly', async () => {
  assert.equal(readHostEvent({ type: BEFORE_CLOSE }), null);
  assert.deepEqual(readHostEvent({ type: BEFORE_CLOSE, id: 4 }), { type: BEFORE_CLOSE, id: 4 });
  assert.equal(readHostEvent({ type: BEFORE_CLOSE, id: -1 }), null);
  assert.deepEqual(readHostEvent({ type: BEFORE_CLOSE_CANCEL, id: 4 }), { type: BEFORE_CLOSE_CANCEL, id: 4 });
  assert.equal(readHostEvent({ type: BEFORE_CLOSE_CANCEL }), null);
  assert.deepEqual(readHostEvent({ type: BEFORE_CLOSE_RESUME, id: 4 }), { type: BEFORE_CLOSE_RESUME, id: 4 });
  assert.equal(readHostEvent({ type: BEFORE_CLOSE_RESUME }), null);
  assert.deepEqual(readBeforeCloseCancelled({ type: BEFORE_CLOSE_CANCELLED, id: 4 }), { type: BEFORE_CLOSE_CANCELLED, id: 4 });
  assert.equal(readBeforeCloseCancelled({ type: BEFORE_CLOSE_CANCELLED }), null);

  assert.deepEqual(readBeforeCloseDone({ type: BEFORE_CLOSE_DONE, ok: true, id: 4 }), {
    type: BEFORE_CLOSE_DONE,
    ok: true,
    id: 4,
  });
  assert.deepEqual(
    readBeforeCloseDone({ type: BEFORE_CLOSE_DONE, ok: false, id: 4, reason: 'You have unsaved changes', draft: '{"content":"private"}' }),
    { type: BEFORE_CLOSE_DONE, ok: false, id: 4, reason: 'You have unsaved changes', draft: '{"content":"private"}' },
  );
  assert.equal(readBeforeCloseDone({ type: BEFORE_CLOSE_DONE }), null);
  assert.equal(readBeforeCloseDone({ type: BEFORE_CLOSE_DONE, ok: false, reason: 'x'.repeat(513) }), null);

  assert.deepEqual(readUnsavedState({ type: UNSAVED_STATE, dirty: true }), { type: UNSAVED_STATE, dirty: true });
  assert.deepEqual(readUnsavedState({ type: UNSAVED_STATE, dirty: false }), { type: UNSAVED_STATE, dirty: false });
  assert.equal(readUnsavedState({ type: UNSAVED_STATE, dirty: 'yes' }), null);
  assert.equal(readUnsavedState({ type: UNSAVED_STATE, dirty: true, extra: 1 }), null);

  const app = new MessageChannel();
  const client = new MessageChannel();
  const stop = relayCalls(app.port1, client.port1);
  const clientSeen = [];
  client.port2.onmessage = event => clientSeen.push(event.data);

  app.port2.postMessage({ type: BEFORE_CLOSE_DONE, ok: false, id: 2, reason: 'You have unsaved changes' });
  app.port2.postMessage({ type: BEFORE_CLOSE_CANCELLED, id: 2 });
  app.port2.postMessage({ type: UNSAVED_STATE, dirty: true });
  app.port2.postMessage({ type: UNSAVED_STATE, dirty: 'bad' });
  while (clientSeen.length < 3) await new Promise(resolve => setTimeout(resolve, 5));
  await new Promise(resolve => setTimeout(resolve, 20));
  assert.deepEqual(clientSeen, [
    { type: BEFORE_CLOSE_DONE, ok: false, id: 2, reason: 'You have unsaved changes' },
    { type: BEFORE_CLOSE_CANCELLED, id: 2 },
    { type: UNSAVED_STATE, dirty: true },
  ]);

  stop();
  close(app.port1, app.port2, client.port1, client.port2);
});

test('readHostEvent and sendHostEvent validate chariox.app-view.visibility strictly', async () => {
  assert.deepEqual(readHostEvent({ type: VISIBILITY, visible: false }), { type: VISIBILITY, visible: false });
  assert.deepEqual(readHostEvent({ type: VISIBILITY, visible: true }), { type: VISIBILITY, visible: true });
  for (const bad of [
    { type: VISIBILITY },
    { type: VISIBILITY, visible: 1 },
    { type: VISIBILITY, visible: 'true' },
    { type: VISIBILITY, visible: false, extra: 1 },
  ]) {
    assert.equal(readHostEvent(bad), null, JSON.stringify(bad));
  }
  const { port1: host, port2: peer } = new MessageChannel();
  const seen = [];
  peer.onmessage = event => seen.push(event.data);
  await sendHostEvent(host, { type: VISIBILITY, visible: false });
  await sendHostEvent(host, { type: VISIBILITY, visible: true });
  while (seen.length < 2) await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(seen, [
    { type: VISIBILITY, visible: false },
    { type: VISIBILITY, visible: true },
  ]);
  await assert.rejects(sendHostEvent(host, { type: VISIBILITY, visible: 'nope' }), error => error.code === 'INVALID_HOST_EVENT');
  close(host, peer);
});
