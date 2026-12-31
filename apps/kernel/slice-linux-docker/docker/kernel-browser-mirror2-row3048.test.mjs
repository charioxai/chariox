import test from 'node:test';
import assert from 'node:assert/strict';
import { Mirror2 } from './kernel-browser-mirror2.mjs';
import { MirrorFrames } from './kernel-browser-mirror2-frames.mjs';

function makeBaseMirror(overrides = {}) {
  const connection = {
    isOpen: () => true,
    send: async (method) => {
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'f-main', loaderId: 'doc-1' } } };
      return {};
    },
  };
  const tab = { tab_id: 'tab-1', target_id: 'tgt-1', document_id: 'doc-1', url: 'https://about.gitlab.com/' };
  const browser = {
    connection,
    sessionsByTarget: new Map([[tab.target_id, 'sess-1']]),
    documentIdsByTarget: new Map([[tab.target_id, tab.document_id]]),
    responseBodies: { settled: 0, read: () => null, pendingUntil: () => 0, inFlight: () => false, forgetFonts: () => {} },
    whenDocumentMoves: () => ({ promise: new Promise(() => {}), cancel: () => {} }),
    ...overrides.browser,
  };
  const host = {
    generation: 1,
    protection: 'mask',
    browser,
    tabs: new Map([[tab.tab_id, tab]]),
    scales: new Map([[tab.tab_id, 1]]),
    pageSize: () => ({ width: 1280, height: 800 }),
    timing: () => {},
    ...overrides.host,
  };
  const stream = {
    id: 'sub-3048',
    tab_id: tab.tab_id,
    generation: 1,
    document_id: tab.document_id,
    layoutKey: '1280x800#0',
    policy: 'mask',
    sentScroll: [0, 0],
    pageScroll: JSON.stringify([0, 0]),
    header: { snapshot_complete: 'true', scroll: [0, 0] },
    title: 'GitLab',
    ...overrides.stream,
  };
  const service = {
    host,
    streams: new Map([[stream.id, stream]]),
    require: () => stream,
  };
  const mirror = new Mirror2(service);
  mirror.stream(stream);
  Object.assign(stream, {
    issued: 5,
    acked: 5,
    resetAt: 1,
    document_id: tab.document_id,
    layoutKey: '1280x800#0',
    policy: 'mask',
    sentScroll: [0, 0],
    pageScroll: JSON.stringify([0, 0]),
    header: { snapshot_complete: 'true', scroll: [0, 0] },
    title: 'GitLab',
    introduced: new Map(),
    identity: new Map(),
    lists: new Map(),
    ...(overrides.streamAfterInit ?? {}),
  });
  const world = {
    ref: '__m2',
    connection,
    sessionId: 'sess-1',
    contextId: 1,
    frame: { id: 'f-main', loaderId: 'doc-1' },
    documentId: tab.document_id,
    patience: () => 5000,
  };
  stream.world = world;
  mirror.world = async () => world;
  mirror.syncScriptFonts = async () => false;
  mirror.protectTargets = async () => {};
  mirror.askWheelBackground = () => {};
  mirror.askWheel = async () => {};
  mirror.askBehindRead = () => {};
  mirror.prefetchSheets = () => {};
  mirror.sheetOps = async () => [];
  mirror.tiles = async () => [];
  return { mirror, stream, world, tab, host, connection };
}

const emptyDelta = (overrides = {}) => ({
  snapshot_complete: true,
  ops: [],
  changed: [],
  resources: [],
  sheets: [],
  scroll: [0, 0],
  focused: null,
  selection: null,
  fragment: null,
  opaque: false,
  pressed: 0,
  loaded: 1,
  ...overrides,
});

