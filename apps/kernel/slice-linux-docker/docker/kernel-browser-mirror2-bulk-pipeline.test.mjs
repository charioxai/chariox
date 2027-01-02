// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { Mirror2 } from './kernel-browser-mirror2.mjs';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';

const pageSize = () => ({ width: 1280, height: 800 });

function makeFixture({ batches }) {
  const policy = { targets: [] };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) };
  const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
  const stream = {
    tab_id: 't', wire: 2, world, issued: 1, acked: 1, resetAt: 1, document_id: 'D1', policy, fallback: null,
    resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(),
    frameSlot: 0, tileKeys: '', hurry: 0, chain: Promise.resolve(),
    header: {
      snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null',
      focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false',
    },
  };
  const host = {
    protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]),
    displayTarget: async () => tab, mirrorTarget: async () => tab,
    browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]) },
  };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.world = async () => world;
  mirror.frames = { attach: async () => ({ records: [], ops: [], resources: [], opaque: new Set() }), drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
  mirror.encode = async (_s, packet) => packet;

  const quiet = {
    snapshot_complete: true, ops: [], changed: [], resources: [], sheets: [],
    scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0,
  };
  let woken = null;
  let pendingDomOps = null;
  mirror.evaluate = async (_w, expression) => {
    if (expression.endsWith('.wake()')) { woken?.(); return null; }
    if (expression.includes('drain(') && pendingDomOps) {
      const ops = pendingDomOps;
      pendingDomOps = null;
      return { ...quiet, ops };
    }
    if (expression.includes('waitDrain')) {
      if (pendingDomOps) {
        const ops = pendingDomOps;
        pendingDomOps = null;
        return { ...quiet, ops };
      }
      await new Promise(resolve => { woken = resolve; setTimeout(resolve, 400); });
      woken = null;
      if (pendingDomOps) {
        const ops = pendingDomOps;
        pendingDomOps = null;
        return { ...quiet, ops };
      }
      return quiet;
    }
    return quiet;
  };
  let idx = 0;
  mirror.materialize = async () => {
    if (idx >= batches.length) return [];
    const bytes = batches[idx++];
    return [{ key: `r${idx}`, resource_id: String(idx).padStart(64, 'a'), mime_type: 'image/jpeg', data_base64: 'A'.repeat(bytes) }];
  };
  return {
    mirror, stream,
    pushDomOp(op) { pendingDomOps = [op]; woken?.(); },
  };
}

test('resource batches pipeline up to RESOURCE_PIPELINE_BYTES without waiting per packet, then cap and wake on ack', async () => {
  // Three 200 KB resource batches: batch 1 (200 KB) + batch 2 (200 KB) pipeline immediately (400 KB unacked >= 320 KB cap),
  // batch 3 waits until batch 1 is acknowledged and then wakes immediately.
  const { mirror, stream } = makeFixture({ batches: [200 * 1024, 200 * 1024, 200 * 1024] });

  const p1 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  assert.equal(p1.sequence, 2);
  assert.equal(p1.resources[0].key, 'r1');

  // Batch 2 arrives BEFORE seq 2 is acked: must ship immediately (pipelined, no RTT stall!).
  const t0 = Date.now();
  const p2 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  const dt2 = Date.now() - t0;
  assert.equal(p2.sequence, 3);
  assert.equal(p2.resources[0].key, 'r2');
  assert.ok(dt2 < 120, `expected batch 2 to pipeline immediately without waiting for seq 2 ack, got ${dt2} ms`);

  // Now ~400 KB is unacked (>= 320 KB pipeline budget): batch 3 MUST wait until seq 2 is acked.
  let p3Done = false;
  const p3Promise = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope')
    .then(p => { p3Done = true; return p; });
  await new Promise(resolve => setTimeout(resolve, 45));
  assert.equal(p3Done, false, 'batch 3 must pause once unacked bulk bytes exceed pipeline cap');

  // Acking seq 2 drops unacked bytes to ~200 KB (< 320 KB) and wakes batch 3 immediately!
  const tWake = Date.now();
  const p4Promise = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 2, wait_ms: 50 }, 'scope');
  const p3 = await p3Promise;
  const dtWake = Date.now() - tWake;
  assert.equal(p3.sequence, 4);
  assert.equal(p3.resources[0].key, 'r3');
  assert.ok(dtWake < 120, `expected ack of seq 2 to wake batch 3 immediately, got ${dtWake} ms`);
  await p4Promise;
});

