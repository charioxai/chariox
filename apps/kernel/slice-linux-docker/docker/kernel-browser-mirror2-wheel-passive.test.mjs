// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { Mirror2 } from './kernel-browser-mirror2.mjs';
import { MirrorService } from './kernel-browser-mirror.mjs';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';

function makeHarness({ globalListeners = [], docListeners = [], resolveMap = new Map() } = {}) {
  let evalHandler = null;
  let seq = 0;
  const tab = { tab_id: 't1', target_id: 'T1', document_id: 'D1', url: 'https://example.test/' };
  const connection = {
    isOpen: () => true,
    async send(method, params) {
      if (method === 'Runtime.evaluate') {
        if (params.expression === 'globalThis') return { result: { objectId: 'obj:global' } };
        if (params.expression === 'document') return { result: { objectId: 'obj:doc' } };
        if (evalHandler) return { result: { value: await evalHandler(params.expression) } };
        return { result: { value: null } };
      }
      if (method === 'DOMDebugger.getEventListeners') {
        if (params.objectId === 'obj:global') return { listeners: globalListeners };
        if (params.objectId === 'obj:doc') return { listeners: docListeners };
        return { listeners: [] };
      }
      if (method === 'DOM.resolveNode') {
        const nodeId = resolveMap.get(params.backendNodeId);
        return nodeId ? { object: { objectId: `obj:node:${nodeId}` } } : { object: {} };
      }
      if (method === 'Runtime.callFunctionOn') {
        const id = params.objectId?.replace('obj:node:', '') ?? null;
        return { result: { value: id } };
      }
      if (method === 'Runtime.releaseObjectGroup') return {};
      return {};
    },
  };
  const world = { connection, sessionId: 'S1', contextId: 1, frame: { id: 'F1', loaderId: 'D1', url: tab.url }, ref: 'm' };
  const service = new MirrorService({
    generation: 1,
    protection: { targets: [], values: [] },
    scales: new Map([['t1', 1]]),
    pageSize: () => ({ width: 1280, height: 800 }),
    browser: {
      connection,
      documentIdsByTarget: new Map([['T1', 'D1']]),
      whenDocumentMoves: () => ({ promise: new Promise(() => {}), cancel() {} }),
    },
    tabs: new Map([['t1', tab]]),
    displays: new Map(),
  });
  const mirror = service.v2;
  const stream = {
    id: 'sub1',
    wire: 2,
    tab_id: 't1',
    document_id: 'D1',
    policy: { targets: [], values: [] },
    world,
    issued: 0,
    acked: 0,
    resetAt: 0,
    fallback: null,
    resources: new Map(),
    attrSequence: new Map(),
    clickSequence: new Map(),
    introduced: new Map(),
    identity: new Map(),
    ownScrolls: new Map(),
    ownRootTarget: null,
    reconciledScrolls: new Map(),
    frames: new Map(),
    frameSlots: new Map(),
    deferredFrames: new Map(),
    frameSlot: 0,
    tileKeys: '',
    tilesAt: 0,
    inputAt: 0,
    scrollInputAt: 0,
    wheelAt: 0,
    pageWheel: false,
    wheelNodes: new Set(),
    sentWheelNodes: new Map(),
    wheelEligible: new Set(['n1', 'n2', 'n5', 'n6']),
    rootDocId: 'n0',
    rootHtmlId: 'n1',
    hurry: 0,
    chain: Promise.resolve(),
    header: {
      snapshot_complete: 'true',
      font_failures: '[]',
      scroll: '[0,0]',
      focused: 'null',
      focus_visible: 'false',
      selection: 'null',
      fragment: 'null',
      page_wheel: 'false',
      media_playing: 'false',
    },
  };
  mirror.service.streams.set('sub1', stream);
  return {
    mirror,
    stream,
    world,
    tab,
    setEval(fn) { evalHandler = fn; },
    nextSeq: () => ++seq,
  };
}