test('Row 3048 (1): main-document cookie-bar removal with a 2.5s newly added foreign frame ships immediately without waiting for attach, drain, fonts, or materialize', async () => {
  const { mirror, stream, world } = makeBaseMirror();
  let mountCalls = 0;
  let drainChildCalls = 0;
  let refreshFontCalls = 0;
  let materializeCalls = 0;

  // Existing already-sent image resource must never be wiped by the removal or follow-up mount.
  stream.resources.set('r1', { key: 'r1', kind: 'image', url: 'https://cdn.example/hero.png', state: 'ok', sent: true, resource: { key: 'r1', resource_id: 'hero-sha', mime_type: 'image/png', data_base64: 'AAAA' } });
  // Simulate a slow existing child frame already attached.
  stream.frames.set('n50', { slot: 1, owner: 'n50', child: { ref: '__c1', frame: { id: 'f-c1' } }, loaderId: 'l1', hostSlot: 0, depth: 1, documentId: 'n1000001', scroll: '[0,0]', fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, opaqueCount: 0, pendingSheets: [] });
  stream.frameSlots.set(1, stream.frames.get('n50'));

  mirror.refreshFonts = async () => { refreshFontCalls++; await new Promise(r => setTimeout(r, 400)); return false; };
  const origMaterialize = mirror.materialize.bind(mirror);
  mirror.materialize = async (...args) => { materializeCalls++; await new Promise(r => setTimeout(r, 400)); return origMaterialize(...args); };

  // Slow 2.5 s foreign frame mount.
  mirror.frames.owners = async () => new Map([['n90', { id: 'f-slow', oopif: true }]]);
  mirror.frames.measureRects = async () => ({ n90: [20, 120, 640, 360], n50: [0, 2000, 300, 250] });
  mirror.frames.mount = async (_host, _hostSlot, st, owner) => {
    mountCalls++;
    await new Promise(r => setTimeout(r, 2500));
    const slot = mirror.frames.nextSlot(st);
    const entry = { slot, owner, child: { ref: '__c2', frame: { id: 'f-slow' } }, loaderId: 'lslow', hostSlot: 0, depth: 1, documentId: `n${slot * 1e6 + 1}`, scroll: '[0,0]', fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, opaqueCount: 0, pendingSheets: [] };
    st.frames.set(owner, entry);
    st.frameSlots.set(slot, entry);
    st.deferredFrames.delete(owner);
    return {
      records: [{ id: entry.documentId, kind: 'document', parent: owner }, { id: `n${slot * 1e6 + 2}`, kind: 'element', tag: 'div', parent: entry.documentId }],
      ops: [],
      sheetOps: [],
      resources: [],
    };
  };
  mirror.frames.drain = async () => {
    drainChildCalls++;
    await new Promise(r => setTimeout(r, 400));
    return { ops: [], sheetOps: [], resources: [], changed: [], opaqueGrew: false };
  };

  // Packet 1 delta: hides #onetrust-banner-sdk (n80) and inserts a new visible foreign iframe (n90) with explicit layout box.
  const removalDelta = emptyDelta({
    ops: [
      { op: 'attr', id: 'n80', name: 'style', value: 'display: none !important;' },
      {
        op: 'children',
        id: 'n2',
        children: ['n10', 'n90'],
        nodes: [
          { id: 'n90', kind: 'frame', tag: 'iframe', parent: 'n2', foreign: true, size: [640, 360], attrs: { width: '640', height: '360', style: 'width:640px;height:360px;display:block' } },
        ],
      },
    ],
  });
  let drainStep = 0;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('drain') || expr.includes('waitDrain')) {
      drainStep++;
      if (drainStep === 1) return removalDelta;
      return emptyDelta();
    }
    return null;
  };

  // 1) First packet MUST deliver cookie-bar removal immediately (< 250 ms), NOT wait 2.5 s for n90 or 400 ms for child drain/fonts/materialize.
  const t0 = Date.now();
  const pkt1 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: 5, wait_ms: 50 }, 'scope');
  const elapsed1 = Date.now() - t0;
  assert.ok(elapsed1 < 250, `main-DOM cookie removal waited ${elapsed1}ms (must leave at once without waiting for 2.5s frame or slow fonts/materialize)`);
  assert.equal(mountCalls, 0, 'newly added foreign frame must NOT mount synchronously inside main-DOM removal packet');
  assert.equal(drainChildCalls, 0, 'existing child frame drain must NOT block main-DOM removal packet');
  assert.equal(refreshFontCalls, 0, 'removal/restyle packet must NOT wait for refreshFonts');
  assert.equal(materializeCalls, 0, 'removal/restyle packet must NOT wait for materialize');

  const bannerOp = pkt1.ops.find(op => op.op === 'attr' && op.id === 'n80');
  assert.ok(bannerOp, 'cookie banner hide attr op must arrive in Packet 1');
  // Limit (b): iframe keeps its kind='frame' (code 3) and exact size/style in Packet 1 so nothing below it jumps.
  const childrenOp = pkt1.ops.find(op => op.op === 'children' && op.id === 'n2');
  const frameTuple = childrenOp?.nodes?.[0];
  assert.ok(Array.isArray(frameTuple), 'owner iframe compact wire tuple must be emitted in Packet 1');
  assert.equal(frameTuple[0], 90, 'wire tuple delta id must encode n90');
  assert.equal(frameTuple[2], 3, 'deferred iframe must stay kind=frame (KIND_CODES.frame === 3, not tile 5)');
  assert.equal(frameTuple[3]?.width, '640');
  assert.equal(frameTuple[3]?.height, '360');
  assert.equal(frameTuple[4]?.foreign, undefined, 'foreign marker must be stripped before wire serialization');
  assert.deepEqual(frameTuple[4]?.size, [640, 360], 'deferred iframe must keep its exact Chrome size from Packet 1');
  assert.equal(stream.deferredFrames.has('n90'), true, 'newly added foreign frame must be queued in deferredFrames');
  assert.equal(stream.resources.get('r1')?.sent, true, 'existing already-sent image resource must remain intact');

  // 2) Follow-up quiet credit mounts n90 and emits its child document under n90 without modifying n90's outer box.
  const pkt2 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: pkt1.sequence, wait_ms: 50 }, 'scope');
  assert.equal(mountCalls, 1, 'follow-up credit must mount queued visible foreign frame');
  const mountOp = pkt2.ops.find(op => op.op === 'children' && op.id === 'n90');
  assert.ok(mountOp, 'follow-up packet must hydrate n90 child document');
  assert.equal(mountOp.children.length, 1);
  assert.equal(stream.frames.has('n90'), true);
  assert.equal(stream.resources.get('r1')?.sent, true, 'already-sent image resource must still be intact after follow-up mount');
});

