// Stage 1 App View Host Client Bridge & Handoff API:
// covers ui.setFooter / ui.onFooterAction, ui.setAgentPane / setAgentPanel,
// onNavigate (buffered + immediate), and view.beforeUpdate / onHandoff / initialDraft /
// handoffApplied / onHandoffInput / onHandoffAbort with <= 192 KiB SHA-256 chunked drafts.
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { bootstrap } from '../bootstrap.mjs';
import {
  BEFORE_UPDATE,
  FOOTER_ACTION,
  HANDOFF_ABORT,
  HANDOFF_DRAFT_CHUNK,
  HANDOFF_INPUT,
  HANDOFF_RESTORE,
  MAX_DRAFT_CHUNK_BYTES,
  MAX_INLINE_DRAFT_BYTES,
  NAVIGATE,
  readDraftChunk,
  readHostEvent,
  relayCalls,
  sendHostEvent,
  serveCalls,
  sha256Digest,
} from '../call-bridge.mjs';

const plainJson = value => JSON.parse(JSON.stringify(value));

function createWiredPage(t, backendCall, options = {}) {
  const listeners = [];
  const parent = {};
  const sandbox = {
    parent,
    MessageChannel,
    setTimeout,
    clearTimeout,
    TextEncoder,
    TextDecoder,
    atob,
    btoa,
    crypto: options.withoutCrypto ? undefined : crypto,
    document: options.document,
    addEventListener: (type, listener) => listeners.push([type, listener]),
  };
  vm.createContext(sandbox);
  vm.runInContext('(' + bootstrap.toString() + ')();', sandbox);

  const pageToHost = new MessageChannel();
  const hostToClient = new MessageChannel();
  const observedHostFrames = [];

  const origPostToClient = hostToClient.port1.postMessage.bind(hostToClient.port1);
  hostToClient.port1.postMessage = message => {
    observedHostFrames.push({ direction: 'app->client', message });
    if (options.tamperAppToClient) message = options.tamperAppToClient(message);
    return origPostToClient(message);
  };
  const origPostToApp = pageToHost.port1.postMessage.bind(pageToHost.port1);
  pageToHost.port1.postMessage = message => {
    observedHostFrames.push({ direction: 'client->app', message });
    if (options.tamperClientToApp) message = options.tamperClientToApp(message);
    return origPostToApp(message);
  };

  const stopRelay = relayCalls(pageToHost.port1, hostToClient.port1);
  const stopServe = serveCalls(hostToClient.port2, backendCall);

  const deliverPort = () => {
    for (const [, listener] of listeners) listener({ source: parent, data: { type: 'chariox.app-view.port' }, ports: [pageToHost.port2] });
  };
  if (options.deferPort !== true) deliverPort();

  let closed = false;
  const close = () => {
    if (closed) return;
    closed = true;
    stopRelay();
    stopServe();
    pageToHost.port1.close();
    pageToHost.port2.close();
    hostToClient.port1.close();
    hostToClient.port2.close();
  };
  t.after(close);

  return {
    sandbox,
    chariox: sandbox.chariox,
    clientPort: hostToClient.port2,
    rawPagePort: pageToHost.port2,
    observedHostFrames,
    deliverPort,
    send: event => sendHostEvent(hostToClient.port2, event),
    close,
  };
}

async function waitFor(condition, label, timeoutMs = 3000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (condition()) return;
    await new Promise(resolve => setTimeout(resolve, 10));
  }
  assert.fail(`Timed out waiting for: ${label}`);
}

