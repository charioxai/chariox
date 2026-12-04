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
  sendExternalFiles,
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
    crypto: options.withoutCrypto ? undefined : (options.crypto ?? crypto),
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

test('footer labels and deep links preserve printable ASCII and Unicode while rejecting or stripping ASCII control characters', async t => {
  const calls = [];
  const rig = createWiredPage(t, async (method, input) => {
    calls.push({ method, input });
    return { ok: true };
  });

  await rig.chariox.ui.setFooter([
    { kind: 'status', id: 's1', text: 'Synced\n2s\tago', tone: 'muted' },
    { kind: 'button', id: 'save', label: 'Save' },
    { kind: 'button', id: 'uni', label: 'Café\x00—\x7f保存 ✓' },
  ]);
  assert.deepEqual(calls[0], {
    method: 'chariox.ui.setFooter',
    input: {
      items: [
        { kind: 'status', id: 's1', text: 'Synced 2s ago', tone: 'muted' },
        { kind: 'button', id: 'save', label: 'Save' },
        { kind: 'button', id: 'uni', label: 'Café — 保存 ✓' },
      ],
    },
  });

  const navs = [];
  rig.chariox.onNavigate(nav => navs.push(plainJson(nav)));
  await rig.send({ type: NAVIGATE, route: '/documents/doc-42', params: { label: 'Café — 保存 ✓' } });
  await rig.send({ type: NAVIGATE, route: '/docs/café-日本語', params: { id: 'doc-42' } });
  await waitFor(() => navs.length === 2, 'printable and Unicode deep links delivered');
  assert.deepEqual(navs, [
    { route: '/documents/doc-42', params: { label: 'Café — 保存 ✓' } },
    { route: '/docs/café-日本語', params: { id: 'doc-42' } },
  ]);

  assert.equal(readHostEvent({ type: NAVIGATE, route: '/documents/\x00doc-42', params: {} }), null);
  assert.equal(readHostEvent({ type: NAVIGATE, route: '/documents/doc-42\x7f', params: {} }), null);
  assert.equal(readHostEvent({ type: NAVIGATE, route: '/documents/doc-42', params: { q: 'bad\x7f' } }), null);
});

test('aborted handoff invalidates in-flight async SHA-256 restore and clears matching published initialDraft', async t => {
  const realDigest = crypto.subtle.digest.bind(crypto.subtle);
  const deferredDigests = [];
  const controlledCrypto = {
    subtle: {
      digest(algo, data) {
        const resultPromise = realDigest(algo, data);
        let release;
        const gate = new Promise(resolve => { release = resolve; });
        deferredDigests.push({ release });
        return gate.then(() => resultPromise);
      },
    },
  };

  const acks = [];
  const rig = createWiredPage(
    t,
    async (method, input) => {
      if (method === 'chariox.view.handoffApplied') acks.push(input);
      return { ok: true };
    },
    { crypto: controlledCrypto },
  );

  const restored = [];
  const aborts = [];
  rig.chariox.view.onHandoff(r => restored.push(r));
  rig.chariox.view.onHandoffAbort(a => aborts.push(plainJson(a)));

  // 1) Start a chunked >256 KiB restore; pause inside async crypto.subtle.digest.
  const largeDraft = 'D'.repeat(260 * 1024);
  await rig.send({
    type: HANDOFF_RESTORE,
    handoff_id: 'h-abort-inflight',
    entity_id: 'doc-1',
    base_revision: 'r1',
    draft: largeDraft,
    draft_ref: null,
  });
  await waitFor(() => deferredDigests.length === 1, 'restore entered async SHA-256 verification');

  // Deliver abort while SHA-256 verification is still pending.
  await rig.send({ type: HANDOFF_ABORT, handoff_id: 'h-abort-inflight' });
  await waitFor(() => aborts.length === 1, 'abort delivered before digest completes');

  // Now complete the deferred digest; the canceled restore must never publish initialDraft or call listeners.
  deferredDigests[0].release();
  await new Promise(resolve => setTimeout(resolve, 40));
  assert.equal(rig.chariox.view.initialDraft, null, 'aborted in-flight restore must not populate initialDraft');
  assert.equal(restored.length, 0, 'aborted in-flight restore must not invoke onHandoff');
  assert.equal(acks.length, 0, 'aborted in-flight restore must not emit handoffApplied');

  // 2) Complete a restore so initialDraft is published; aborting another ID preserves it, aborting its ID clears it.
  await rig.send({
    type: HANDOFF_RESTORE,
    handoff_id: 'h-abort-after',
    entity_id: 'doc-2',
    base_revision: 'r2',
    draft: 'inline-draft',
    draft_ref: null,
  });
  await waitFor(() => deferredDigests.length === 2, 'second restore entered digest');
  deferredDigests[1].release();
  await waitFor(() => rig.chariox.view.initialDraft?.handoffId === 'h-abort-after', 'second restore published initialDraft');

  await rig.send({ type: HANDOFF_ABORT, handoff_id: 'h-unrelated' });
  await waitFor(() => aborts.length === 2, 'unrelated abort delivered');
  assert.equal(rig.chariox.view.initialDraft?.handoffId, 'h-abort-after', 'unrelated abort keeps current initialDraft');

  await rig.send({ type: HANDOFF_ABORT, handoff_id: 'h-abort-after' });
  await waitFor(() => aborts.length === 3, 'matching abort delivered');
  assert.equal(rig.chariox.view.initialDraft, null, 'matching abort clears already published initialDraft');
});