test('Row 3048 (2): deferred foreign frames mount visible-first, then look-ahead/off-screen, and 0x0/1x1 trackers never ahead of visible frames (and grow-to-visible promotes immediately)', async () => {
  const { mirror, stream } = makeBaseMirror();
  const mountedOrder = [];
  const rects = {
    n_tracker1: [0, 0, 1, 1],       // 1x1 pixel tracker inside viewport coords!
    n_tracker0: [0, 0, 0, 0],       // 0x0 hidden tracker
    n_offscreen: [0, 5000, 400, 300], // far offscreen
    n_small_vis: [10, 10, 100, 100],  // visible 10,000 px^2
    n_big_vis: [200, 10, 600, 400],   // visible 240,000 px^2
  };
  mirror.frames.owners = async () => new Map(Object.keys(rects).map(id => [id, { id: `f-${id}`, oopif: true }]));
  mirror.frames.measureRects = async (_host, ids) => Object.fromEntries(ids.map(id => [id, rects[id] ?? null]));
  mirror.frames.mount = async (_host, _hostSlot, st, owner) => {
    mountedOrder.push(owner);
    const slot = mirror.frames.nextSlot(st);
    const entry = { slot, owner, child: { ref: `__c${slot}`, frame: { id: `f-${owner}` } }, loaderId: `l-${owner}`, hostSlot: 0, depth: 1, documentId: `n${slot * 1e6 + 1}`, scroll: '[0,0]', fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, opaqueCount: 0, pendingSheets: [] };
    st.frames.set(owner, entry);
    st.frameSlots.set(slot, entry);
    st.deferredFrames.delete(owner);
    return { records: [{ id: entry.documentId, kind: 'document', parent: owner }], ops: [], sheetOps: [], resources: [] };
  };

  for (const id of Object.keys(rects)) {
    stream.deferredFrames.set(id, { hostSlot: 0, depth: 1, pendingPublish: true });
  }

  // Step 1 with maxAttach=1: largest visible frame mounts FIRST (NOT the 1x1 tracker at 0,0!).
  const step1 = await mirror.frames.rebalance(stream, 'mask', { tab_id: 'tab-1' }, false, { maxAttach: 1 });
  assert.deepEqual(mountedOrder, ['n_big_vis'], 'largest in-viewport frame must mount before 1x1/0x0 trackers and smaller frames');
  assert.equal(step1.morePending, true, 'more visible/offscreen frames remain');

  // Step 2: smaller visible frame mounts next.
  await mirror.frames.rebalance(stream, 'mask', { tab_id: 'tab-1' }, false, { maxAttach: 1 });
  assert.deepEqual(mountedOrder, ['n_big_vis', 'n_small_vis']);

  // Step 3: off-screen frame mounts after visible frames.
  await mirror.frames.rebalance(stream, 'mask', { tab_id: 'tab-1' }, false, { maxAttach: 1 });
  assert.deepEqual(mountedOrder, ['n_big_vis', 'n_small_vis', 'n_offscreen']);

  // Step 4: only 1x1 and 0x0 trackers remain -> neither wastes a mount while hidden/1x1.
  const step4 = await mirror.frames.rebalance(stream, 'mask', { tab_id: 'tab-1' }, false, { maxAttach: 1 });
  assert.deepEqual(mountedOrder, ['n_big_vis', 'n_small_vis', 'n_offscreen'], '0x0 and 1x1 tracker iframes must not eagerly mount while <=1x1');
  assert.equal(Boolean(step4.morePending), false, 'no spin-loop morePending when only 0x0/1x1 trackers remain');

  // Step 5: if n_tracker1 later expands into a real visible widget (400x300), it promotes and mounts!
  rects.n_tracker1 = [50, 50, 400, 300];
  await mirror.frames.rebalance(stream, 'mask', { tab_id: 'tab-1' }, false, { maxAttach: 1 });
  assert.deepEqual(mountedOrder, ['n_big_vis', 'n_small_vis', 'n_offscreen', 'n_tracker1'], 'an iframe that starts 1x1 and grows visible must promote and mount');
});