test('ui.setFooter and ui.onFooterAction roundtrip declarative items and reject invalid payloads at guest and host', async t => {
  const calls = [];
  const rig = createWiredPage(t, async (method, input) => {
    calls.push({ method, input });
    if (method === 'chariox.ui.setFooter') return { ok: true, count: input.items.length };
    throw Object.assign(new Error('unexpected'), { code: 'UNKNOWN' });
  });

  // Array form and { items } form both normalize cleanly.
  const res1 = await rig.chariox.ui.setFooter([
    { kind: 'status', id: 'sync', text: 'Synced\n2s\tago', tone: 'muted', icon: 'check' },
    { kind: 'separator' },
    { kind: 'button', id: 'export', label: 'Export CSV', icon: 'download', variant: 'primary' },
    { kind: 'toggle', id: 'wrap', label: 'Wrap lines', pressed: true },
  ]);
  assert.deepEqual(plainJson(res1), { ok: true, count: 4 });
  assert.equal(calls[0].method, 'chariox.ui.setFooter');
  assert.equal(calls[0].input.items[0].text, 'Synced 2s ago', 'control chars are stripped to plain single-line text');

  const res2 = await rig.chariox.ui.setFooter({ items: [{ kind: 'button', id: 'save', label: 'Save' }] });
  assert.deepEqual(plainJson(res2), { ok: true, count: 1 });

  // Invalid payloads reject at guest with INVALID_FOOTER without ever hitting backend.
  const callCountBefore = calls.length;
  const badFooters = [
    null,
    'not-an-array',
    [{ kind: 'html', text: '<script>alert(1)</script>' }],
    [{ kind: 'button', id: 'bad id!', label: 'Click' }],
    [{ kind: 'button', id: 'dup', label: 'A' }, { kind: 'toggle', id: 'dup', label: 'B', pressed: false }],
    [{ kind: 'button', id: 'x', label: 'Ok', icon: 'not-allowed-icon' }],
    [{ kind: 'button', id: 'x', label: '   ' }],
    [{ kind: 'button', id: 'x', label: 'a'.repeat(49) }],
    [{ kind: 'status', text: 's'.repeat(121) }],
    [{ kind: 'toggle', id: 't', label: 'Toggle' }],
    Array.from({ length: 13 }, (_, i) => ({ kind: 'separator', id: `s${i}` })),
  ];
  for (const bad of badFooters) {
    await assert.rejects(rig.chariox.ui.setFooter(bad), error => error.code === 'INVALID_FOOTER');
  }
  assert.equal(calls.length, callCountBefore, 'invalid footers never cross to backend');

  // Even a malicious guest bypassing window.chariox via raw chariox.call is blocked by relayCalls!
  await assert.rejects(
    rig.chariox.call('chariox.ui.setFooter', { items: [{ kind: 'html', text: '<b>x</b>' }] }),
    error => error.code === 'INVALID_FOOTER',
  );
  assert.equal(calls.length, callCountBefore, 'host relay blocks forged raw footer payloads');

  // Footer actions pushed from host reach subscribers as frozen events and unsubscribe cleanly.
  const actions = [];
  const unsub = rig.chariox.ui.onFooterAction(event => {
    assert.equal(Object.isFrozen(event), true);
    actions.push(plainJson(event));
  });
  await rig.send({ type: FOOTER_ACTION, id: 'export' });
  await rig.send({ type: FOOTER_ACTION, id: 'wrap', pressed: false });
  await waitFor(() => actions.length === 2, 'two footer actions delivered');
  assert.deepEqual(actions, [{ id: 'export' }, { id: 'wrap', pressed: false }]);

  unsub();
  await rig.send({ type: FOOTER_ACTION, id: 'export' });
  await new Promise(resolve => setTimeout(resolve, 30));
  assert.equal(actions.length, 2, 'unsubscribed listener receives no more events');

  assert.throws(() => rig.chariox.ui.onFooterAction('not-a-fn'), error => error.name === 'TypeError');
});

test('ui.setAgentPane and setAgentPanel deliver validated hints and host enforces user override precedence', async t => {
  let hostPane = { placement: 'hidden', size: 360, userOverridden: false };
  const rig = createWiredPage(t, async (method, input) => {
    if (method === 'chariox.ui.setAgentPane' || method === 'chariox.ui.setAgentPanel') {
      if (!hostPane.userOverridden) {
        hostPane = { ...hostPane, placement: input.placement, size: input.size ?? hostPane.size };
      }
      return { ok: true, placement: hostPane.placement, size: hostPane.size };
    }
    throw Object.assign(new Error('unexpected'), { code: 'UNKNOWN' });
  });

  const r1 = await rig.chariox.ui.setAgentPane({ placement: 'floating', size: 420, open: true });
  assert.deepEqual(plainJson(r1), { ok: true, placement: 'floating', size: 420 });

  const r2 = await rig.chariox.ui.setAgentPanel({ preset: 'prompt' });
  assert.deepEqual(plainJson(r2), { ok: true, placement: 'inline-prompt', size: 420 });

  // Simulate user override in trusted chrome: subsequent App hints do not override user choice.
  hostPane = { placement: 'right', size: 500, userOverridden: true };
  const r3 = await rig.chariox.ui.setAgentPane({ placement: 'hidden' });
  assert.equal(r3.placement, 'right', 'user override wins over App hint');

  for (const bad of [null, {}, { placement: 'top-center' }, { placement: 'right', size: 80 }, { placement: 'right', size: 1500 }, { placement: 'floating', open: 'yes' }]) {
    await assert.rejects(rig.chariox.ui.setAgentPane(bad), error => error.code === 'INVALID_AGENT_PANE');
  }
  await assert.rejects(
    rig.chariox.call('chariox.ui.setAgentPane', { placement: 'right', size: 50 }),
    error => error.code === 'INVALID_AGENT_PANE',
  );
});