test('non-canceling subtree wheel listener demotes chariox-wheel after 2 un-prevented ticks and re-arms on click', async () => {
  const { mirror, stream, world } = makeHarness({
    docListeners: [{ type: 'wheel', passive: false, backendNodeId: 100 }],
    resolveMap: new Map([[100, 'n5']]),
  });

  await mirror.askWheel(stream, world);
  assert.equal(stream.pageWheel, false);
  assert.deepEqual([...stream.wheelNodes], ['n5']);

  // First packet applies chariox-wheel="1" on n5.
  const firstOps = mirror.applyWheelAttrs(stream, false, null, []);
  assert.deepEqual(firstOps, [{ op: 'attr', id: 'n5', name: 'chariox-wheel', value: '1' }]);

  // Tick 1 (un-prevented): still keeps chariox-wheel="1" until 2 consecutive un-prevented ticks.
  mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: false, ids: ['n9', 'n5', 'n2'] }] });
  assert.equal(mirror.wheelNodeOpsDue(stream), false);

  // Tick 2 (un-prevented): demotes n5 into observe mode (`chariox-wheel="2"`) so local 60fps scroll takes over
  // while the viewer still delivers real wheel steps to Chrome.
  mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: false, ids: ['n9', 'n5', 'n2'] }] });
  assert.equal(mirror.wheelNodeOpsDue(stream), true, 'demoting a non-canceling wheel target must emit observe mode attr');
  const observeOps = mirror.applyWheelAttrs(stream, false, null, []);
  assert.deepEqual(observeOps, [{ op: 'attr', id: 'n5', name: 'chariox-wheel', value: '2' }]);

  // Background re-poll finding the same non-passive listener must keep n5 in observe mode.
  stream.wheelAt = 0;
  await mirror.askWheel(stream, world);
  assert.equal(mirror.wheelNodeOpsDue(stream), false, 're-polling the same listener must not re-enable demoted target');

  // Discrete click (e.g. opening a nav dropdown) re-arms n5 back to sync mode ('1').
  mirror.rearmWheelProbe(stream);
  assert.equal(mirror.wheelNodeOpsDue(stream), true, 'click/key must re-arm demoted wheel observer');
  const rearmOps = mirror.applyWheelAttrs(stream, false, null, []);
  assert.deepEqual(rearmOps, [{ op: 'attr', id: 'n5', name: 'chariox-wheel', value: '1' }]);
});

test('canceling nested descendant wheel listener stays active while non-canceling ancestor demotes', async () => {
  const { mirror, stream, world } = makeHarness({
    docListeners: [
      { type: 'wheel', passive: false, backendNodeId: 100 }, // #main (n5)
      { type: 'wheel', passive: false, backendNodeId: 101 }, // #map (n6)
    ],
    resolveMap: new Map([[100, 'n5'], [101, 'n6']]),
  });

  await mirror.askWheel(stream, world);
  mirror.applyWheelAttrs(stream, false, null, []);
  assert.deepEqual([...stream.sentWheelNodes.entries()].sort(), [['n5', '1'], ['n6', '1']]);

  // Wheel over #map (innermost n6, ancestor n5) is prevented -> marks n6 active, leaves n5 unconfirmed.
  mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: true, ids: ['n6', 'n5', 'n2'] }] });

  // Later wheel over #main outside #map (only n5 in path) is un-prevented twice -> demotes n5 to observe ('2') only.
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [
      { prevented: false, ids: ['n9', 'n5', 'n2'] },
      { prevented: false, ids: ['n9', 'n5', 'n2'] },
    ],
  });
  const delta = mirror.applyWheelAttrs(stream, false, null, []);
  assert.deepEqual(delta, [{ op: 'attr', id: 'n5', name: 'chariox-wheel', value: '2' }]);
  assert.equal(stream.sentWheelNodes.get('n6'), '1', 'canceling #map target must remain active');
  assert.equal(stream.sentWheelNodes.get('n5'), '2', 'non-canceling ancestor demotes to observe mode');

  // Even if #map later sees un-prevented events, a confirmed canceling target is not demoted.
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [
      { prevented: false, ids: ['n6', 'n5', 'n2'] },
      { prevented: false, ids: ['n6', 'n5', 'n2'] },
    ],
  });
  assert.equal(mirror.wheelNodeOpsDue(stream), false, 'confirmed active target must never demote');
});