test('Row 3048 (3): ordering invariant — no child delta precedes mount, and an owner removed before mount is pruned cleanly', async () => {
  const { mirror, stream } = makeBaseMirror();
  let mountAttempts = [];
  const drainedOwners = [];
  mirror.frames.owners = async () => new Map(); // n91 was removed from Chrome before follow-up mount
  mirror.frames.measureRects = async () => ({ n91: null }); // disconnected in observer
  mirror.frames.mount = async (_h, _hs, _st, owner) => {
    mountAttempts.push(owner);
    return { records: [{ id: 'n1000001', kind: 'document', parent: owner }], ops: [], sheetOps: [], resources: [] };
  };
  const origDrain = mirror.frames.drain.bind(mirror.frames);
  mirror.frames.drain = async (st, ...rest) => {
    for (const owner of st.frames.keys()) drainedOwners.push(owner);
    return origDrain(st, ...rest);
  };

  let step = 0;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('drain') || expr.includes('waitDrain')) {
      step++;
      if (step === 1) {
        return emptyDelta({
          ops: [{
            op: 'children', id: 'n2', children: ['n91'],
            nodes: [{ id: 'n91', kind: 'frame', tag: 'iframe', parent: 'n2', foreign: true, size: [300, 200] }],
          }],
        });
      }
      if (step === 2) {
        // Main doc removes n91 before mount ever ran!
        return emptyDelta({ ops: [{ op: 'children', id: 'n2', children: [], nodes: [] }] });
      }
      return emptyDelta();
    }
    return null;
  };

  const p1 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: 5, wait_ms: 50 }, 'scope');
  assert.equal(stream.deferredFrames.has('n91'), true);
  assert.deepEqual(drainedOwners, [], 'unmounted frame n91 must never be drained');

  const p2 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: p1.sequence, wait_ms: 50 }, 'scope');
  assert.ok(p2.ops.some(op => op.op === 'children' && op.id === 'n2' && op.children.length === 0));

  // Follow-up quiet credit runs rebalance: n91 is gone (rect null / unowned) -> pruned cleanly, never mounted.
  await mirror.frames.rebalance(stream, 'mask', { tab_id: 'tab-1' }, false, { maxAttach: 1 });
  assert.deepEqual(mountAttempts, [], 'removed owner n91 must not be mounted');
  assert.equal(stream.deferredFrames.has('n91'), false, 'removed owner n91 must be pruned from deferredFrames');
});

test('Row 3048 (4): continuous main-DOM updates cannot starve deferred frames or child drains past CHILD_WORK_MAX_WAIT_MS, and parallel opaqueBoxes/drain preserve order & clip', async () => {
  const { mirror, stream } = makeBaseMirror();
  let mountCount = 0;
  let drainCount = 0;
  stream.frames.set('n50', { slot: 1, owner: 'n50', child: { ref: '__c1', frame: { id: 'f-c1' } }, loaderId: 'l1', hostSlot: 0, depth: 1, documentId: 'n1000001', scroll: '[0,0]', fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, opaqueCount: 0, pendingSheets: [] });
  stream.frameSlots.set(1, stream.frames.get('n50'));
  stream.regionRecords = new Map([['n2', { parent: null, kind: 'element', foreign: false, children: new Set(['n92']) }], ['n92', { parent: 'n2', kind: 'frame', foreign: false, children: new Set() }]]);
  stream.deferredFrames.set('n92', { hostSlot: 0, depth: 1, parent: 'n2' });
  stream.scrollRebalancePending = true;

  mirror.frames.owners = async () => new Map([['n92', { id: 'f-92', oopif: true }]]);
  mirror.frames.measureRects = async () => ({ n92: [10, 10, 400, 300], n50: [10, 400, 400, 300] });
  mirror.frames.mount = async (_h, _hs, st, owner) => {
    mountCount++;
    const slot = mirror.frames.nextSlot(st);
    const entry = { slot, owner, child: { ref: `__c${slot}`, frame: { id: 'f-92' } }, loaderId: 'l92', hostSlot: 0, depth: 1, documentId: `n${slot * 1e6 + 1}`, scroll: '[0,0]', fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, opaqueCount: 0, pendingSheets: [] };
    st.frames.set(owner, entry);
    st.frameSlots.set(slot, entry);
    st.deferredFrames.delete(owner);
    return { records: [{ id: entry.documentId, kind: 'document', parent: owner }], ops: [], sheetOps: [], resources: [] };
  };
  mirror.frames.drain = async () => {
    drainCount++;
    return { ops: [], sheetOps: [], resources: [], changed: [], opaqueGrew: false };
  };

  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('drain') || expr.includes('waitDrain')) {
      return emptyDelta({ ops: [{ op: 'attr', id: 'n10', name: 'style', value: 'display: none;' }] });
    }
    return null;
  };

  // First continuous-mutation packet defers both rebalance and child drain.
  const p1 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: 5, wait_ms: 50 }, 'scope');
  assert.equal(mountCount, 0);
  assert.equal(drainCount, 0);

  // Backdate deferral timestamps past 250 ms starvation cap -> next packet MUST advance both.
  stream.scrollRebalanceDeferredSince = Date.now() - 300;
  stream.childDrainDeferredSince = Date.now() - 300;
  await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: p1.sequence, wait_ms: 50 }, 'scope');
  assert.equal(mountCount, 1, 'starvation cap must mount deferred visible frame under continuous main-DOM churn');
  assert.equal(drainCount, 1, 'starvation cap must drain attached child frames under continuous main-DOM churn');
});