test('onNavigate buffers initial deep-link routes before registration and delivers immediate routes afterwards', async t => {
  const rig = createWiredPage(t, async () => ({ ok: true }));

  // Emit initial documents route BEFORE guest registers any onNavigate listener.
  await rig.send({
    type: NAVIGATE,
    route: '/documents/doc-42',
    params: { id: 'doc-42', runtime: 'documents-node' },
  });
  await new Promise(resolve => setTimeout(resolve, 30));

  const seen = [];
  const unsub = rig.chariox.onNavigate(nav => {
    assert.equal(Object.isFrozen(nav), true);
    assert.equal(Object.isFrozen(nav.params), true);
    seen.push(plainJson(nav));
  });
  // Buffered initial route flushes synchronously on first registration.
  assert.deepEqual(seen, [{ route: '/documents/doc-42', params: { id: 'doc-42', runtime: 'documents-node' } }]);

  // Live deep links (documents-wasm & github PR route) deliver immediately.
  await rig.send({
    type: NAVIGATE,
    route: '/documents/doc-99',
    params: { id: 'doc-99', runtime: 'documents-wasm' },
  });
  await rig.send({
    type: NAVIGATE,
    route: '/pull/charioxai/chariox/1843',
    params: { owner: 'charioxai', repo: 'chariox', number: '1843' },
  });
  await waitFor(() => seen.length === 3, 'all three navigation routes delivered');
  assert.deepEqual(seen[1], { route: '/documents/doc-99', params: { id: 'doc-99', runtime: 'documents-wasm' } });
  assert.deepEqual(seen[2], { route: '/pull/charioxai/chariox/1843', params: { owner: 'charioxai', repo: 'chariox', number: '1843' } });

  // Invalid navigation envelopes are rejected at the host boundary.
  assert.equal(readHostEvent({ type: NAVIGATE, route: '', params: {} }), null);
  assert.equal(readHostEvent({ type: NAVIGATE, route: '/ok\n/bad', params: {} }), null);
  assert.equal(readHostEvent({ type: NAVIGATE, route: '/ok', params: { constructor: 'pollute' } }), null);
  await assert.rejects(rig.send({ type: NAVIGATE, route: '', params: {} }), error => error.code === 'INVALID_HOST_EVENT');

  unsub();
  await rig.send({ type: NAVIGATE, route: '/after-unsub', params: {} });
  await new Promise(resolve => setTimeout(resolve, 30));
  assert.equal(seen.length, 3);
});