test('chunked >256 KiB draft starting with U+FEFF BOM roundtrips byte-for-byte from capture through restore and snapshot ack', async t => {
  const bomDraft = '\uFEFF' + JSON.stringify({ note: 'leading-bom', body: '€-😀-'.repeat(30000) });
  const expectedBytes = new TextEncoder().encode(bomDraft);
  assert.ok(expectedBytes.length > 256 * 1024, `expected >256 KiB BOM draft, got ${expectedBytes.length}`);
  const expectedSha = await sha256Digest(expectedBytes);

  // Capture in old frame.
  const prepares = [];
  const oldFrame = createWiredPage(t, async (method, input) => {
    if (method === 'chariox.view.prepareReady') prepares.push(input);
    return { ok: true };
  });
  oldFrame.chariox.view.beforeUpdate(() => ({ entityId: 'doc-bom', baseRevision: 'r1', draft: bomDraft }));
  await oldFrame.send({ type: BEFORE_UPDATE, handoff_id: 'h-bom', generation: '1', next_generation: '2', deadline_ms: 5000 });
  await waitFor(() => prepares.length === 1, 'prepareReady captured BOM draft');

  assert.equal(prepares[0].ok, true);
  assert.equal(prepares[0].draft.draft.startsWith('\uFEFF'), true, 'host decoder preserves leading U+FEFF BOM');
  assert.equal(prepares[0].draft.draft, bomDraft);
  assert.equal(prepares[0].draft.total_bytes, expectedBytes.length);
  assert.equal(prepares[0].draft.sha256, expectedSha);
  oldFrame.close();

  // Restore in replacement frame using exact prepared draft + original sha256.
  const acks = [];
  const newFrame = createWiredPage(t, async (method, input) => {
    if (method === 'chariox.view.handoffApplied') acks.push(input);
    return { ok: true };
  });
  await newFrame.send({
    type: HANDOFF_RESTORE,
    handoff_id: 'h-bom',
    entity_id: prepares[0].draft.entity_id,
    base_revision: prepares[0].draft.base_revision,
    draft: prepares[0].draft.draft,
    draft_ref: null,
    sha256: prepares[0].draft.sha256,
  });
  await waitFor(() => newFrame.chariox.view.initialDraft !== null, 'replacement frame verified and restored BOM draft');

  assert.equal(newFrame.chariox.view.initialDraft.draft.startsWith('\uFEFF'), true, 'guest decoder preserves leading U+FEFF BOM');
  assert.equal(newFrame.chariox.view.initialDraft.draft, bomDraft);
  assert.equal(newFrame.chariox.view.initialDraft.totalBytes, expectedBytes.length);
  assert.equal(newFrame.chariox.view.initialDraft.sha256, expectedSha);

  // Roundtrip updated BOM draftSnapshot back through handoffApplied.
  const updatedBomDraft = bomDraft + '!';
  await newFrame.chariox.view.handoffApplied({
    handoffId: 'h-bom',
    draftRestored: true,
    appliedThroughSeq: 0,
    draftSnapshot: { entityId: 'doc-bom', baseRevision: 'r1', draft: updatedBomDraft },
  });
  assert.equal(acks.length, 1);
  assert.equal(acks[0].draft_snapshot.draft, updatedBomDraft);
  assert.equal(acks[0].draft_snapshot.draft.startsWith('\uFEFF'), true);
});