test('Row 3048 (5): materialize() yields after MATERIALIZE_TIME_BUDGET_MS and on mid-batch click input instead of stalling stream.chain for 1 s', async () => {
  const { mirror, stream } = makeBaseMirror();
  const png1x1 = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2dIAAAAASUVORK5CYII=', 'base64');
  for (let i = 1; i <= 12; i++) {
    stream.resources.set(`r${i}`, { key: `r${i}`, kind: 'image', url: `https://cdn.example/img${i}.png`, slot: 0, state: 'new', tries: 0 });
  }
  let reads = 0;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('loadedCount')) return 1;
    if (expr.includes('nearImages')) {
      return { all: [...stream.resources.keys()], near: [...stream.resources.keys()].map((k, idx) => [k, 200, 100, 20000 - idx]), hidden: [] };
    }
    return null;
  };
  mirror.readSource = async (_page, entry) => {
    reads++;
    await new Promise(r => setTimeout(r, 45));
    return { body: png1x1, pendingUntil: 0, provisional: false };
  };

  // Budget slice: 12 images * 45 ms = 540 ms unbounded, must yield after ~100 ms once >=1 resource emitted.
  const t0 = Date.now();
  const firstBatch = await mirror.materialize(stream.world, stream, null, 1, false);
  const dtBudget = Date.now() - t0;
  assert.ok(firstBatch.length >= 1 && firstBatch.length < 12, `expected time-sliced batch, got ${firstBatch.length} in ${dtBudget} ms`);
  assert.ok(dtBudget < 260, `materialize() must yield after time slice, took ${dtBudget} ms`);

  // Mid-batch click input: arriving click aborts remaining items immediately.
  reads = 0;
  mirror.readSource = async () => {
    reads++;
    if (reads === 1) stream.inputAt = Date.now() + 1;
    await new Promise(r => setTimeout(r, 30));
    return { body: png1x1, pendingUntil: 0, provisional: false };
  };
  const inputBatch = await mirror.materialize(stream.world, stream, null, 2, false);
  assert.equal(reads, 1, `materialize() must stop reading once click input arrives mid-batch (read ${reads})`);
  assert.equal(inputBatch.length, 1);
});

test('Row 3048 (6): rebalance(visibleOnly) defers off-screen frames during recentInput without spinning empty packets', async () => {
  const { mirror, stream } = makeBaseMirror();
  const mounted = [];
  stream.deferredFrames.set('n_off', { hostSlot: 0, depth: 1, parent: 'n2' });
  stream.regionRecords = new Map([['n2', { parent: null, kind: 'element', foreign: false, children: new Set(['n_off']) }], ['n_off', { parent: 'n2', kind: 'frame', foreign: false, children: new Set() }]]);
  stream.scrollRebalancePending = true;
  stream.inputAt = Date.now();

  mirror.frames.owners = async () => new Map([['n_off', { id: 'f-off', oopif: true }]]);
  mirror.frames.measureRects = async () => ({ n_off: [0, 3500, 300, 250] });
  mirror.frames.mount = async (_h, _hs, st, owner) => {
    mounted.push(owner);
    const slot = mirror.frames.nextSlot(st);
    const entry = { slot, owner, child: { ref: `__c${slot}`, frame: { id: 'f-off' } }, loaderId: 'l-off', hostSlot: 0, depth: 1, documentId: `n${slot * 1e6 + 1}`, scroll: '[0,0]', fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, opaqueCount: 0, pendingSheets: [] };
    st.frames.set(owner, entry);
    st.frameSlots.set(slot, entry);
    st.deferredFrames.delete(owner);
    return { records: [{ id: entry.documentId, kind: 'document', parent: owner }], ops: [], sheetOps: [], resources: [] };
  };

  const res = await mirror.frames.rebalance(stream, 'mask', { tab_id: 'tab-1' }, false, { maxAttach: 1, visibleOnly: true });
  assert.deepEqual(mounted, [], 'off-screen tier-2 frame must not mount during visibleOnly post-click window');
  assert.equal(res.deferredOffscreen, true, 'must signal deferredOffscreen so it mounts after recentInput settles');

  // Once input settles, visibleOnly=false mounts the off-screen frame normally.
  await mirror.frames.rebalance(stream, 'mask', { tab_id: 'tab-1' }, false, { maxAttach: 1, visibleOnly: false });
  assert.deepEqual(mounted, ['n_off']);
});