test('view.beforeUpdate, onHandoff, initialDraft, onHandoffInput, and handoffApplied roundtrip a >400 KiB chunked draft with SHA-256 verification', async t => {
  // Build a ~400 KiB UTF-8 Univer-style workbook JSON containing multi-byte Unicode across chunk boundaries.
  const rows = [];
  for (let i = 0; i < 4200; i++) {
    rows.push({ id: `row-${i}`, cell: `€-formula-SUM(A${i}:Z${i})-😀-${'x'.repeat(56)}` });
  }
  const largeDraftText = JSON.stringify({ workbook: 'Q4-Budget', rows });
  const largeBytes = new TextEncoder().encode(largeDraftText);
  assert.ok(largeBytes.length > 380 * 1024 && largeBytes.length < 520 * 1024, `expected ~400 KiB draft, got ${largeBytes.length}`);
  const expectedSha = await sha256Digest(largeBytes);

  // 1) Old frame captures ~400 KiB draft in beforeUpdate.
  const capturedPrepare = [];
  const oldFrame = createWiredPage(t, async (method, input) => {
    if (method === 'chariox.view.prepareReady') {
      capturedPrepare.push(input);
      return { ok: true };
    }
    throw Object.assign(new Error('unexpected'), { code: 'UNKNOWN' });
  });

  const disposeBefore = oldFrame.chariox.view.beforeUpdate(async ctx => {
    assert.equal(ctx.handoffId, 'handoff-400k');
    assert.equal(ctx.generation, '1');
    assert.equal(ctx.nextGeneration, '2');
    return { entityId: 'wb-q4', baseRevision: 'rev-17', draft: largeDraftText };
  });

  await oldFrame.send({
    type: BEFORE_UPDATE,
    handoff_id: 'handoff-400k',
    generation: '1',
    next_generation: '2',
    deadline_ms: 5000,
  });
  await waitFor(() => capturedPrepare.length === 1, 'prepareReady received with reassembled 400 KiB draft');

  const prepared = capturedPrepare[0];
  assert.equal(prepared.ok, true);
  assert.equal(prepared.handoff_id, 'handoff-400k');
  assert.equal(prepared.draft.entity_id, 'wb-q4');
  assert.equal(prepared.draft.base_revision, 'rev-17');
  assert.equal(prepared.draft.total_bytes, largeBytes.length);
  assert.equal(prepared.draft.sha256, expectedSha);
  assert.equal(prepared.draft.draft, largeDraftText, 'reassembled UTF-8 draft matches byte-for-byte across multi-byte chunk boundaries');

  // Verify every wire chunk sent over MessagePort stayed <= 192 KiB and total envelope < 256 KiB.
  const appChunks = oldFrame.observedHostFrames.filter(f => f.direction === 'app->client' && f.message?.type === HANDOFF_DRAFT_CHUNK);
  assert.ok(appChunks.length >= 3, `expected >= 3 chunks for ~400 KiB draft, got ${appChunks.length}`);
  for (const { message } of appChunks) {
    assert.ok(message.data.length <= MAX_DRAFT_CHUNK_BYTES, 'each chunk base64 payload <= 192 KiB');
    assert.ok(JSON.stringify(message).length < 256 * 1024, 'each MessagePort frame < 256 KiB');
    assert.notEqual(readDraftChunk(message), null);
  }
  disposeBefore();
  oldFrame.close();

  // 2) Replacement frame receives the ~400 KiB draft via chunked handoff-restore, verifies SHA-256,
  //    sets initialDraft, invokes onHandoffRestore, and executes host-paced queued input replay.
  const acks = [];
  const newFrame = createWiredPage(t, async (method, input) => {
    if (method === 'chariox.view.handoffApplied') {
      acks.push(input);
      return { ok: true };
    }
    throw Object.assign(new Error('unexpected'), { code: 'UNKNOWN' });
  });

  // Deliver restore BEFORE listener registration to verify initialDraft + buffered onHandoffRestore.
  await newFrame.send({
    type: HANDOFF_RESTORE,
    handoff_id: 'handoff-400k',
    entity_id: 'wb-q4',
    base_revision: 'rev-17',
    draft: prepared.draft.draft,
    draft_ref: null,
    sha256: prepared.draft.sha256,
  });

  await waitFor(() => newFrame.chariox.view.initialDraft !== null, 'initialDraft populated after chunk verification');
  const initial = newFrame.chariox.view.initialDraft;
  assert.equal(Object.isFrozen(initial), true);
  assert.equal(initial.handoffId, 'handoff-400k');
  assert.equal(initial.entityId, 'wb-q4');
  assert.equal(initial.baseRevision, 'rev-17');
  assert.equal(initial.totalBytes, largeBytes.length);
  assert.equal(initial.sha256, expectedSha);
  assert.equal(initial.draft, largeDraftText);

  const restoredEvents = [];
  const unsubRestore = newFrame.chariox.view.onHandoffRestore(restore => restoredEvents.push(restore));
  assert.equal(restoredEvents.length, 1, 'pending verified restore delivered immediately on registration');
  assert.equal(restoredEvents[0].draft, largeDraftText);

  // Verify host->guest chunks were <= 192 KiB each.
  const hostChunks = newFrame.observedHostFrames.filter(f => f.direction === 'client->app' && f.message?.type === HANDOFF_DRAFT_CHUNK);
  assert.ok(hostChunks.length >= 3);
  for (const { message } of hostChunks) {
    assert.ok(message.data.length <= MAX_DRAFT_CHUNK_BYTES);
    assert.ok(JSON.stringify(message).length < 256 * 1024);
  }

  // Acknowledge restore before host paces queued inputs seq 0, then seq 1 (with >256 KiB updated draftSnapshot).
  await newFrame.chariox.view.handoffApplied({ handoffId: 'handoff-400k', draftRestored: true, appliedThroughSeq: -1 });
  assert.equal(acks.length, 1);
  assert.equal(acks[0].applied_through_seq, -1);

  const replayedInputs = [];
  const unsubInput = newFrame.chariox.view.onHandoffInput(async item => {
    replayedInputs.push(item);
    const updatedText = item.seq === 0 ? largeDraftText + ' ' : largeDraftText;
    await newFrame.chariox.view.handoffApplied({
      handoffId: item.handoffId,
      draftRestored: true,
      appliedThroughSeq: item.seq,
      draftSnapshot: { entityId: 'wb-q4', baseRevision: 'rev-17', draft: updatedText },
    });
  });

  await newFrame.send({ type: HANDOFF_INPUT, handoff_id: 'handoff-400k', seq: 0, payload: { op: 'set_cell', cell: 'A1', value: '99' } });
  await waitFor(() => acks.length === 2, 'seq 0 ack received');
  assert.equal(acks[1].applied_through_seq, 0);
  assert.equal(acks[1].draft_snapshot.draft, largeDraftText + ' ');

  await newFrame.send({ type: HANDOFF_INPUT, handoff_id: 'handoff-400k', seq: 1, payload: { op: 'set_cell', cell: 'B2', value: '100' } });
  await waitFor(() => acks.length === 3, 'seq 1 ack received');
  assert.deepEqual(replayedInputs.map(i => i.seq), [0, 1]);
  assert.equal(acks[2].applied_through_seq, 1);

  unsubRestore();
  unsubInput();
});