test('multiple beforeUpdate handlers returning drafts reject explicitly instead of silently discarding earlier drafts', async t => {
  const prepares = [];
  const rig = createWiredPage(t, async (method, input) => {
    if (method === 'chariox.view.prepareReady') prepares.push(input);
    return { ok: true };
  });

  // One void/flush handler + one draft handler succeeds.
  const unsubFlush = rig.chariox.view.beforeUpdate(() => undefined);
  const unsubFirst = rig.chariox.view.beforeUpdate(() => ({ entityId: 'doc-a', baseRevision: 'r1', draft: 'first' }));
  await rig.send({ type: BEFORE_UPDATE, handoff_id: 'h-single', generation: '1', next_generation: '2', deadline_ms: 5000 });
  await waitFor(() => prepares.length === 1, 'single draft handler succeeds');
  assert.equal(prepares[0].ok, true);
  assert.equal(prepares[0].draft.entity_id, 'doc-a');
  assert.equal(prepares[0].draft.draft, 'first');

  // Adding a second handler that also returns a draft rejects explicitly so host keeps the old view open.
  const unsubSecond = rig.chariox.view.beforeUpdate(() => ({ entityId: 'doc-b', baseRevision: 'r1', draft: 'second' }));
  await rig.send({ type: BEFORE_UPDATE, handoff_id: 'h-multi', generation: '1', next_generation: '2', deadline_ms: 5000 });
  await waitFor(() => prepares.length === 2, 'multiple draft handlers rejected');
  assert.equal(prepares[1].ok, false);
  assert.equal(prepares[1].reason, 'prepare_failed');
  assert.equal(prepares[1].draft, undefined);
  assert.match(prepares[1].message, /multiple beforeUpdate handlers/i);

  unsubFlush();
  unsubFirst();
  unsubSecond();
});