test('Row 3048 (7): hide/removal packet and heavy resource/sheet delta never stack a slow tiles() capture in the same packet', async () => {
  const { mirror, stream } = makeBaseMirror();
  stream.hasOpaque = true;
  (stream.regionRecords ??= new Map()).set('n9', { parent: 'n2', kind: 'tile', foreign: false, children: new Set() });
  stream.tileKeys = 'n9';
  stream.tilesPending = true;
  stream.tilesAt = Date.now() - 1500; // > TILE_REFRESH_MS (1000 ms), so dueStill would normally fire
  stream.inputAt = 0; // recentInput has expired (e.g. OneTrust CSS fade > 1 s)

  let tileCalls = 0;
  mirror.tiles = async () => {
    tileCalls++;
    await new Promise(r => setTimeout(r, 300));
    stream.tilesPending = false;
    stream.tilesAt = Date.now();
    return [{ node_id: 'n9', x: 0, y: 0, width: 10, height: 10, data_base64: 'AA==' }];
  };

  let step = 0;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('drain') || expr.includes('waitDrain')) {
      step++;
      if (step === 1) {
        return emptyDelta({
          ops: [{ op: 'attr', id: 'n10', name: 'style', value: 'display: none;' }],
        });
      }
      return emptyDelta();
    }
    return null;
  };

  // Packet 1 (hide op): must NOT wait for tiles(), keeping tilesPending=true for the next quiet credit.
  const t0 = Date.now();
  const p1 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: 5, wait_ms: 50 }, 'scope');
  const dt1 = Date.now() - t0;
  assert.equal(tileCalls, 0, 'hide/removal packet must not block on due tiles() capture');
  assert.ok(dt1 < 200, `hide/removal packet should ship fast without tiles, took ${dt1} ms`);
  assert.equal(stream.tilesPending, true, 'tiles must remain pending for the following quiet credit');

  // Packet 2 (quiet): now captures the deferred tile promptly.
  const p2 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: p1.sequence, wait_ms: 50 }, 'scope');
  assert.equal(tileCalls, 1, 'quiet follow-up credit must capture the deferred tile');
  assert.equal(p2.tiles?.length, 1);

  // Packet 3 (non-empty DOM delta that already carried a resource): must not also stack dueStill tiles().
  stream.tilesPending = true;
  stream.tilesAt = Date.now() - 1200; // > TILE_REFRESH_MS, < 2*TILE_REFRESH_MS
  const png1x1 = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2dIAAAAASUVORK5CYII=', 'base64');
  stream.resources.set('r99', { key: 'r99', kind: 'image', url: 'https://cdn.example/a.png', slot: 0, state: 'ok', sent: false, resource: { key: 'r99', resource_id: 'id99', mime_type: 'image/png', data_base64: png1x1.toString('base64') } });
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('drain') || expr.includes('waitDrain')) {
      return emptyDelta({ ops: [{ op: 'children', id: 'n2', children: ['n70'], nodes: [{ id: 'n70', kind: 'element', tag: 'div', parent: 'n2' }] }] });
    }
    if (expr.includes('nearImages')) return { all: ['r99'], near: [['r99', 100, 100, 10000]], hidden: [] };
    if (expr.includes('loadedCount')) return 1;
    return null;
  };
  const p3 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: p2.sequence, wait_ms: 50 }, 'scope');
  assert.equal(p3.resources?.length, 1, 'packet 3 carries its resource');
  assert.equal(tileCalls, 1, 'resource-bearing DOM delta must not also stack a dueStill tiles() capture');
  assert.equal(stream.tilesPending, true);
});

test('Row 3048 (8): childDrainPending wakes long-poll promptly and rebalance advances past a missing/failed plan[0] without orphaning remaining frames', async () => {
  // P2 #1: childDrainWaitMs wakes promptly when childDrainPending is set after a hide skip and main doc goes quiet.
  const { mirror, stream } = makeBaseMirror();
  stream.frames.set('n50', { slot: 1, owner: 'n50', child: { ref: '__c1', frame: { id: 'f-c1' } }, loaderId: 'l1', hostSlot: 0, depth: 1, documentId: 'n1000001', scroll: '[0,0]', fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, opaqueCount: 0, pendingSheets: [] });
  stream.frameSlots.set(1, stream.frames.get('n50'));
  stream.childDrainPending = true;
  stream.childDrainDeferredSince = Date.now();
  stream.inputAt = 0;
  assert.equal(typeof mirror.childDrainWaitMs, 'function', 'Mirror2 must expose childDrainWaitMs');
  assert.equal(mirror.childDrainWaitMs(stream), 1, 'idle quiet stream with skipped childDrainPending must wake in 1 ms, not 500 ms');
  // During active inputBurst, wait is bounded by remaining burst / cap rather than 500 ms.
  stream.inputAt = Date.now();
  const burstWait = mirror.childDrainWaitMs(stream);
  assert.ok(burstWait >= 1 && burstWait <= 250, `burst childDrainWaitMs should be <= 250 ms, got ${burstWait}`);

  // P2 #2: rebalance with maxAttach=1 must not orphan plan[1..2] when plan[0] is missing from owners or throws in mount().
  const { mirror: m2, stream: s2 } = makeBaseMirror();
  const mounted = [];
  s2.deferredFrames.set('n_dead', { hostSlot: 0, depth: 1, parent: 'n2' });
  s2.deferredFrames.set('n_good1', { hostSlot: 0, depth: 1, parent: 'n2' });
  s2.deferredFrames.set('n_good2', { hostSlot: 0, depth: 1, parent: 'n2' });
  s2.regionRecords = new Map([
    ['n2', { parent: null, kind: 'element', foreign: false, children: new Set(['n_dead', 'n_good1', 'n_good2']) }],
    ['n_dead', { parent: 'n2', kind: 'frame', foreign: false, children: new Set() }],
    ['n_good1', { parent: 'n2', kind: 'frame', foreign: false, children: new Set() }],
    ['n_good2', { parent: 'n2', kind: 'frame', foreign: false, children: new Set() }],
  ]);
  // n_dead has largest visible area -> sorted first (plan[0]), but missing from owners!
  m2.frames.measureRects = async () => ({
    n_dead: [0, 0, 800, 600],
    n_good1: [0, 0, 400, 300],
    n_good2: [0, 0, 200, 200],
  });
  m2.frames.owners = async () => new Map([
    ['n_good1', { id: 'f-g1', oopif: true }],
    ['n_good2', { id: 'f-g2', oopif: true }],
  ]);
  m2.frames.mount = async (_h, _hs, st, owner) => {
    mounted.push(owner);
    const slot = m2.frames.nextSlot(st);
    const entry = { slot, owner, child: { ref: `__c${slot}`, frame: { id: `f-${owner}` } }, loaderId: `l-${owner}`, hostSlot: 0, depth: 1, documentId: `n${slot * 1e6 + 1}`, scroll: '[0,0]', fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, opaqueCount: 0, pendingSheets: [] };
    st.frames.set(owner, entry);
    st.frameSlots.set(slot, entry);
    st.deferredFrames.delete(owner);
    return { records: [{ id: entry.documentId, kind: 'document', parent: owner }], ops: [], sheetOps: [], resources: [] };
  };

  const r1 = await m2.frames.rebalance(s2, 'mask', { tab_id: 'tab-1' }, false, { maxAttach: 1 });
  assert.deepEqual(mounted, ['n_good1'], 'must advance past missing plan[0] and mount plan[1]');
  assert.equal(r1.morePending, true, 'must keep morePending=true for remaining plan[2]');
  assert.equal(s2.deferredFrames.has('n_dead'), false, 'missing plan[0] must be pruned');
  const r2 = await m2.frames.rebalance(s2, 'mask', { tab_id: 'tab-1' }, false, { maxAttach: 1 });
  assert.deepEqual(mounted, ['n_good1', 'n_good2'], 'follow-up rebalance must mount remaining plan[2]');
  assert.equal(r2.morePending, false);
});