test('page-level wheel listener demotes page_wheel after subtree scan when un-prevented and stays active when prevented', async () => {
  const { mirror, stream, world } = makeHarness({
    globalListeners: [{ type: 'wheel', passive: false }],
  });

  await mirror.askWheel(stream, world);
  assert.equal(mirror.effectivePageWheel(stream), true);

  // Two un-prevented ticks trigger subtree discovery before demoting page_wheel to false.
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [
      { prevented: false, ids: ['n2'] },
      { prevented: false, ids: ['n2'] },
    ],
  });
  await stream.wheelPending;
  assert.equal(mirror.effectivePageWheel(stream), false);

  // Re-arm restores page_wheel, and a prevented tick pins it active.
  mirror.rearmWheelProbe(stream);
  assert.equal(mirror.effectivePageWheel(stream), true);
  mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: true, ids: ['n2'] }] });
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [
      { prevented: false, ids: ['n2'] },
      { prevented: false, ids: ['n2'] },
    ],
  });
  assert.equal(mirror.effectivePageWheel(stream), true, 'confirmed page-level wheel hijacker must stay active');
});

test('demoting a non-canceling page wheel observer discovers and preserves canceling subtree wheel targets', async () => {
  const { mirror, stream, world } = makeHarness({
    globalListeners: [{ type: 'wheel', passive: false }],
    docListeners: [{ type: 'wheel', passive: false, backendNodeId: 200 }], // #editor (n6)
    resolveMap: new Map([[200, 'n6']]),
  });

  // Initial scan short-circuits on window listener (page: true, nodes empty).
  await mirror.askWheel(stream, world);
  assert.equal(mirror.effectivePageWheel(stream), true);
  assert.deepEqual([...stream.wheelNodes], []);

  // Two un-prevented ticks outside #editor trigger subtree discovery before demoting page_wheel.
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [
      { prevented: false, ids: ['n2'] },
      { prevented: false, ids: ['n2'] },
    ],
  });
  assert.equal(mirror.effectivePageWheel(stream), true, 'must keep page_wheel until subtree scan completes');
  await stream.wheelPending;

  // Once subtree scan completes: page_wheel turns off, root html gets chariox-wheel="2" (observe mode),
  // and #editor (n6) keeps chariox-wheel="1" (synchronous forwarding).
  assert.equal(mirror.effectivePageWheel(stream), false);
  assert.equal(mirror.wheelNodeOpsDue(stream), true);
  const delta = mirror.applyWheelAttrs(stream, false, null, []);
  assert.deepEqual(delta, [
    { op: 'attr', id: 'n1', name: 'chariox-wheel', value: '2' },
    { op: 'attr', id: 'n6', name: 'chariox-wheel', value: '1' },
  ]);

  // Periodic re-poll while page is demoted must continue preserving #editor (n6).
  stream.wheelAt = 0;
  await mirror.askWheel(stream, world);
  assert.equal(mirror.effectivePageWheel(stream), false);
  assert.deepEqual([...mirror.effectiveWheelNodes(stream)], ['n6']);
  assert.equal(mirror.wheelNodeOpsDue(stream), false);

  // Moving into #editor and preventing wheel pins n6 active.
  mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: true, ids: ['n6', 'n2'] }] });
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [
      { prevented: false, ids: ['n6', 'n2'] },
      { prevented: false, ids: ['n6', 'n2'] },
    ],
  });
  assert.deepEqual([...mirror.effectiveWheelNodes(stream)], ['n6'], 'canceling subtree editor must stay active');
});