test('automatic form capture preserves positional repeated slots and prototype-named fields across restore', async t => {
  const fakeDocument = {
    forms: [
      {
        id: 'issue-form',
        elements: [
          { name: 'title', type: 'text', value: 'Fix handoff' },
          { name: 'tag', type: 'text', value: 'locked', disabled: true },
          { name: 'tag', type: 'text', value: 'alpha' },
          { name: 'tag', type: 'text', value: '' },
          { name: 'tag', type: 'text', value: 'gamma' },
          { name: 'flag', type: 'checkbox', value: 'urgent', checked: true },
          { name: 'flag', type: 'checkbox', value: 'ignored', checked: false },
          { name: 'flag', type: 'checkbox', value: 'backend', checked: true },
          {
            name: 'roles',
            type: 'select-multiple',
            selectedOptions: [{ value: 'admin' }, { value: 'editor' }],
          },
          { name: 'constructor', type: 'text', value: 'ctor-value' },
          { name: 'prototype', type: 'text', value: 'proto-value' },
          { name: '__proto__', type: 'text', value: 'dunder-value' },
          { name: 'secret', type: 'password', value: 'never-capture' },
          { name: 'api_key', type: 'text', value: 'vault-secret', __charioxVaultFilled: true },
        ],
      },
      {
        id: 'cleared-form',
        elements: [
          { name: 'note', type: 'text', value: '', defaultValue: 'Prefilled note' },
          { name: 'agree', type: 'checkbox', value: 'on', checked: false, defaultChecked: true },
        ],
      },
      {
        id: 'empty-form',
        elements: [
          { name: 'untouched', type: 'text', value: '', defaultValue: '' },
          { name: 'opt', type: 'checkbox', value: 'yes', checked: false, defaultChecked: false },
        ],
      },
    ],
  };

  const prepares = [];
  const oldFrame = createWiredPage(
    t,
    async (method, input) => {
      if (method === 'chariox.view.prepareReady') prepares.push(input);
      return { ok: true };
    },
    { document: fakeDocument },
  );

  await oldFrame.send({ type: BEFORE_UPDATE, handoff_id: 'h-forms', generation: '3', next_generation: '4', deadline_ms: 5000 });
  await waitFor(() => prepares.length === 1, 'automatic form capture completed');
  assert.equal(prepares[0].ok, true);
  assert.equal(prepares[0].draft.entity_id, '__chariox_forms__');
  assert.ok(!prepares[0].draft.draft.includes('never-capture'));
  assert.ok(!prepares[0].draft.draft.includes('vault-secret'));
  const parsed = JSON.parse(prepares[0].draft.draft);
  assert.deepEqual(parsed, {
    forms: [
      {
        id: 'issue-form',
        entries: [
          { name: 'title', index: 0, kind: 'value', value: 'Fix handoff' },
          { name: 'tag', index: 1, kind: 'value', value: 'alpha' },
          { name: 'tag', index: 2, kind: 'value', value: '' },
          { name: 'tag', index: 3, kind: 'value', value: 'gamma' },
          { name: 'flag', index: 0, kind: 'checkbox', value: 'urgent', checked: true },
          { name: 'flag', index: 1, kind: 'checkbox', value: 'ignored', checked: false },
          { name: 'flag', index: 2, kind: 'checkbox', value: 'backend', checked: true },
          { name: 'roles', index: 0, kind: 'select-multiple', values: ['admin', 'editor'] },
          { name: 'constructor', index: 0, kind: 'value', value: 'ctor-value' },
          { name: 'prototype', index: 0, kind: 'value', value: 'proto-value' },
          { name: '__proto__', index: 0, kind: 'value', value: 'dunder-value' },
        ],
      },
      {
        id: 'cleared-form',
        entries: [
          { name: 'note', index: 0, kind: 'value', value: '' },
          { name: 'agree', index: 0, kind: 'checkbox', value: 'on', checked: false },
        ],
      },
    ],
  });
  oldFrame.close();

  // Verify positional repeated slots, cleared defaults, and prototype-named fields restore intact without prototype pollution.
  const newFrame = createWiredPage(t, async () => ({ ok: true }));
  await newFrame.send({
    type: HANDOFF_RESTORE,
    handoff_id: 'h-forms',
    entity_id: prepares[0].draft.entity_id,
    base_revision: prepares[0].draft.base_revision,
    draft: prepares[0].draft.draft,
    draft_ref: null,
    sha256: prepares[0].draft.sha256,
  });
  await waitFor(() => newFrame.chariox.view.initialDraft !== null, 'form draft restored');
  const restored = JSON.parse(newFrame.chariox.view.initialDraft.draft);
  assert.deepEqual(restored, parsed);
  assert.equal(Object.getPrototypeOf(restored), Object.prototype);
  assert.equal(Object.getPrototypeOf(restored.forms[0]), Object.prototype);
  assert.deepEqual(
    restored.forms[0].entries.filter(e => e.name === 'tag').map(e => [e.index, e.value]),
    [[1, 'alpha'], [2, ''], [3, 'gamma']],
  );
  assert.deepEqual(
    restored.forms[0].entries.filter(e => e.name === 'constructor' || e.name === 'prototype' || e.name === '__proto__').map(e => [e.name, e.value]),
    [['constructor', 'ctor-value'], ['prototype', 'proto-value'], ['__proto__', 'dunder-value']],
  );
  assert.deepEqual(restored.forms[1], {
    id: 'cleared-form',
    entries: [
      { name: 'note', index: 0, kind: 'value', value: '' },
      { name: 'agree', index: 0, kind: 'checkbox', value: 'on', checked: false },
    ],
  });
});