test('Row 3048 (10): steady scroll_to syncs and continuous scroll restyles must not starve image materialization', async () => {
  // Part A: scrollInputAt (from scroll_to sync) must NOT abort materialize(), unlike discrete inputAt.
  const { mirror, stream, world } = makeBaseMirror();
  const png = Buffer.from([
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0x60, 0x60, 0x60,
    0x00, 0x00, 0x00, 0x05, 0x00, 0x01, 0xa5, 0xf6, 0x45, 0x40, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
  ]);
  stream.resources.set('r1', { key: 'r1', kind: 'image', url: 'https://cdn.example/photo1.png', state: 'new', tries: 0, sent: false, slot: 0 });
  stream.resources.set('r2', { key: 'r2', kind: 'image', url: 'https://cdn.example/photo2.png', state: 'new', tries: 0, sent: false, slot: 0 });
  stream.scrollInputAt = Date.now() - 50;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.nearImages(')) {
      // Simulate another scroll_to arriving during nearImages() evaluation (e.g. steady 70 ms wheel ticks).
      stream.scrollInputAt = Date.now() + 5;
      return { near: [['r1', 300, 200, 60000], ['r2', 300, 200, 60000]], all: ['r1', 'r2'] };
    }
    return 0;
  };
  mirror.resourceBody = async () => png;
  const out = await mirror.materialize(world, stream, null, 1, false, true);
  assert.equal(out.length, 2, `steady scroll_to must not abort materialize(); expected 2 images, got ${out.length}`);

  // Part B: continuous attr/restyle mutations (fastMainDom) during scrolling must not starve materialize past 250 ms.
  const { mirror: m2, stream: s2 } = makeBaseMirror();
  s2.resources.set('r9', { key: 'r9', kind: 'image', url: 'https://cdn.example/card.png', state: 'new', tries: 0, sent: false, slot: 0 });
  let matCalls = 0;
  m2.materialize = async () => { matCalls++; return []; };
  m2.refreshFonts = async () => {};
  m2.tiles = async () => [];
  m2.resolveSheets = async () => ({ ops: [], pending: false });
  m2.frames.drain = async () => ({ ops: [], sheetOps: [], resources: [], changed: [], opaqueGrew: false });
  let tick = 0;
  m2.evaluate = async (_w, expr) => {
    if (expr.includes('drain') || expr.includes('waitDrain')) {
      tick++;
      return { copy: 1, ops: [{ op: 'attr', id: 'n5', name: 'class', value: `sticky-${tick}` }], sheets: [], resources: [], changed: [], scroll: [0, tick * 80], snapshot_complete: true, snapshot_viewport_complete: true, loaded: tick };
    }
    return {};
  };
  // First restyle packet delivers immediately without materialize.
  const p1 = await m2.next(s2, { subscription_id: s2.id, generation: 1, after_sequence: 5, wait_ms: 50 }, 'scope');
  assert.equal(matCalls, 0, 'first restyle packet must still skip materialize for immediate delivery');
  // Simulate > 250 ms elapsed of continuous restyle packets -> must not starve materialize.
  s2.fastMainDomSkipSince = Date.now() - 300;
  await m2.next(s2, { subscription_id: s2.id, generation: 1, after_sequence: p1.sequence, wait_ms: 50 }, 'scope');
  assert.equal(matCalls, 1, 'continuous restyles past 250 ms cap must let materialize run');
});

