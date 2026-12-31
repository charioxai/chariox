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
    sentWheelNodes: new Set(),
    wheelEligible: new Set(['n1', 'n2', 'n5', 'n6']),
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

  // Tick 2 (un-prevented): demotes n5 out of effective wheel targets so local 60fps scroll takes over.
  mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: false, ids: ['n9', 'n5', 'n2'] }] });
  assert.equal(mirror.wheelNodeOpsDue(stream), true, 'demoting a non-canceling wheel target must emit attr removal');
  const clearOps = mirror.applyWheelAttrs(stream, false, null, []);
  assert.deepEqual(clearOps, [{ op: 'attr', id: 'n5', name: 'chariox-wheel', value: null }]);

  // Background re-poll finding the same non-passive listener must keep n5 demoted.
  stream.wheelAt = 0;
  await mirror.askWheel(stream, world);
  assert.equal(mirror.wheelNodeOpsDue(stream), false, 're-polling the same listener must not re-enable demoted target');

  // Discrete click (e.g. opening a nav dropdown) re-arms n5 so the next wheel tick runs the dropdown-close observer.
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
  assert.deepEqual([...stream.sentWheelNodes].sort(), ['n5', 'n6']);

  // Wheel over #map (innermost n6, ancestor n5) is prevented -> marks n6 active, leaves n5 unconfirmed.
  mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: true, ids: ['n6', 'n5', 'n2'] }] });

  // Later wheel over #main outside #map (only n5 in path) is un-prevented twice -> demotes n5 only.
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [
      { prevented: false, ids: ['n9', 'n5', 'n2'] },
      { prevented: false, ids: ['n9', 'n5', 'n2'] },
    ],
  });
  const delta = mirror.applyWheelAttrs(stream, false, null, []);
  assert.deepEqual(delta, [{ op: 'attr', id: 'n5', name: 'chariox-wheel', value: null }]);
  assert.deepEqual([...stream.sentWheelNodes], ['n6'], 'canceling #map target must remain active');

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

  // Once subtree scan completes: page_wheel turns off AND #editor (n6) gets chariox-wheel="1".
  assert.equal(mirror.effectivePageWheel(stream), false);
  assert.equal(mirror.wheelNodeOpsDue(stream), true);
  const delta = mirror.applyWheelAttrs(stream, false, null, []);
  assert.deepEqual(delta, [{ op: 'attr', id: 'n6', name: 'chariox-wheel', value: '1' }]);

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
  obs.dispose();
});