test('page DOM ops ship immediately even when resource pipeline window is full, and recentInput drops back to single-bulk pacing', async () => {
  const { mirror, stream, pushDomOp } = makeFixture({ batches: [200 * 1024, 200 * 1024, 200 * 1024] });

  // Fill resource pipeline with 2 unacked 200 KB packets (400 KB >= 320 KB).
  const p1 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  const p2 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  assert.equal(p1.sequence, 2);
  assert.equal(p2.sequence, 3);

  // Page DOM change arrives while resource pipeline is full: must ship IMMEDIATELY without waiting for image acks!
  const pDomPromise = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  await new Promise(resolve => setTimeout(resolve, 25));
  const tDom = Date.now();
  pushDomOp({ op: 'text', id: 7, text: 'live-dom-update' });
  const pDom = await pDomPromise;
  const dtDom = Date.now() - tDom;
  assert.equal(pDom.sequence, 4);
  assert.ok(pDom.ops.some(op => op.op === 'text' && op.text === 'live-dom-update'), 'DOM op must not wait behind unacked pictures');
  assert.ok(!pDom.resources?.length, 'full pipeline must not attach more resources while capped');
  assert.ok(dtDom < 120, `DOM op should ship immediately, took ${dtDom} ms`);

  // With recentInput active (>250ms past burst, <QUIET_MS), even a single unacked bulk packet blocks pipelining batch 3.
  stream.acked = 2; // leaves seq 3 (~200 KB) unacked
  stream.inputAt = Date.now() - 300; // past 250 ms inputBurst, inside QUIET_MS recentInput
  let pInputWaitDone = false;
  const pInputWait = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 2, wait_ms: 500 }, 'scope')
    .then(p => { pInputWaitDone = true; return p; });
  await new Promise(resolve => setTimeout(resolve, 45));
  assert.equal(pInputWaitDone, false, 'recentInput must fall back to strict 1-bulk pacing');

  // Acking seq 3 lets batch 3 proceed.
  const pAck = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 3, wait_ms: 50 }, 'scope');
  const p3 = await pInputWait;
  assert.equal(p3.resources[0].key, 'r3');
  await pAck;
});

test('high-RTT slow link halves packetBytes (128 KB) and pipeline window (160 KB -> <=260 KB unacked) to protect click echoes', async () => {
  const { mirror, stream } = makeFixture({ batches: [120 * 1024, 120 * 1024, 120 * 1024] });
  // Simulate slow link ack RTT (e.g. 150 ms / 5 Mbps -> 240 ms ack).
  stream.ackRttMs = 240;
  assert.equal(mirror.isSlowLink(stream), true);
  assert.equal(mirror.packetBytes(stream), 128 * 1024);
  assert.equal(mirror.resourcePipelineBytes(stream), 160 * 1024);

  // Batch 1 (120 KB) + Batch 2 (120 KB) pipeline immediately (total ~240 KB unacked >= 160 KB slow cap).
  const p1 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  const p2 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  assert.equal(p1.sequence, 2);
  assert.equal(p2.sequence, 3);

  // Batch 3 must pause at ~240 KB unacked (never piling 512 KB onto a 5 Mbps pipe).
  let p3Done = false;
  const p3Promise = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope')
    .then(p => { p3Done = true; return p; });
  await new Promise(resolve => setTimeout(resolve, 45));
  assert.equal(p3Done, false, 'slow link must cap unacked bulk bytes at ~240 KB (2 x 128 KB)');

  // Acking seq 2 wakes batch 3 immediately.
  const p4Promise = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 2, wait_ms: 50 }, 'scope');
  const p3 = await p3Promise;
  assert.equal(p3.sequence, 4);
  assert.equal(p3.resources[0].key, 'r3');
  await p4Promise;
});