test('Row 3048 (11): 1x1 deferred foreign iframe that grows without scrolling re-arms rebalance and mounts through next()', async () => {
  const { mirror, stream } = makeBaseMirror();
  stream.regionRecords = new Map([
    ['n2', { parent: null, kind: 'element', foreign: false, children: new Set() }],
  ]);
  let rect = [10, 10, 1, 1];
  const mounted = [];
  mirror.frames.measureRects = async () => ({ n91: rect });
  mirror.frames.owners = async () => new Map([['n91', { id: 'f-91', oopif: true }]]);
  mirror.frames.mount = async (_h, _hs, st, owner) => {
    mounted.push(owner);
    const slot = mirror.frames.nextSlot(st);
    const entry = {
      slot, owner, child: { ref: `__c${slot}`, frame: { id: `f-${owner}` } }, loaderId: `l-${owner}`,
      hostSlot: 0, depth: 1, documentId: `n${slot * 1e6 + 1}`, scroll: '[0,0]', fragment: null,
      focus: { focused: null, focus_visible: false, selection: null }, playing: false, opaqueCount: 0, pendingSheets: [],
    };
    st.frames.set(owner, entry);
    st.frameSlots.set(slot, entry);
    st.deferredFrames.delete(owner);
    return {
      records: [{ id: entry.documentId, kind: 'document', parent: owner }],
      ops: [{ op: 'children', id: owner, children: [entry.documentId], nodes: [{ id: entry.documentId, kind: 'document', parent: owner }] }],
      sheetOps: [],
      resources: [],
    };
  };
  mirror.frames.drain = async () => ({ ops: [], sheetOps: [], resources: [], changed: [], opaqueGrew: false });
  mirror.materialize = async () => [];
  mirror.refreshFonts = async () => {};
  mirror.tiles = async () => [];
  mirror.resolveSheets = async () => ({ ops: [], pending: false });

  let step = 0;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('drain') || expr.includes('waitDrain')) {
      step++;
      if (step === 1) {
        return {
          copy: 1, scroll: [0, 0], snapshot_complete: true, snapshot_viewport_complete: true, loaded: 1,
          sheets: [], resources: [], changed: [],
          ops: [{
            op: 'children', id: 'n2', children: ['n91'],
            nodes: [{ id: 'n91', kind: 'frame', tag: 'iframe', parent: 'n2', foreign: true, attrs: { width: '1', height: '1' }, size: [1, 1] }],
          }],
        };
      }
      if (step === 3) {
        // Iframe expands to a visible 400x300 widget with NO scroll change ([0, 0]).
        rect = [10, 10, 400, 300];
        return {
          copy: 1, scroll: [0, 0], snapshot_complete: true, snapshot_viewport_complete: true, loaded: 1,
          sheets: [], resources: [], changed: [],
          ops: [{ op: 'attr', id: 'n91', name: 'style', value: 'width:400px;height:300px' }, { op: 'size', id: 'n91', size: [400, 300] }],
        };
      }
      return { copy: 1, scroll: [0, 0], snapshot_complete: true, snapshot_viewport_complete: true, loaded: 1, sheets: [], resources: [], changed: [], ops: [] };
    }
    return null;
  };

  // Packet 1: 1x1 foreign iframe inserted -> deferred, not mounted synchronously.
  const pkt1 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: 5, wait_ms: 50 }, 'scope');
  assert.equal(mounted.length, 0);
  assert.equal(stream.deferredFrames.has('n91'), true);

  // Packet 2: follow-up quiet credit -> rebalance filters out 1x1 owner, clears scrollRebalancePending, leaves n91 deferred.
  const pkt2 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: pkt1.sequence, wait_ms: 50 }, 'scope');
  assert.equal(mounted.length, 0);
  assert.equal(stream.deferredFrames.has('n91'), true, 'tiny owner must stay tracked in deferredFrames');
  assert.equal(stream.scrollRebalancePending, false, 'idle queue clears while owner remains 1x1');

  // Packet 3: layout/size expansion WITHOUT scrolling must re-arm scrollRebalancePending.
  const pkt3 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: pkt2.sequence, wait_ms: 50 }, 'scope');
  assert.equal(stream.scrollRebalancePending, true, 'layout growth on deferred owner must re-arm scrollRebalancePending');

  // Packet 4: next credit with unchanged scroll [0, 0] must mount the now-visible 400x300 iframe.
  const pkt4 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: pkt3.sequence, wait_ms: 50 }, 'scope');
  assert.deepEqual(mounted, ['n91'], 'expanded iframe must mount through next() without any scroll');
  assert.equal(stream.frames.has('n91'), true);
  assert.equal(stream.deferredFrames.has('n91'), false);
  assert.ok(pkt4.ops.some(op => op.op === 'children' && op.id === 'n91'), 'follow-up packet must hydrate n91 child document');
});