test('demoted page wheel listener still receives real mouseWheel during scroll_to and re-promotes immediately on mid-page preventDefault (case a) and timer-armed preventDefault (case c)', async () => {
  const wheels = [];
  const scrollTos = [];
  let pageY = 0;
  let wakes = 0;
  let armedByTimer = false;
  let pendingOutcomes = [];

  const { mirror, stream, world, tab } = makeHarness({
    globalListeners: [{ type: 'wheel', passive: false }],
    docListeners: [],
  });
  mirror.service.streams.set('sub1', stream);
  stream.scope = 'owner';
  stream.generation = 1;
  stream.policy = mirror.host.protection;
  mirror.world = async () => world;
  stream.lastPointer = { document_id: tab.document_id, x: 420, y: 310, scrollEpoch: 0 };
  stream.lastScrollPos = [0, 0];
  stream.sentScroll = [0, 0];
  stream.pageScroll = '[0,0]';
  stream.resetAt = 1;
  stream.issued = 2;
  mirror.wake = () => { wakes += 1; };

  const origSend = world.connection.send;
  world.connection.send = async (method, params, ...rest) => {
    if (method === 'Input.dispatchMouseEvent' && params.type === 'mouseWheel') {
      wheels.push(params);
      // Case (a): mid-page section takes wheel once scrollY >= 600, or Case (c): timer arms preventDefault.
      const prevented = pageY >= 600 || armedByTimer;
      pendingOutcomes.push({ prevented, ids: ['n2'] });
      return {};
    }
    return origSend(method, params, ...rest);
  };
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.drainWheelOutcomes()')) {
      const out = pendingOutcomes;
      pendingOutcomes = [];
      return out;
    }
    if (expr.includes('.scrollPos(')) return [0, pageY];
    if (expr.includes('.scrollTo(')) {
      const m = /\.scrollTo\((.*)\)$/.exec(expr);
      const req = JSON.parse(m[1]);
      scrollTos.push(req);
      pageY = req.y;
      return [req.x, req.y];
    }
    return null;
  };

  // Discover page wheel listener and demote after 2 un-prevented turns.
  await mirror.askWheel(stream, world);
  assert.equal(mirror.effectivePageWheel(stream), true);
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [{ prevented: false, ids: ['n2'] }, { prevented: false, ids: ['n2'] }],
  });
  await stream.wheelPending;
  assert.equal(mirror.effectivePageWheel(stream), false, 'page listener demotes after 2 un-prevented ticks');

  // Turns 3..5 via local scroll_to reach y = 600: page hears every wheel and scrollTo syncs position.
  for (const y of [360, 480, 600]) {
    const res = await mirror.resolveInput(stream, tab, { subscription_id: 'sub1', generation: 1, sequence: 2, document_id: 'D1', action: { kind: 'scroll_to', node_id: null, x: 0, y } }, 'owner');
    await res.perform();
  }
  assert.equal(wheels.length, 3);
  assert.equal(pageY, 600);
  assert.equal(mirror.effectivePageWheel(stream), false);

  // Turn 6 at y = 600: conditional listener calls preventDefault -> scrollTo skipped, page_wheel re-promoted immediately!
  const beforeScrollTos = scrollTos.length;
  const beforeWakes = wakes;
  const res6 = await mirror.resolveInput(stream, tab, { subscription_id: 'sub1', generation: 1, sequence: 2, document_id: 'D1', action: { kind: 'scroll_to', node_id: null, x: 0, y: 720 } }, 'owner');
  await res6.perform();
  assert.equal(scrollTos.length, beforeScrollTos, 'prevented wheel must not force scrollTo past the barrier');
  assert.equal(pageY, 600, 'Chrome stays at prevented barrier y=600');
  assert.equal(mirror.effectivePageWheel(stream), true, 'first prevented turn re-promotes page_wheel immediately');
  assert.equal(stream.ownScrolls.has(null), false, 'ownScrolls cleared so viewer reconciles back to prevented scroll');
  assert.ok(wakes > beforeWakes, 're-promotion wakes stream immediately');
});