test('observer reads wheel defaultPrevented after native dispatch macrotask even with intervening microtask checkpoint, and ignores ctrlKey', async () => {
  const listeners = new Map();
  const addListener = (bucket, type, fn, opts) => {
    const capture = typeof opts === 'boolean' ? opts : Boolean(opts?.capture);
    const key = `${bucket}:${type}:${capture ? 'cap' : 'bub'}`;
    if (!listeners.has(key)) listeners.set(key, []);
    listeners.get(key).push(fn);
  };
  const el = (tag, parent = null) => {
    const node = {
      nodeType: 1,
      namespaceURI: 'http://www.w3.org/1999/xhtml',
      localName: tag,
      tagName: tag.toUpperCase(),
      attributes: [],
      childNodes: [],
      parentNode: parent,
      parentElement: parent?.nodeType === 1 ? parent : null,
      isConnected: true,
      baseURI: 'https://example.test/',
      getAttribute: () => null,
      hasAttribute: () => false,
      matches: () => false,
      getBoundingClientRect: () => ({ x: 0, y: 0, left: 0, top: 0, width: 100, height: 100, right: 100, bottom: 100 }),
      getClientRects: () => [{ left: 0, top: 0, width: 100, height: 100 }],
      addEventListener() {},
      removeEventListener() {},
    };
    if (parent) parent.childNodes.push(node);
    return node;
  };
  const doc = {
    nodeType: 9,
    documentElement: null,
    body: null,
    head: null,
    title: 'wheel test',
    readyState: 'complete',
    compatMode: 'CSS1Compat',
    baseURI: 'https://example.test/',
    location: { href: 'https://example.test/', hash: '' },
    childNodes: [],
    styleSheets: [],
    adoptedStyleSheets: [],
    fonts: { size: 0, addEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null,
    hasFocus: () => true,
    getSelection: () => null,
    getElementsByTagName: () => [],
    querySelectorAll: () => [],
    addEventListener(type, fn, opts) { addListener('doc', type, fn, opts); },
    removeEventListener() {},
    getRootNode() { return doc; },
  };
  const html = el('html', doc);
  const body = el('body', html);
  const main = el('div', body);
  doc.documentElement = html;
  doc.body = body;
  doc.activeElement = body;
  doc.getElementsByTagName = () => [html, body, main];
  const win = {
    document: doc,
    innerWidth: 1280,
    innerHeight: 800,
    scrollX: 0,
    scrollY: 0,
    devicePixelRatio: 1,
    location: doc.location,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', overflowX: 'visible', overflowY: 'visible', position: 'static', transform: 'none', filter: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', backdropFilter: 'none', perspective: 'none', willChange: 'auto', contain: 'none', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener(type, fn, opts) { addListener('win', type, fn, opts); },
    removeEventListener() {},
    visualViewport: { addEventListener() {}, removeEventListener() {} },
    MutationObserver: class { observe() {} disconnect() {} takeRecords() { return []; } },
    PerformanceObserver: class { observe() {} disconnect() {} },
    AbortController,
    URL,
    setTimeout,
    clearTimeout,
    queueMicrotask,
    Node: { ELEMENT_NODE: 1, TEXT_NODE: 3, DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11 },
  };
  win.top = win;
  win.window = win;
  win.globalThis = win;
  doc.defaultView = win;
  for (const n of [html, body, main]) {
    n.ownerDocument = doc;
    n.getRootNode = () => doc;
  }

  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  obs.snapshot([]);
  const mainId = obs.idOfNode.call(main);
  assert.ok(mainId, 'main element must have a mirrored id');

  const dispatchWheelWithInterveningMicrotask = async ({ preventInBubble = false, ctrlKey = false } = {}) => {
    const ev = {
      type: 'wheel',
      ctrlKey,
      defaultPrevented: false,
      preventDefault() { this.defaultPrevented = true; },
      composedPath: () => [main, body, html, doc, win],
    };
    for (const fn of listeners.get('win:wheel:cap') ?? []) fn(ev);
    // Simulate Chromium native event dispatch running a microtask checkpoint right after the capture listener returns,
    // BEFORE target/bubble listeners execute.
    await Promise.resolve();
    if (preventInBubble) ev.preventDefault();
    for (const fn of listeners.get('win:wheel:bub') ?? []) fn(ev);
  };

  // Default observeWheel=false: wheel events are ignored with zero outcomes/wakes until kernel enables observation.
  await dispatchWheelWithInterveningMicrotask({ preventInBubble: true });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(obs.drain().wheel_outcomes, undefined, 'observer must ignore wheel events when setWheelObserve is false');

  obs.setWheelObserve(true);
  await dispatchWheelWithInterveningMicrotask({ preventInBubble: false });
  await dispatchWheelWithInterveningMicrotask({ preventInBubble: true });
  await dispatchWheelWithInterveningMicrotask({ preventInBubble: false, ctrlKey: true }); // ignored
  await new Promise((r) => setTimeout(r, 10));

  const drained = obs.drain();
  assert.ok(Array.isArray(drained.wheel_outcomes), 'observer drain must report wheel_outcomes');
  assert.equal(drained.wheel_outcomes.length, 2, 'ctrlKey wheel event must be ignored');
  assert.equal(drained.wheel_outcomes[0].prevented, false);
  assert.ok(drained.wheel_outcomes[0].ids.includes(mainId));
  assert.equal(drained.wheel_outcomes[1].prevented, true, 'bubble preventDefault after microtask checkpoint must still be observed');
  assert.ok(drained.wheel_outcomes[1].ids.includes(mainId));

  // Turning observation back off silences wheel collection again.
  obs.setWheelObserve(false);
  await dispatchWheelWithInterveningMicrotask({ preventInBubble: true });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(obs.drain().wheel_outcomes, undefined, 'turning setWheelObserve off must silence wheel outcomes');
  obs.dispose();
});

test('demoted page listener emits chariox-wheel="2" on root html, re-promotes on first preventDefault, and keeps scroll_to pure for scrollbar drags', async () => {
  const wheels = [];
  const scrollTos = [];
  let pageY = 0;

  const { mirror, stream, world, tab } = makeHarness({
    globalListeners: [{ type: 'wheel', passive: false }],
    docListeners: [{ type: 'wheel', passive: false, backendNodeId: 200 }],
    resolveMap: new Map([[200, 'n6']]),
  });
  mirror.service.streams.set('sub1', stream);
  stream.scope = 'owner';
  stream.generation = 1;
  stream.policy = mirror.host.protection;
  mirror.world = async () => world;
  stream.resetAt = 1;
  stream.issued = 2;

  const origSend = world.connection.send;
  world.connection.send = async (method, params, ...rest) => {
    if (method === 'Input.dispatchMouseEvent' && params.type === 'mouseWheel') {
      wheels.push(params);
      return {};
    }
    return origSend(method, params, ...rest);
  };
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.scrollTo(')) {
      const m = /\.scrollTo\((.*)\)$/.exec(expr);
      const req = JSON.parse(m[1]);
      scrollTos.push(req);
      pageY = req.y;
      return [req.x, req.y];
    }
    return null;
  };

  // Reset records root html id (n1) and subtree editor (n6).
  mirror.applyWheelAttrs(stream, true, [
    { id: 'n1', parent: 'n0', kind: 'element', tag: 'html', attrs: {} },
    { id: 'n2', parent: 'n1', kind: 'element', tag: 'body', attrs: {} },
    { id: 'n6', parent: 'n2', kind: 'element', tag: 'div', attrs: {} },
  ], [], 'n0');
  assert.equal(stream.rootHtmlId, 'n1');

  await mirror.askWheel(stream, world);
  assert.equal(mirror.effectivePageWheel(stream), true);

  // Two un-prevented wheel turns demote page_wheel -> false, put chariox-wheel="2" on <html>,
  // and preserve chariox-wheel="1" on embedded canceling subtree n6.
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [{ prevented: false, ids: ['n2'] }, { prevented: false, ids: ['n2'] }],
  });
  await stream.wheelPending;
  assert.equal(mirror.effectivePageWheel(stream), false);
  const demoteOps = mirror.applyWheelAttrs(stream, false, null, []);
  assert.deepEqual(demoteOps, [
    { op: 'attr', id: 'n1', name: 'chariox-wheel', value: '2' },
    { op: 'attr', id: 'n6', name: 'chariox-wheel', value: '1' },
  ]);

  // First prevented wheel outcome (e.g. mid-page section or timer-armed listener) immediately re-promotes page_wheel,
  // clears root chariox-wheel="2", and clears ownScrolls so Chrome's true prevented scroll reconciles.
  stream.ownScrolls.set(null, '[0,720]');
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [{ prevented: true, ids: ['n2'] }],
  });
  assert.equal(mirror.effectivePageWheel(stream), true, 'first prevented turn must re-promote page_wheel immediately');
  assert.equal(stream.ownScrolls.has(null), false, 'ownScrolls must clear on re-promotion');
  const promoteOps = mirror.applyWheelAttrs(stream, false, null, []);
  assert.deepEqual(promoteOps, [
    { op: 'attr', id: 'n1', name: 'chariox-wheel', value: null },
    { op: 'attr', id: 'n6', name: 'chariox-wheel', value: null },
  ]);

  // Non-wheel scroll_to (scrollbar drag / anchor correction) NEVER dispatches synthetic mouseWheel and ALWAYS scrolls Chrome.
  const dragRes = await mirror.resolveInput(stream, tab, {
    subscription_id: 'sub1',
    generation: 1,
    sequence: 2,
    document_id: 'D1',
    action: { kind: 'scroll_to', node_id: null, x: 0, y: 1400 },
  }, 'owner');
  await dragRes.perform();
  assert.equal(wheels.length, 0, 'scroll_to must never synthesize mouseWheel events');
  assert.equal(scrollTos.length, 1);
  assert.equal(pageY, 1400, 'scrollbar drag scroll_to must always move page even after conditional wheel listener activates');
});