test('fast-to-slow link transition adapts on first slow ack and dispose() clears inflightBulk/ackTimed', async () => {
  const { mirror, stream } = makeFixture({ batches: [120 * 1024, 120 * 1024] });
  // Start fast (~60 ms acks).
  stream.ackRttMs = 60;
  assert.equal(mirror.isSlowLink(stream), false);
  assert.equal(mirror.packetBytes(stream), 256 * 1024);

  // Send seq 2, backdate its sentAt by 450 ms to simulate sudden link slowdown, then ack it.
  const p1 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  assert.equal(p1.sequence, 2);
  stream.inflightBulk.get(2).sentAt = Date.now() - 450;
  stream.acked = 2;
  mirror.pruneInflightBulk(stream);
  assert.equal(mirror.isSlowLink(stream), true, 'first 450 ms ack must switch stream to slow-link pacing');
  assert.equal(mirror.packetBytes(stream), 128 * 1024);
  assert.equal(mirror.resourcePipelineBytes(stream), 160 * 1024);

  // Subsequent fast acks (~50 ms) recover smoothly back to fast mode.
  for (let i = 0; i < 4; i++) mirror.recordAckRtt(stream, Date.now() - 50);
  assert.equal(mirror.isSlowLink(stream), false, 'sustained fast acks must restore normal WAN pacing');

  // dispose() clears tracking maps cleanly.
  stream.inflightBulk.set(99, { bytes: 64 * 1024, sentAt: Date.now() });
  (stream.ackTimed ??= new Map()).set(99, Date.now());
  mirror.dispose(stream);
  assert.equal(stream.inflightBulk.size, 0);
  assert.equal(stream.ackTimed.size, 0);
});

test('coalesced ack detects slow link, large reset samples once, hidden-tab ack skips RTT, and invalidate clears maps', async () => {
  const { mirror, stream, pushDomOp } = makeFixture({ batches: [120 * 1024] });
  stream.ackRttMs = 60;

  // 1) Coalesced ack: bulk seq=2 followed by small DOM seq=3; viewer jumps straight to after_sequence=3.
  const pBulk = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  assert.equal(pBulk.sequence, 2);
  pushDomOp({ op: 'text', id: 7, text: 'small-dom-after-bulk' });
  const pDom = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  assert.equal(pDom.sequence, 3);
  assert.equal(stream.inflightBulk.has(3), false, 'small DOM packet must not enter inflightBulk');
  stream.inflightBulk.get(2).sentAt = Date.now() - 450;

  // Viewer acks seq=3 (jumping past bulk seq=2): must still sample seq=2 and trigger slow-link mode.
  const pAfter = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 3, wait_ms: 20 }, 'scope');
  await pAfter;
  assert.equal(stream.inflightBulk.size, 0);
  assert.equal(mirror.isSlowLink(stream), true, 'coalesced ack jumping past bulk seq=2 must still trigger slow-link adaptation');

  // 2) Real large reset (>= 32 KB) only records in inflightBulk (never ackTimed) and samples EWMA exactly once.
  const origEval = mirror.evaluate;
  const origProtect = mirror.protectTargets;
  const origPrefetch = mirror.prefetchSheets;
  mirror.protectTargets = async () => {};
  mirror.prefetchSheets = () => {};
  mirror.evaluate = async (w, expr) => {
    if (expr.includes('.snapshot(')) {
      return {
        snapshot_complete: true, root: 'n1',
        nodes: [{ id: 'n1', parent: null, kind: 'document' }, { id: 'n2', parent: 'n1', kind: 'text', text: 'X'.repeat(40 * 1024) }],
        sheets: [], resources: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0,
      };
    }
    return origEval(w, expr);
  };
  const origRecord = mirror.recordAckRtt.bind(mirror);
  let samples = 0;
  mirror.recordAckRtt = (s, sentAt) => { samples++; return origRecord(s, sentAt); };
  const pReset = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 0, wait_ms: 500 }, 'scope');
  assert.equal(pReset.reset, true);
  assert.equal(pReset.fallback, undefined, 'large reset fixture must produce a real snapshot, not a fallback');
  assert.equal(stream.inflightBulk.has(pReset.sequence), true, 'large reset must be tracked in inflightBulk');
  assert.equal(stream.ackTimed?.has(pReset.sequence) ?? false, false, 'large reset must NOT also enter ackTimed');
  stream.acked = pReset.sequence;
  mirror.pruneInflightBulk(stream);
  assert.equal(samples, 1, 'large reset ack must sample EWMA exactly once');
  mirror.evaluate = origEval;
  mirror.protectTargets = origProtect;
  mirror.prefetchSheets = origPrefetch;

  // 3) Hidden-tab return: bulk packet sent 2.5 s before returning must NOT poison ackRttMs.
  stream.ackRttMs = 50;
  stream.hiddenAt = 1;
  stream.inflightBulk.set(12, { bytes: 80 * 1024, sentAt: Date.now() - 2500 });
  (stream.ackTimed ??= new Map()).set(11, Date.now() - 2500);
  stream.acked = 12;
  mirror.pruneInflightBulk(stream);
  assert.equal(stream.inflightBulk.size, 0, 'hidden-tab prune must still clear inflightBulk');
  assert.equal(stream.ackTimed.size, 0, 'hidden-tab prune must still clear ackTimed');
  assert.equal(stream.ackRttMs, 50, 'hidden-tab ack must not poison ackRttMs');
  assert.equal(mirror.isSlowLink(stream), false);

  // 4) invalidate(stream) clears inflightBulk and ackTimed.
  stream.hiddenAt = undefined;
  stream.inflightBulk.set(13, { bytes: 80 * 1024, sentAt: Date.now() });
  stream.ackTimed.set(14, Date.now());
  mirror.invalidate(stream);
  assert.equal(stream.inflightBulk.size, 0, 'invalidate() must clear inflightBulk');
  assert.equal(stream.ackTimed.size, 0, 'invalidate() must clear ackTimed');
});