test('automatic form capture preserves cleared single-select (-1) as sole control and distinguishes empty-valued option', async t => {
  // Form 1: sole single-select with NO explicit `selected` attribute; defaults to first enabled option (index 0),
  // then cleared by app to `selectedIndex = -1`.
  const clearedSelectDoc = {
    forms: [
      {
        id: 'sole-cleared-select',
        elements: [
          {
            name: 'priority',
            type: 'select-one',
            value: '',
            selectedIndex: -1,
            options: [
              { value: 'low', selected: false, defaultSelected: false, disabled: false },
              { value: 'high', selected: false, defaultSelected: false, disabled: false },
            ],
          },
        ],
      },
    ],
  };

  const clearedPrepares = [];
  const clearedFrame = createWiredPage(
    t,
    async (method, input) => {
      if (method === 'chariox.view.prepareReady') clearedPrepares.push(input);
      return { ok: true };
    },
    { document: clearedSelectDoc },
  );

  await clearedFrame.send({ type: BEFORE_UPDATE, handoff_id: 'h-sel-clear', generation: '1', next_generation: '2', deadline_ms: 5000 });
  await waitFor(() => clearedPrepares.length === 1, 'cleared single-select captured');
  assert.equal(clearedPrepares[0].ok, true);
  assert.ok(clearedPrepares[0].draft, 'clearing sole single-select to -1 must produce a draft');
  assert.deepEqual(JSON.parse(clearedPrepares[0].draft.draft), {
    forms: [
      {
        id: 'sole-cleared-select',
        entries: [{ name: 'priority', index: 0, kind: 'select-one', value: '', selectedIndex: -1 }],
      },
    ],
  });
  clearedFrame.close();

  // Form 2: compare an explicitly selected empty-valued `<option value="">` (selectedIndex 0)
  // against a cleared select (`selectedIndex: -1`) in the same form.
  const emptyVsClearedDoc = {
    forms: [
      {
        id: 'compare-selects',
        elements: [
          {
            name: 'empty_selected',
            type: 'select-one',
            value: '',
            selectedIndex: 0,
            options: [
              { value: '', selected: true, defaultSelected: false, disabled: false },
              { value: 'a', selected: false, defaultSelected: true, disabled: false },
            ],
          },
          {
            name: 'none_selected',
            type: 'select-one',
            value: '',
            selectedIndex: -1,
            options: [
              { value: '', selected: false, defaultSelected: false, disabled: false },
              { value: 'a', selected: false, defaultSelected: false, disabled: false },
            ],
          },
        ],
      },
    ],
  };

  const comparePrepares = [];
  const compareFrame = createWiredPage(
    t,
    async (method, input) => {
      if (method === 'chariox.view.prepareReady') comparePrepares.push(input);
      return { ok: true };
    },
    { document: emptyVsClearedDoc },
  );

  await compareFrame.send({ type: BEFORE_UPDATE, handoff_id: 'h-sel-compare', generation: '1', next_generation: '2', deadline_ms: 5000 });
  await waitFor(() => comparePrepares.length === 1, 'empty vs cleared selects captured');
  assert.equal(comparePrepares[0].ok, true);
  assert.deepEqual(JSON.parse(comparePrepares[0].draft.draft), {
    forms: [
      {
        id: 'compare-selects',
        entries: [
          { name: 'empty_selected', index: 0, kind: 'select-one', value: '', selectedIndex: 0 },
          { name: 'none_selected', index: 0, kind: 'select-one', value: '', selectedIndex: -1 },
        ],
      },
    ],
  });
});