test('demoted wheel listener that only takes sideways turns or timer-armed state re-promotes on the first prevented turn (case c)', async () => {
  // Part 1: timer-armed listener ignores 4 vertical turns (demotes), then timer flips and next scroll_to re-promotes immediately.
  {
    let pageY = 0;
    let armedByTimer = false;
    let pendingOutcomes = [];
    const { mirror, stream, world, tab } = makeHarness({ globalListeners: [{ type: 'wheel', passive: false }], docListeners: [] });
    mirror.service.streams.set('sub1', stream);
    stream.scope = 'owner';
    stream.generation = 1;
    stream.policy = mirror.host.protection;
    mirror.world = async () => world;
    stream.lastPointer = { document_id: tab.document_id, x: 400, y: 300, scrollEpoch: 0 };
    stream.lastScrollPos = [0, 0];
    stream.sentScroll = [0, 0];
    stream.pageScroll = '[0,0]';
    stream.resetAt = 1;
    stream.issued = 2;
    mirror.wake = () => {};
    const origSend = world.connection.send;
    world.connection.send = async (method, params, ...rest) => {
      if (method === 'Input.dispatchMouseEvent' && params.type === 'mouseWheel') {
        pendingOutcomes.push({ prevented: armedByTimer, ids: ['n2'] });
        return {};
      }
      return origSend(method, params, ...rest);
    };
    mirror.evaluate = async (_w, expr) => {
      if (expr.includes('.drainWheelOutcomes()')) { const out = pendingOutcomes; pendingOutcomes = []; return out; }
      if (expr.includes('.scrollPos(')) return [0, pageY];
      if (expr.includes('.scrollTo(')) { const req = JSON.parse(/\.scrollTo\((.*)\)$/.exec(expr)[1]); pageY = req.y; return [req.x, req.y]; }
      return null;
    };
    await mirror.askWheel(stream, world);
    mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: false, ids: ['n2'] }, { prevented: false, ids: ['n2'] }] });
    await stream.wheelPending;
    assert.equal(mirror.effectivePageWheel(stream), false);
    for (const y of [360, 480]) {
      const res = await mirror.resolveInput(stream, tab, { subscription_id: 'sub1', generation: 1, sequence: 2, document_id: 'D1', action: { kind: 'scroll_to', node_id: null, x: 0, y } }, 'owner');
      await res.perform();
    }
    assert.equal(pageY, 480);
    armedByTimer = true;
    const resArmed = await mirror.resolveInput(stream, tab, { subscription_id: 'sub1', generation: 1, sequence: 2, document_id: 'D1', action: { kind: 'scroll_to', node_id: null, x: 0, y: 600 } }, 'owner');
    await resArmed.perform();
    assert.equal(pageY, 480, 'timer-armed preventDefault keeps page at y=480');
    assert.equal(mirror.effectivePageWheel(stream), true, 'timer-armed preventDefault re-promotes page_wheel immediately');
  }
  // Part 2: sideways-only carousel listener ignores 4 vertical turns (demotes), then prevents a horizontal wheel (either via forwarded scroll or horizontal scroll_to) and re-promotes immediately.
  {
    let pageX = 0, pageY = 0;
    let pendingOutcomes = [];
    const { mirror, stream, world, tab } = makeHarness({ globalListeners: [{ type: 'wheel', passive: false }], docListeners: [] });
    mirror.service.streams.set('sub1', stream);
    stream.scope = 'owner';
    stream.generation = 1;
    stream.policy = mirror.host.protection;
    mirror.world = async () => world;
    stream.lastPointer = { document_id: tab.document_id, x: 400, y: 300, scrollEpoch: 0 };
    stream.lastScrollPos = [0, 0];
    stream.sentScroll = [0, 0];
    stream.pageScroll = '[0,0]';
    stream.resetAt = 1;
    stream.issued = 2;
    mirror.wake = () => {};
    const origSend = world.connection.send;
    world.connection.send = async (method, params, ...rest) => {
      if (method === 'Input.dispatchMouseEvent' && params.type === 'mouseWheel') {
        pendingOutcomes.push({ prevented: params.deltaX !== 0, ids: ['n2'] });
        return {};
      }
      return origSend(method, params, ...rest);
    };
    mirror.evaluate = async (_w, expr) => {
      if (expr.includes('.drainWheelOutcomes()')) { const out = pendingOutcomes; pendingOutcomes = []; return out; }
      if (expr.includes('.scrollPos(')) return [pageX, pageY];
      if (expr.includes('.scrollTo(')) { const req = JSON.parse(/\.scrollTo\((.*)\)$/.exec(expr)[1]); pageX = req.x; pageY = req.y; return [req.x, req.y]; }
      return null;
    };
    await mirror.askWheel(stream, world);
    mirror.register(stream, { resources: [], ops: [], wheel_outcomes: [{ prevented: false, ids: ['n2'] }, { prevented: false, ids: ['n2'] }] });
    await stream.wheelPending;
    assert.equal(mirror.effectivePageWheel(stream), false);
    const resSideways = await mirror.resolveInput(stream, tab, { subscription_id: 'sub1', generation: 1, sequence: 2, document_id: 'D1', action: { kind: 'scroll_to', node_id: null, x: 120, y: 0 } }, 'owner');
    await resSideways.perform();
    assert.equal(pageX, 0, 'sideways carousel preventDefault stops horizontal scroll');
    assert.equal(mirror.effectivePageWheel(stream), true, 'sideways preventDefault re-promotes page_wheel immediately');
  }
});