test('demoted subtree list listener transitions chariox-wheel 1 -> 2 -> 1 and clears ownScrolls on trap preventDefault', async () => {
  const { mirror, stream, world } = makeHarness({
    docListeners: [{ type: 'wheel', passive: false, backendNodeId: 100 }], // #list -> n5
    resolveMap: new Map([[100, 'n5']]),
  });

  await mirror.askWheel(stream, world);
  assert.deepEqual(mirror.applyWheelAttrs(stream, false, null, []), [
    { op: 'attr', id: 'n5', name: 'chariox-wheel', value: '1' },
  ]);

  // Two un-prevented wheel turns while #list scrolls internally demote n5 to observe mode ('2').
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [{ prevented: false, ids: ['n5', 'n2'] }, { prevented: false, ids: ['n5', 'n2'] }],
  });
  assert.deepEqual(mirror.applyWheelAttrs(stream, false, null, []), [
    { op: 'attr', id: 'n5', name: 'chariox-wheel', value: '2' },
  ]);

  // When #list hits its end and prevents the wheel, n5 immediately re-promotes back to '1' and clears ownScrolls.
  stream.ownScrolls.set('n5', '[0,480]');
  stream.ownScrolls.set(null, '[0,120]');
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [{ prevented: true, ids: ['n5', 'n2'] }],
  });
  assert.equal(stream.ownScrolls.has('n5'), false);
  assert.equal(stream.ownScrolls.has(null), false);
  assert.deepEqual(mirror.applyWheelAttrs(stream, false, null, []), [
    { op: 'attr', id: 'n5', name: 'chariox-wheel', value: '1' },
  ]);
});