test('reserved chrome calls forward canonical method names and sanitized payloads even via raw chariox.call or direct serveCalls', async t => {
  const received = [];
  const rig = createWiredPage(t, async (method, input) => {
    received.push({ method, input });
    return { ok: true };
  });

  // Raw chariox.call with unnormalized array form, control chars, and extra fields.
  await rig.chariox.call('chariox.ui.setFooter', [
    { kind: 'status', id: 's1', text: 'Synced\n2s\tago', extra: 'drop-me' },
    { kind: 'button', id: 'save', label: 'Save\x7f', disabled: false, extra: 123 },
  ]);
  await rig.chariox.call('chariox.ui.setAgentPanel', {
    placement: 'drawer',
    width: 420.4,
    open: true,
    extra: 'drop-me',
  });

  assert.deepEqual(received, [
    {
      method: 'chariox.ui.setFooter',
      input: {
        items: [
          { kind: 'status', id: 's1', text: 'Synced 2s ago' },
          { kind: 'button', id: 'save', label: 'Save' },
        ],
      },
    },
    {
      method: 'chariox.ui.setAgentPane',
      input: {
        placement: 'floating',
        size: 420,
        open: true,
      },
    },
  ]);

  // Also verify direct serveCalls (without relayCalls) normalizes method and payload before invoking callback.
  const { port1: client, port2: peer } = new MessageChannel();
  const directReceived = [];
  const stop = serveCalls(client, async (method, input) => {
    directReceived.push({ method, input });
    return { ok: true };
  });
  t.after(() => { stop(); client.close(); peer.close(); });

  const answers = [];
  peer.onmessage = event => answers.push(event.data);
  peer.postMessage({
    type: 'chariox.app-view.call',
    id: 1,
    method: 'chariox.ui.setFooter',
    input: { items: [{ kind: 'button', id: 'ok', label: 'Go\tnow', extra: true }], extraRoot: true },
  });
  peer.postMessage({
    type: 'chariox.app-view.call',
    id: 2,
    method: 'chariox.ui.setAgentPanel',
    input: { preset: 'prompt', height: 240.6, extra: 'ignored' },
  });
  await waitFor(() => answers.length === 2, 'direct serveCalls answered both reserved calls');
  assert.deepEqual(directReceived, [
    {
      method: 'chariox.ui.setFooter',
      input: { items: [{ kind: 'button', id: 'ok', label: 'Go now' }] },
    },
    {
      method: 'chariox.ui.setAgentPane',
      input: { placement: 'inline-prompt', size: 241 },
    },
  ]);
});

test('beforeUpdate runs registered handlers concurrently under the shared deadline', async t => {
  const prepares = [];
  const rig = createWiredPage(t, async (method, input) => {
    if (method === 'chariox.view.prepareReady') prepares.push(input);
    return { ok: true };
  });

  // Two handlers that each await the other's entry before completing prove concurrency
  // deterministically (sequential execution deadlocks until the shared 1000 ms deadline),
  // while leaving generous wall-clock headroom for busy CI runners.
  let active = 0;
  let maxConcurrent = 0;
  let markFirstEntered;
  let markSecondEntered;
  const firstEntered = new Promise(resolve => { markFirstEntered = resolve; });
  const secondEntered = new Promise(resolve => { markSecondEntered = resolve; });

  rig.chariox.view.beforeUpdate(async () => {
    active += 1;
    maxConcurrent = Math.max(maxConcurrent, active);
    markFirstEntered();
    await secondEntered;
    await new Promise(resolve => setTimeout(resolve, 200));
    active -= 1;
    return null;
  });
  rig.chariox.view.beforeUpdate(async () => {
    active += 1;
    maxConcurrent = Math.max(maxConcurrent, active);
    markSecondEntered();
    await firstEntered;
    await new Promise(resolve => setTimeout(resolve, 200));
    active -= 1;
    return { entityId: 'doc-concurrent', baseRevision: '1', draft: { ok: true } };
  });

  const startedAt = Date.now();
  await rig.send({ type: BEFORE_UPDATE, handoff_id: 'h-concurrent', generation: '1', next_generation: '2', deadline_ms: 1000 });
  await waitFor(() => prepares.length === 1, 'concurrent beforeUpdate completed');
  const elapsedMs = Date.now() - startedAt;

  assert.equal(maxConcurrent, 2, 'both beforeUpdate handlers must overlap concurrently');
  assert.equal(prepares[0].ok, true, `expected concurrent handlers to beat shared deadline, got: ${JSON.stringify(prepares[0])}`);
  assert.equal(prepares[0].draft.entity_id, 'doc-concurrent');
  assert.deepEqual(JSON.parse(prepares[0].draft.draft), { ok: true });
  assert.ok(elapsedMs < 850, `expected concurrent completion well inside 1000ms shared deadline, took ${elapsedMs}ms`);
});