test('pipelined resource batches hold offscreen continuation without starving in-viewport continuation, while large DOM/sheet packets hold all continuation', async () => {
  const { mirror, stream, pushDomOp } = makeFixture({ batches: [160 * 1024, 160 * 1024] });
  const drainExprs = [];
  const origEval = mirror.evaluate;
  mirror.evaluate = async (w, expr) => {
    if (expr.includes('drain(') || expr.includes('waitDrain(')) drainExprs.push(expr);
    return origEval(w, expr);
  };

  // 1. Send a 160 KB resource-only packet: bulkSeq advances, domBulkSeq stays 0 -> continuationHold is 'offscreen'.
  const p1 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  assert.equal(p1.sequence, 2);
  assert.equal(stream.bulkSeq, 2);
  assert.equal(stream.domBulkSeq ?? 0, 0, 'resource-only bulk packet must not bump domBulkSeq');
  assert.equal(mirror.bulkReady(stream), false);
  assert.equal(mirror.domBulkReady(stream), true);
  assert.equal(mirror.continuationHold(stream), 'offscreen');

  // 2. While p1 is unacked, the next credit passes 'offscreen' to drain() (allowing in-viewport deferred DOM).
  drainExprs.length = 0;
  const p2 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  assert.equal(p2.sequence, 3);
  assert.ok(drainExprs.some(e => e.includes(".drain('offscreen')")), `expected .drain('offscreen'), got ${JSON.stringify(drainExprs)}`);
  assert.equal(stream.domBulkSeq ?? 0, 0, 'second resource-only batch must still keep domBulkSeq clear');

  // 3. A DOM continuation packet (>= 32 KB raw ops, even when carrying images) bumps domBulkSeq -> continuationHold becomes true until acked.
  stream.acked = 3;
  mirror.pruneInflightBulk(stream);
  assert.equal(mirror.continuationHold(stream), false);
  assert.equal(mirror.nonResourceBulk({ ops: [{ op: 'text', id: 'n2', text: 'C'.repeat(40 * 1024) }], resources: [{ key: 'r1', data_base64: 'A'.repeat(40 * 1024) }] }), true, '32-96 KB DOM packet carrying images must count as nonResourceBulk');
  pushDomOp({ op: 'text', id: 'n2', text: 'B'.repeat(48 * 1024), continued: true });
  const p3 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 3, wait_ms: 500 }, 'scope');
  assert.equal(p3.sequence, 4);
  assert.equal(stream.domBulkSeq, 4, '32+ KB DOM packet must bump domBulkSeq');
  assert.equal(mirror.continuationHold(stream), true, 'unacked DOM bulk packet must hold all continuation');

  // 4. Acking p3 clears domBulkSeq and releases continuationHold.
  stream.acked = 4;
  mirror.pruneInflightBulk(stream);
  assert.equal(mirror.continuationHold(stream), false);
});