test('discrete input on one stream re-arms and wakes peer streams attached to the same tab', async () => {
  const wakes = [];
  const { mirror, stream, world } = makeHarness({
    globalListeners: [{ type: 'wheel', passive: false }],
  });
  const world2 = { ...world, ref: 'm2' };
  const stream2 = {
    ...stream,
    id: 'sub2',
    world: world2,
    wheelNodes: new Set(),
    sentWheelNodes: new Map(),
    wheelEligible: new Set(['n1', 'n2']),
    wheelProbe: null,
    wheelObserveSent: false,
    ownScrolls: new Map(),
    reconciledScrolls: new Map(),
  };
  mirror.service.streams.set('sub2', stream2);
  world.connection.send = (orig => async (method, params) => {
    if (method === 'Runtime.evaluate' && typeof params?.expression === 'string' && params.expression.endsWith('.wake()')) {
      wakes.push(params.expression);
      return { result: { value: null } };
    }
    return orig(method, params);
  })(world.connection.send.bind(world.connection));

  await mirror.askWheel(stream, world);
  await mirror.askWheel(stream2, world2);
  mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: false, ids: ['n2'] }, { prevented: false, ids: ['n2'] }] });
  mirror.register(stream2, { resources: [], ops: [], wheel_outcomes: [{ prevented: false, ids: ['n2'] }, { prevented: false, ids: ['n2'] }] });
  await Promise.all([stream.wheelPending, stream2.wheelPending]);
  assert.equal(mirror.effectivePageWheel(stream), false);
  assert.equal(mirror.effectivePageWheel(stream2), false);

  wakes.length = 0;
  mirror.rearmTabWheelProbes(stream.tab_id);
  assert.equal(mirror.effectivePageWheel(stream), true, 'acting stream re-arms');
  assert.equal(mirror.effectivePageWheel(stream2), true, 'peer stream on same tab re-arms too');
  assert.ok(wakes.includes('m.wake()') && wakes.includes('m2.wake()'), `both streams must wake (got ${JSON.stringify(wakes)})`);
});