test('tampered chunked drafts are rejected with SHA-256 integrity checks in both directions', async t => {
  const bigDraft = 'A'.repeat(300 * 1024);

  // 1) Guest -> Host tamper: flip a byte in chunk 0; serveCalls rejects the chunked draft with
  //    DRAFT_INTEGRITY_ERROR (never handing corrupted draft bytes to backend) and guest reports prepare_failed.
  const receivedPrepares = [];
  const guestTamperRig = createWiredPage(
    t,
    async (method, input) => {
      if (method === 'chariox.view.prepareReady') receivedPrepares.push(input);
      return { ok: true };
    },
    {
      tamperAppToClient: message => {
        if (message?.type === HANDOFF_DRAFT_CHUNK && message.index === 0) {
          const flipped = (message.data[0] === 'Q' ? 'R' : 'Q') + message.data.slice(1);
          return { ...message, data: flipped };
        }
        return message;
      },
    },
  );
  guestTamperRig.chariox.view.beforeUpdate(() => ({ entityId: 'doc-1', baseRevision: 'r1', draft: bigDraft }));
  await guestTamperRig.send({ type: BEFORE_UPDATE, handoff_id: 'h-tamper-up', generation: '1', next_generation: '2', deadline_ms: 5000 });
  await waitFor(() => receivedPrepares.length === 1, 'guest reports prepare_failed after host SHA-256 rejection');
  assert.equal(receivedPrepares[0].ok, false, 'corrupted draft must never succeed');
  assert.equal(receivedPrepares[0].draft, undefined, 'corrupted draft bytes must never reach host handler');
  assert.match(receivedPrepares[0].message, /SHA-256/i);

  // Direct handoffApplied with tampered chunk rejects promise with DRAFT_INTEGRITY_ERROR!
  await assert.rejects(
    guestTamperRig.chariox.view.handoffApplied({
      handoffId: 'h-tamper-ack',
      draftRestored: true,
      appliedThroughSeq: 0,
      draftSnapshot: { entityId: 'doc-1', baseRevision: 'r1', draft: bigDraft },
    }),
    error => error.code === 'DRAFT_INTEGRITY_ERROR',
  );

  // 2) Host -> Guest tamper: flip a byte in chunk 1; guest MUST NOT set initialDraft or call onHandoff,
  //    and MUST notify host with draft_restored: false!
  const tamperAcks = [];
  const hostTamperRig = createWiredPage(
    t,
    async (method, input) => {
      if (method === 'chariox.view.handoffApplied') tamperAcks.push(input);
      return { ok: true };
    },
    {
      tamperClientToApp: message => {
        if (message?.type === HANDOFF_DRAFT_CHUNK && message.index === 1) {
          const flipped = (message.data[0] === 'Q' ? 'R' : 'Q') + message.data.slice(1);
          return { ...message, data: flipped };
        }
        return message;
      },
    },
  );
  let handoffCalled = false;
  hostTamperRig.chariox.view.onHandoff(() => { handoffCalled = true; });
  await hostTamperRig.send({
    type: HANDOFF_RESTORE,
    handoff_id: 'h-tamper-down',
    entity_id: 'doc-1',
    base_revision: 'r1',
    draft: bigDraft,
    draft_ref: null,
  });
  await waitFor(() => tamperAcks.length === 1, 'guest reports draft_restored: false on tampered restore');
  assert.equal(handoffCalled, false, 'onHandoff must not run for tampered draft');
  assert.equal(hostTamperRig.chariox.view.initialDraft, null, 'initialDraft remains null on tampered draft');
  assert.equal(tamperAcks[0].handoff_id, 'h-tamper-down');
  assert.equal(tamperAcks[0].draft_restored, false);

  // 3) Oversized inline draft (> 192 KiB) bypassing chunking is rejected by relayCalls with DRAFT_CHUNK_REQUIRED.
  const oversizeRig = createWiredPage(t, async () => ({ ok: true }));
  await assert.rejects(
    oversizeRig.chariox.call('chariox.view.prepareReady', {
      ok: true,
      handoff_id: 'h-oversize',
      draft: { entity_id: 'e1', base_revision: 'r1', draft: 'x'.repeat(MAX_INLINE_DRAFT_BYTES + 1) },
    }),
    error => error.code === 'DRAFT_CHUNK_REQUIRED',
  );
});