test('recent-scroll continuation packets do not ride large image batches, and ack-relaxed waitDrain re-drains before materializing images', async () => {
  const { mirror, stream } = makeFixture({ batches: [160 * 1024] });

  // 1. resourcesRide blocks image piggybacking right after a scroll (< QUIET_MS) whenever an in-view
  // continuation is still pending (both on continuation chunks and on urgent non-continuation DOM bursts
  // that deferred continuation to the next credit), while keeping offscreen and non-scroll loads unchanged.
  stream.scrollInputAt = Date.now();
  stream.inViewPending = true;
  assert.equal(mirror.resourcesRide(stream, { ops: [{ op: 'children', id: 'n2', nodes: [], continued: true }], snapshot_complete: false, in_view_pending: true }), false, 'recent-scroll in-view continuation packet must not carry large image batches');
  assert.equal(mirror.resourcesRide(stream, { ops: [{ op: 'text', id: 'n2', text: 'x' }], snapshot_complete: false, in_view_pending: true }), false, 'urgent DOM burst while in-view continuation is pending must not carry large image batches');
  stream.inViewPending = false;
  assert.equal(mirror.resourcesRide(stream, { ops: [{ op: 'children', id: 'n2', nodes: [], continued: true }], snapshot_complete: false, in_view_pending: false }), true, 'offscreen continuation with no in-view section pending still rides resources');
  assert.equal(mirror.resourcesRide(stream, { ops: [{ op: 'text', id: 'n2', text: 'x' }], snapshot_complete: false, in_view_pending: false }), true, 'non-continuation packet with no in-view continuation pending still rides resources');
  stream.scrollInputAt = 0;
  stream.inViewPending = true;
  assert.equal(mirror.resourcesRide(stream, { ops: [{ op: 'children', id: 'n2', nodes: [], continued: true }], snapshot_complete: false, in_view_pending: true }), true, 'initial load before scroll still rides resources');

  // 2. On a long page WITHOUT a scroll, an unacked post-reset DOM bulk packet keeps main's image pipelining
  // (up to resourcePipelineBytes); ONLY during a recent scroll while in-view continuation is still pending
  // does resourcesReady pause new image batches behind the unacked DOM bulk packet.
  stream.header.snapshot_complete = 'false';
  stream.resetAt = 1;
  stream.domBulkSeq = 2;
  stream.bulkSeq = 2;
  stream.acked = 1;
  stream.inflightBulk = new Map([[2, { bytes: 48 * 1024, sentAt: Date.now() }]]);
  stream.scrollInputAt = 0;
  stream.inViewPending = false;
  assert.equal(mirror.resourcesReady(stream), true, 'long page without scroll must keep main image pipelining even with unacked post-reset DOM bulk');
  stream.scrollInputAt = Date.now();
  stream.inViewPending = false;
  assert.equal(mirror.resourcesReady(stream), true, 'scrolled page with no in-view continuation pending keeps image pipelining');
  stream.inViewPending = true;
  assert.equal(mirror.resourcesReady(stream), false, 'recent scroll with in-view continuation still pending pauses new image batches behind unacked DOM bulk');

  // 3. When waitDrain starts with holdContinuation=true and an ack relaxes continuationHold during the wait,
  // Mirror2 re-drains with the relaxed hold instead of materializing an image-only packet first.
  const drainCalls = [];
  const origEval = mirror.evaluate;
  const baseDelta = { snapshot_complete: false, in_view_pending: true, ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0 };
  mirror.evaluate = async (w, expr) => {
    if (expr.includes('.waitDrain(')) {
      drainCalls.push(expr);
      // Simulate ack arriving during waitDrain(waitMs, true) so continuationHold relaxes to false.
      stream.acked = 2;
      mirror.pruneInflightBulk(stream);
      return { ...baseDelta };
    }
    if (expr.includes('.drain(')) {
      drainCalls.push(expr);
      if (drainCalls.length >= 3) {
        return { ...baseDelta, ops: [{ op: 'text', id: 'n2', text: 'unblocked-inview', continued: true }] };
      }
      return { ...baseDelta };
    }
    return origEval(w, expr);
  };
  stream.scrollInputAt = Date.now();
  const pkt = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
  assert.equal(pkt.ops?.some(op => op.continued && op.text === 'unblocked-inview'), true, `expected re-drained continuation op, got ${JSON.stringify(pkt)}`);
  assert.equal(pkt.resources?.length ?? 0, 0, 're-drained recent-scroll continuation packet must not wait behind image batch');
  assert.ok(drainCalls.some(e => e.includes('.waitDrain(') && e.includes(',true')), 'initial waitDrain had full hold');
  assert.ok(drainCalls.at(-1).includes('.drain()'), `expected immediate relaxed .drain(), got ${JSON.stringify(drainCalls)}`);
});