test('guest chariox.call forwards bounded call options end-to-end through relayCalls and serveCalls', async t => {
  const calls = [];
  const rig = createWiredPage(t, async (...args) => {
    calls.push({ argCount: args.length, method: args[0], input: args[1], options: args[2] });
    return { saved: true };
  });

  const draftRef = {
    refId: 'ref-e2e',
    totalBytes: 1024,
    sha256: 'e'.repeat(64),
    entityId: 'doc-e2e',
    baseRevision: 'rev-5',
  };
  await rig.chariox.call('save_doc', { body: 'hello' }, {
    handoffReplay: true,
    operationId: 'handoff:h-e2e:0:0:0',
    expectedStateRevision: 'rev-5',
    draftRef,
  });
  await rig.chariox.call('load_doc', { id: 'doc-e2e' });

  assert.deepEqual(calls, [
    {
      argCount: 3,
      method: 'save_doc',
      input: { body: 'hello' },
      options: {
        handoff_replay: true,
        operation_id: 'handoff:h-e2e:0:0:0',
        expected_state_revision: 'rev-5',
        draft_ref: {
          ref_id: 'ref-e2e',
          total_bytes: 1024,
          sha256: 'e'.repeat(64),
          entity_id: 'doc-e2e',
          base_revision: 'rev-5',
        },
      },
    },
    {
      argCount: 2,
      method: 'load_doc',
      input: { id: 'doc-e2e' },
      options: undefined,
    },
  ]);
});

test('sendExternalFiles roundtrips through relayCalls into chariox.ui.onExternalFiles with buffering and frozen payloads', async t => {
  const rig = createWiredPage(t, async () => ({ ok: true }));

  // First event arrives before the guest registers onExternalFiles and must be buffered in order.
  await sendExternalFiles(rig.clientPort, {
    grantIds: ['g-1'],
    files: [{ name: 'notes.txt', bytes: 42 }],
  });
  await new Promise(resolve => setTimeout(resolve, 20));

  const received = [];
  const off = rig.chariox.ui.onExternalFiles(event => received.push(event));
  assert.equal(received.length, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(received[0])), {
    grantIds: ['g-1'],
    files: [{ name: 'notes.txt', bytes: 42 }],
  });
  assert.equal(Object.isFrozen(received[0]), true);
  assert.equal(Object.isFrozen(received[0].grantIds), true);
  assert.equal(Object.isFrozen(received[0].files), true);
  assert.equal(Object.isFrozen(received[0].files[0]), true);

  // Subsequent event arrives immediately once a listener is attached (including valid '..' substrings in leaf names).
  await sendExternalFiles(rig.clientPort, {
    grant_ids: ['g-2', 'g-3'],
    files: [
      { name: 'budget..2026.csv', bytes: 8 },
      { name: 'draft...pdf', bytes: 0 },
    ],
  });
  await waitFor(() => received.length === 2, 'second external-files event delivered');
  assert.deepEqual(JSON.parse(JSON.stringify(received[1])), {
    grantIds: ['g-2', 'g-3'],
    files: [
      { name: 'budget..2026.csv', bytes: 8 },
      { name: 'draft...pdf', bytes: 0 },
    ],
  });

  // Unsubscribe stops delivery cleanly.
  off();
  await sendExternalFiles(rig.clientPort, { grantIds: ['g-4'], files: [] });
  await new Promise(resolve => setTimeout(resolve, 20));
  assert.equal(received.length, 2);

  // Invalid external-files payloads are rejected before reaching the page.
  await assert.rejects(
    sendExternalFiles(rig.clientPort, { grantIds: ['g-bad'], files: [{ name: '/Users/owner/secret.txt', bytes: 10 }] }),
    error => error.code === 'INVALID_HOST_EVENT',
  );
});