test('demoted scrollable list listener traps scroll at its end and keeps outer page still while re-promoting chariox-wheel (case b)', async () => {
  const wheels = [];
  const scrollTos = [];
  let listY = 0;
  let outerY = 0;
  let pendingOutcomes = [];

  const { mirror, stream, world, tab } = makeHarness({
    docListeners: [{ type: 'wheel', passive: false, backendNodeId: 100 }], // #list -> n5
    resolveMap: new Map([[100, 'n5']]),
  });
  mirror.service.streams.set('sub1', stream);
  stream.scope = 'owner';
  stream.generation = 1;
  stream.policy = mirror.host.protection;
  mirror.world = async () => world;
  stream.lastPointer = { document_id: tab.document_id, x: 200, y: 200, scrollEpoch: 0 };
  stream.lastScrollPos = [0, 0];
  stream.sentScroll = [0, 0];
  stream.pageScroll = '[0,0]';
  stream.resetAt = 1;
  stream.issued = 2;
  mirror.wake = () => {};

  const origSend = world.connection.send;
  world.connection.send = async (method, params, ...rest) => {
    if (method === 'Input.dispatchMouseEvent' && params.type === 'mouseWheel') {
      wheels.push(params);
      // #list lets turns through while listY < 480, then calls preventDefault at its end (listY >= 480).
      const prevented = listY >= 480 && params.deltaY > 0;
      pendingOutcomes.push({ prevented, ids: ['n5', 'n2'] });
      return {};
    }
    return origSend(method, params, ...rest);
  };
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.drainWheelOutcomes()')) {
      const out = pendingOutcomes;
      pendingOutcomes = [];
      return out;
    }
    if (expr.includes('.scrollPos(')) return expr.includes('"n5"') ? [0, listY] : [0, outerY];
    if (expr.includes('.scrollTo(')) {
      const m = /\.scrollTo\((.*)\)$/.exec(expr);
      const req = JSON.parse(m[1]);
      scrollTos.push(req);
      if (req.node_id === 'n5') listY = req.y;
      else outerY = req.y;
      return [req.x, req.y];
    }
    return null;
  };

  await mirror.askWheel(stream, world);
  assert.deepEqual([...mirror.effectiveWheelNodes(stream)], ['n5']);
  // Turns 1..2 inside #list (not at end) -> demotes n5.
  mirror.register(stream, {
    resources: [],
    ops: [],
    wheel_outcomes: [{ prevented: false, ids: ['n5', 'n2'] }, { prevented: false, ids: ['n5', 'n2'] }],
  });
  assert.deepEqual([...mirror.effectiveWheelNodes(stream)], [], 'n5 demotes after 2 un-prevented turns');

  // Turns 3..4 scroll #list locally to its end (480).
  for (const y of [360, 480]) {
    const res = await mirror.resolveInput(stream, tab, { subscription_id: 'sub1', generation: 1, sequence: 2, document_id: 'D1', action: { kind: 'scroll_to', node_id: 'n5', x: 0, y } }, 'owner');
    await res.perform();
  }
  assert.equal(listY, 480);
  assert.equal(outerY, 0);

  // Turn 5: pointer still over #list at bottom; viewer chains scroll to outer document (node_id: null, y: 120).
  const resChain = await mirror.resolveInput(stream, tab, { subscription_id: 'sub1', generation: 1, sequence: 2, document_id: 'D1', action: { kind: 'scroll_to', node_id: null, x: 0, y: 120 } }, 'owner');
  await resChain.perform();
  assert.equal(outerY, 0, 'outer page must stay still when #list prevents wheel at its end');
  assert.deepEqual([...mirror.effectiveWheelNodes(stream)], ['n5'], 'n5 must re-promote chariox-wheel="1" immediately');
  assert.equal(wheels.at(-1).x, 200, 'shadow mouseWheel must aim at lastPointer over #list');
  assert.equal(wheels.at(-1).y, 200);
});