test('scrolling an incomplete page defers offscreen images only while in-view continuation is pending, then fetches near-bottom photos ahead of the bottom', async () => {
  const { mirror, stream } = makeFixture({ batches: [] });
  delete mirror.materialize;
  stream.header.snapshot_complete = 'false';
  let inViewPending = true;
  const evaluate = mirror.evaluate;
  mirror.evaluate = async (world, expr) => {
    if (expr.includes('.nearImages(')) {
      const near = [['r1', 320, 200, 64000]];
      if (!expr.includes('.nearImages(0)')) near.push(['r2', 320, 200, 0]);
      return { near, all: ['r1', 'r2'] };
    }
    const result = await evaluate(world, expr);
    return { ...result, snapshot_complete: false, in_view_pending: inViewPending, loaded: 2 };
  };
  for (const key of ['r1', 'r2']) {
    const resource = { key, resource_id: key.slice(1).repeat(64), mime_type: 'image/jpeg', data_base64: 'A'.repeat(48000) };
    stream.resources.set(key, { key, kind: 'image', state: 'ok', resource, sent: false });
  }
  const next = after_sequence => mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence, wait_ms: 500 }, 'scope');
  // 1. Right after scroll with in-view deferred DOM still pending: only visible r1 is fetched (margin = 0).
  stream.scrollInputAt = Date.now();
  stream.inViewPending = true;
  const moving = await next(1);
  assert.deepEqual(moving.resources.map(r => r.key), ['r1']);
  assert.deepEqual(await mirror.materialize(stream.world, stream, null, 2), []);

  // 2. Once in-view continuation finishes (inViewPending = false), STILL within the scroll window,
  // offscreen NEAR_PX lookahead resumes immediately so near-bottom r2 is fetched BEFORE reaching the bottom.
  inViewPending = false;
  stream.scrollInputAt = Date.now();
  const ahead = await next(moving.sequence);
  assert.deepEqual(ahead.resources.map(r => r.key), ['r2'], 'near-bottom image r2 must be fetched ahead once in-view continuation finishes, even while still scrolling');
});