test('wheel observer flag turns on only while unproven/demoted listeners exist and turns off once proven active', async () => {
  const toggles = [];
  const { mirror, stream, world, setEval } = makeHarness({
    globalListeners: [{ type: 'wheel', passive: false }],
  });
  setEval(expr => {
    const m = /^m\.setWheelObserve\((true|false)\)$/.exec(expr);
    if (m) toggles.push(m[1] === 'true');
    return null;
  });

  // Unproven page listener enables observer wheel tracking.
  await mirror.askWheel(stream, world);
  assert.deepEqual(toggles, [true], 'unproven page wheel listener must enable observer wheel tracking');

  // Once a prevented wheel proves the page hijacks the wheel (e.g. Lenis), observer tracking turns OFF.
  mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: true, ids: ['n2'] }] });
  assert.deepEqual(toggles, [true, false], 'proven active hijacker must disable observer wheel tracking to eliminate per-wheel overhead');

  // Re-arming after a discrete click keeps observer off when pagePrevented was already proven true,
  // whereas a page with zero wheel listeners never enables observation at all.
  const noListenerToggles = [];
  const empty = makeHarness({ globalListeners: [], docListeners: [] });
  empty.setEval(expr => {
    const m = /^m\.setWheelObserve\((true|false)\)$/.exec(expr);
    if (m) noListenerToggles.push(m[1] === 'true');
    return null;
  });
  await empty.mirror.askWheel(empty.stream, empty.world);
  assert.deepEqual(noListenerToggles, [], 'pages with zero wheel listeners must never enable wheel observation');
});

test('prevented wheel over a demoted inner target also re-arms a demoted window listener without affecting active inner isolation', async () => {
  const { mirror, stream, world } = makeHarness({
    globalListeners: [{ type: 'wheel', passive: false }],
    docListeners: [{ type: 'wheel', passive: false, backendNodeId: 100 }], // n5
    resolveMap: new Map([[100, 'n5']]),
  });
  await mirror.askWheel(stream, world);
  // Demote window listener (runs subtree discovery finding n5).
  mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: false, ids: ['n2'] }, { prevented: false, ids: ['n2'] }] });
  await stream.wheelPending;
  // Also demote n5.
  mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: false, ids: ['n5', 'n2'] }, { prevented: false, ids: ['n5', 'n2'] }] });
  assert.equal(mirror.effectivePageWheel(stream), false);
  assert.equal(mirror.desiredWheelAttrs(stream).get('n5'), '2');

  // A prevented wheel over demoted n5 re-promotes n5 AND re-arms window probing.
  mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: true, ids: ['n5', 'n2'] }] });
  assert.equal(mirror.effectivePageWheel(stream), true, 'demoted window listener must re-arm when a demoted inner target sees preventDefault');
});