test('beforeUpdate enforces 8-handler limit, bounded deadline timeout, Vault scrubbing, pure-JS SHA-256 fallback, and handoffAbort cleanup', async t => {
  const prepares = [];
  const conflicts = [];
  const rig = createWiredPage(
    t,
    async (method, input) => {
      if (method === 'chariox.view.prepareReady') prepares.push(input);
      if (method === 'chariox.view.draftConflict') conflicts.push(input);
      return { ok: true };
    },
    { withoutCrypto: true },
  );

  // Max 8 handlers; 9th rejects with TOO_MANY_HANDLERS; unsubscribing frees a slot.
  const unsubs = [];
  for (let i = 0; i < 8; i++) unsubs.push(rig.chariox.view.beforeUpdate(() => undefined));
  assert.throws(() => rig.chariox.view.beforeUpdate(() => undefined), error => error.code === 'TOO_MANY_HANDLERS');
  unsubs.pop()();
  const extraUnsub = rig.chariox.view.beforeUpdate(() => ({
    entityId: 'vault-doc',
    baseRevision: 'r3',
    draft: { title: 'Safe', secret: { __charioxVaultFilled: true, value: 'top-secret-token' } },
  }));

  await rig.send({ type: BEFORE_UPDATE, handoff_id: 'h-vault', generation: '1', next_generation: '2', deadline_ms: 5000 });
  await waitFor(() => prepares.length === 1, 'prepareReady with scrubbed draft');
  assert.equal(prepares[0].ok, true);
  assert.ok(!prepares[0].draft.draft.includes('top-secret-token'), 'Vault-filled value scrubbed before leaving guest');
  assert.match(prepares[0].draft.sha256, /^sha256:[a-f0-9]{64}$/, 'pure-JS SHA-256 fallback computes valid digest');
  assert.equal(prepares[0].draft.sha256, await sha256Digest(new TextEncoder().encode(prepares[0].draft.draft)));

  extraUnsub();
  for (const fn of unsubs) fn();

  // Slow handler hitting deadline reports prepare_timeout cleanly.
  const slowUnsub = rig.chariox.view.beforeUpdate(() => new Promise(resolve => setTimeout(resolve, 400)));
  await rig.send({ type: BEFORE_UPDATE, handoff_id: 'h-timeout', generation: '1', next_generation: '2', deadline_ms: 40 });
  await waitFor(() => prepares.length === 2, 'prepare_timeout reported');
  assert.equal(prepares[1].ok, false);
  assert.equal(prepares[1].reason, 'prepare_timeout');
  slowUnsub();

  // draftConflict reports cleanly and handoffAbort notifies subscriber.
  await rig.chariox.view.draftConflict({ entity_id: 'vault-doc', reason: 'stale_base' });
  assert.deepEqual(conflicts, [{ entity_id: 'vault-doc', reason: 'stale_base' }]);

  const aborts = [];
  const unsubAbort = rig.chariox.view.onHandoffAbort(e => aborts.push(plainJson(e)));
  await rig.send({ type: HANDOFF_ABORT, handoff_id: 'h-timeout' });
  await waitFor(() => aborts.length === 1, 'handoffAbort delivered');
  assert.deepEqual(aborts, [{ handoffId: 'h-timeout' }]);
  unsubAbort();
});