test('scrollTo wakes a genuinely parked offscreen waiter asynchronously with zero synchronous geometry calls and paces fast scroll bursts', async () => {
  let rectCalls = 0;
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1', backgroundImage: 'none', fontFamily: 'sans-serif',
    overflowX: 'visible', overflowY: 'visible', position: 'static', zIndex: 'auto', content: 'normal',
    float: 'none', transform: 'none', boxSizing: 'border-box',
    marginTop: '0px', marginBottom: '0px', marginLeft: '0px', marginRight: '0px',
    paddingTop: '0px', paddingBottom: '0px', paddingLeft: '0px', paddingRight: '0px',
    borderTopWidth: '0px', borderBottomWidth: '0px', borderLeftWidth: '0px', borderRightWidth: '0px',
    flexDirection: 'row', flexWrap: 'nowrap', writingMode: 'horizontal-tb', getPropertyValue: () => '',
  };
  function Element() {}
  function HTMLElement() {}
  HTMLElement.prototype = Object.create(Element.prototype);
  function Document() {}
  const ctx = {
    innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0, visualViewport: { scale: 1 },
    scrollTo(x, y) { ctx.scrollX = typeof x === 'object' ? (x.left || 0) : x; ctx.scrollY = typeof x === 'object' ? (x.top || 0) : y; },
    devicePixelRatio: 1, location: { href: 'https://example.com/' },
    getComputedStyle: el => el._style || defaultStyle,
    addEventListener() {}, removeEventListener() {},
    requestAnimationFrame: cb => setTimeout(() => cb(performance.now()), 16),
    cancelAnimationFrame: id => clearTimeout(id),
    setTimeout, clearTimeout, queueMicrotask, performance, URL, AbortController,
    PerformanceObserver: class { observe() {} disconnect() {} },
    CSS: { escape: s => String(s) },
    Node: { ELEMENT_NODE: 1, TEXT_NODE: 3, COMMENT_NODE: 8, DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11 },
    Element, HTMLElement, Document,
    HTMLImageElement: function() {}, HTMLVideoElement: function() {}, HTMLCanvasElement: function() {},
    HTMLIFrameElement: function() {}, HTMLInputElement: function() {}, HTMLTextAreaElement: function() {},
    HTMLSelectElement: function() {}, HTMLStyleElement: function() {}, HTMLLinkElement: function() {},
    SVGElement: function() {}, ShadowRoot: function() {},
    MutationObserver: class { observe() {} disconnect() {} takeRecords() { return []; } },
    ResizeObserver: class { observe() {} disconnect() {} },
    IntersectionObserver: class { observe() {} disconnect() {} },
  };
  ctx.window = ctx; ctx.self = ctx; ctx.globalThis = ctx;
  const makeEl = (tag, yPos, h = 200) => {
    const el = Object.create(HTMLElement.prototype);
    return Object.assign(el, {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag.toLowerCase(), namespaceURI: 'http://www.w3.org/1999/xhtml',
      attributes: [], childNodes: [], children: [], firstChild: null, lastChild: null, parentNode: null, parentElement: null,
      isConnected: true, ownerDocument: null, baseURI: 'https://example.com/', scrollLeft: 0, scrollTop: 0,
      scrollWidth: 1280, scrollHeight: h, clientWidth: 1280, clientHeight: h, offsetWidth: 1280, offsetHeight: h,
      getAttribute: () => null, hasAttribute: () => false, getRootNode: () => doc,
      getBoundingClientRect() { rectCalls++; const top = yPos - ctx.scrollY; return { left: 0, top, right: 1280, bottom: top + h, width: 1280, height: h, x: 0, y: top }; },
      querySelectorAll: () => [], matches: () => false,
    });
  };
  const N = 250;
  const html = makeEl('html', 0, N * 200), head = makeEl('head', 0, 0), body = makeEl('body', 0, N * 200);
  html.childNodes = [head, body]; html.children = [head, body]; html.firstChild = head; html.lastChild = body;
  head.parentNode = html; head.parentElement = html; body.parentNode = html; body.parentElement = html;
  for (let i = 0; i < N; i++) {
    const sec = makeEl('section', i * 200, 200), p1 = makeEl('p', i * 200, 100), p2 = makeEl('p', i * 200 + 100, 100);
    const t1 = { nodeType: 3, nodeValue: `A${i}`, data: `A${i}`, parentNode: p1, isConnected: true };
    const t2 = { nodeType: 3, nodeValue: `B${i}`, data: `B${i}`, parentNode: p2, isConnected: true };
    p1.childNodes = [t1]; p1.firstChild = t1; p1.lastChild = t1; p1.parentNode = sec; p1.parentElement = sec;
    p2.childNodes = [t2]; p2.firstChild = t2; p2.lastChild = t2; p2.parentNode = sec; p2.parentElement = sec;
    sec.childNodes = [p1, p2]; sec.children = [p1, p2]; sec.firstChild = p1; sec.lastChild = p2;
    sec.parentNode = body; sec.parentElement = body; body.childNodes.push(sec); body.children.push(sec);
  }
  body.firstChild = body.childNodes[0]; body.lastChild = body.childNodes.at(-1);
  const allEls = [html, head, body, ...body.children.flatMap(s => [s, ...s.children])];
  const doc = Object.assign(Object.create(Document.prototype), {
    nodeType: 9, documentElement: html, head, body, childNodes: [html], children: [html], firstChild: html, lastChild: html,
    scrollingElement: html, readyState: 'complete', visibilityState: 'visible', title: 'T', URL: 'https://example.com/',
    baseURI: 'https://example.com/', location: ctx.location, styleSheets: [],
    fonts: { ready: Promise.resolve(), forEach() {}, addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function*() {} },
    addEventListener() {}, removeEventListener() {}, querySelectorAll: () => [],
    getElementsByTagName: t => (t === '*' ? allEls : []), getElementById: () => null, getSelection: () => null,
    elementsFromPoint: () => [], createTreeWalker: () => ({ nextNode: () => null }), nodeName: '#document',
  });
  html.parentNode = doc; for (const el of allEls) el.ownerDocument = doc;
  ctx.document = doc;

  const api = vm.runInNewContext(`${mirror2ObserverExpression()}; globalThis.__charioxMirror2.get('t');`, ctx);
  try {
    api.snapshot([], { viewport_first: true });
    for (let k = 0; k < 20; k++) {
      const raw = api.drain(false, false);
      const parsed = typeof raw === 'string' ? JSON.parse(raw) : raw;
      if (parsed.snapshot_viewport_complete || parsed.snapshot_complete) break;
    }
    api.drain('offscreen', false);

    // 1. Genuinely park waitDrain(500, 'offscreen'), then scrollTo into deferred sections.
    let resolved = false;
    const wait1 = api.waitDrain(500, 'offscreen').then(raw => { resolved = true; return typeof raw === 'string' ? JSON.parse(raw) : raw; });
    await new Promise(r => setTimeout(r, 10));
    assert.equal(resolved, false, 'waitDrain(500, offscreen) must genuinely park when nothing is in view');
    rectCalls = 0;
    const t0 = performance.now();
    api.scrollTo({ x: 0, y: 20000 });
    assert.equal(rectCalls, 0, 'scrollTo must not measure deferred sections synchronously');
    assert.equal(resolved, false, 'scrollTo must not run the parked drain synchronously');
    const pkt1 = await wait1;
    const wake1Ms = performance.now() - t0;
    assert.ok(wake1Ms < 200, `parked waiter should wake promptly after scrollTo, took ${wake1Ms.toFixed(1)} ms`);
    assert.ok((pkt1.ops?.length ?? 0) > 0, 'woken drain should ship newly in-view deferred sections');

    // 2. Rapid burst immediately after: next scroll wake is paced (>= 40 ms) and trailing scroll still wakes.
    let resolved2 = false;
    const wait2 = api.waitDrain(500, 'offscreen').then(raw => { resolved2 = true; return typeof raw === 'string' ? JSON.parse(raw) : raw; });
    await new Promise(r => setTimeout(r, 5));
    assert.equal(resolved2, false, 'second waitDrain should park after draining current viewport');
    rectCalls = 0;
    const tBurst = performance.now();
    api.scrollTo({ x: 0, y: 30000 });
    api.scrollTo({ x: 0, y: 40000 });
    assert.equal(rectCalls, 0, 'burst scrollTo calls must remain O(1) with zero synchronous geometry reads');
    const pkt2 = await wait2;
    const wake2Ms = performance.now() - tBurst;
    assert.ok(wake2Ms >= 30 && wake2Ms < 250, `paced trailing wake should fire after minGap and before timeout, got ${wake2Ms.toFixed(1)} ms`);
    assert.ok((pkt2.ops?.length ?? 0) > 0, 'trailing scroll wake should ship deferred sections at final scroll position');
  } finally {
    api.dispose();
  }
});
