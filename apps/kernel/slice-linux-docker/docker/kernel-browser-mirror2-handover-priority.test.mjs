// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3079 (charioxai/tracker#2025): post-reset handover image priority,
// deferred initial CDP screenshot crop, zero-area delta iframe filtering,
// and bounded-parallel MirrorFrames.attach().
import test from 'node:test';
import assert from 'node:assert/strict';
import { Mirror2 } from './kernel-browser-mirror2.mjs';
import { MirrorFrames } from './kernel-browser-mirror2-frames.mjs';

const TINY_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==',
  'base64',
);
const makePngWithPad = padBytes => Buffer.concat([TINY_PNG, Buffer.alloc(padBytes, 0x41)]);

test('row 3079: materializeWorld ships smaller visible images ahead of a multi-packet jumbo image', async () => {
  const heroBytes = makePngWithPad(320 * 1024); // > 256 KB base64 (> 1 packet)
  const logoBytes = makePngWithPad(4 * 1024);   // fits in 1 packet
  const bodies = new Map([
    ['https://cdn.example/hero.png', heroBytes],
    ['https://cdn.example/logo.png', logoBytes],
  ]);
  const mirror = new Mirror2({
    host: {
      browser: { responseBodies: { settled: 1, async read(_w, url) { return bodies.get(url) ?? null; } } },
    },
  });
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.nearImages(')) {
      // Hero has larger shown area so observer ranks it ahead of logo.
      return {
        all: ['r1', 'r2'],
        near: [['r1', 390, 240, 93600], ['r2', 120, 40, 4800]],
        hidden: [],
      };
    }
    throw new Error(`unexpected evaluate: ${expr}`);
  };
  const world = { ref: 'm', frame: { loaderId: 'D1' } };
  const stream = {
    issued: 1, loadedCount: 1, movedAt: 0, document_id: 'D1',
    resources: new Map([
      ['r1', { key: 'r1', url: 'https://cdn.example/hero.png', kind: 'image', state: 'new', tries: 0, sent: false }],
      ['r2', { key: 'r2', url: 'https://cdn.example/logo.png', kind: 'image', state: 'new', tries: 0, sent: false }],
    ]),
  };
  const due = [...stream.resources.values()];
  const packet1 = await mirror.materializeWorld(world, due, 0, 256 * 1024, stream);
  const logoSent = packet1.find(r => r.key === 'r2');
  const heroSlice = packet1.find(r => r.key === 'r1');
  assert.ok(logoSent, 'small visible logo must ship in packet 1 ahead of 2+ packet hero image');
  assert.equal(logoSent.offset, undefined, 'small visible logo ships whole in packet 1');
  assert.equal(stream.resources.get('r2').sent, true, 'logo is marked sent on packet 1');
  assert.ok(heroSlice && heroSlice.offset === 0 && heroSlice.total > heroSlice.data_base64.length, 'remaining packet 1 budget immediately carries slice 1 of hero image');
});

test('row 3079: tiles() keeps deferring slow CDP screenshot crop after reset until first image ships or 1.5s cap elapses', async () => {
  let screenshots = 0;
  const tab = { tab_id: 't1', target_id: 'T1', document_id: 'D1' };
  const mirror = new Mirror2({
    host: {
      h264: true,
      chromium: { display: true },
      tabs: new Map([['t1', tab]]),
      scales: new Map([['t1', 1]]),
      pageSize: () => ({ width: 390, height: 716 }),
      screenshot: async () => { screenshots++; return { data_base64: TINY_PNG.toString('base64') }; },
      browser: {},
    },
  });
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.opaqueBoxes(')) return [{ id: 'n5', box: [0, 0, 200, 120], foreign: true }];
    if (expr.includes('.coveredBy(')) return {};
    throw new Error(`unexpected evaluate: ${expr}`);
  };
  mirror.frames.opaqueBoxes = async () => [];
  const world = { ref: 'm', connection: { send: async () => ({ result: { value: true } }) }, sessionId: 'S1' };
  const stream = {
    tab_id: 't1', document_id: 'D1', frames: new Map(), frameSlots: new Map(),
    tileHashes: new Map(), opaqueStills: new Set(), realStills: new Set(),
    tilesAt: 0, tilesPending: false, firstImageSent: false,
    resources: new Map([
      ['r1', { key: 'r1', url: 'https://cdn.example/logo.png', kind: 'image', state: 'new', sent: false }],
    ]),
  };

  // 1) Reset defers screenshot crop and arms resetTileDeferAt.
  await mirror.tiles(world, tab, stream, true, true, false, false);
  assert.equal(screenshots, 0, 'reset defers CDP screenshot crop');
  assert.equal(stream.tilesPending, true, 'reset marks tilesPending');

  // 2) Immediately following delta while initial image is still unshipped (or materialized on this packet) must ALSO defer CDP screenshot crop.
  stream.issued = 1;
  stream.resources.get('r1').sent = true;
  stream.resources.get('r1').sentAt = 2; // materialized on packet 2, not yet on the wire
  await mirror.tiles(world, tab, stream, false, true, false, false);
  assert.equal(screenshots, 0, 'first post-reset delta carrying initial image does not burn 500-950 ms on CDP screenshot crop');
  assert.equal(stream.tilesPending, true, 'tiles remain pending until handover image ships');

  // 3) Once the first image has shipped (firstImageSent = true), the next delta captures the crop normally.
  stream.issued = 2;
  stream.firstImageSent = true;
  await mirror.tiles(world, tab, stream, false, true, false, false);
  assert.equal(screenshots, 1, 'CDP screenshot crop runs once initial images have shipped');
});

test('row 3079: MirrorFrames.attach mounts up to 4 sibling frames concurrently while preserving exact output order', async () => {
  let active = 0, maxActive = 0;
  const order = ['n10', 'n11', 'n12', 'n13', 'n14'];
  const frames = new MirrorFrames({
    host: {},
    opaque() {},
  });
  frames.owners = async () => new Map(order.map((id, i) => [id, { id: `f-${i}`, url: `https://ad.example/${i}` }]));
  frames.mount = async (_host, _hostSlot, stream, owner, frame) => {
    active++;
    maxActive = Math.max(maxActive, active);
    const delay = owner === 'n10' ? 40 : 10; // reverse completion order vs input order
    await new Promise(r => setTimeout(r, delay));
    active--;
    const slot = ++stream.frameSlot;
    stream.frames.set(owner, { slot, owner, child: { frame }, hostSlot: 0 });
    return {
      records: [{ id: `n${slot * 1e6 + 1}`, parent: owner, kind: 'document' }],
      ops: [],
      sheetOps: [],
      resources: [],
    };
  };
  const stream = { frames: new Map(), frameSlots: new Map(), frameSlot: 0 };
  const res = await frames.attach({ ref: 'm' }, stream, order, {}, { tab_id: 't1' });
  assert.equal(maxActive, 4, `expected bounded concurrency 4, observed maxActive=${maxActive}`);
  assert.deepEqual(res.records.map(r => r.parent), order, 'parallel mount must preserve exact foreignIds output order');
  assert.equal(res.opaque.length, 0);
});

test('row 3079: processDelta skips 0x0 tracking iframes instead of calling MirrorFrames.attach', async () => {
  const attachedIds = [];
  const tab = { tab_id: 't1', target_id: 'T1', document_id: 'D1', url: 'https://www.cnbc.com/' };
  const browser = {
    documentIdsByTarget: new Map([['T1', 'D1']]),
    sessionsByTarget: new Map([['T1', 'S1']]),
    connection: { isOpen: () => true, send: async () => ({}) },
  };
  const world = { ref: 'm', connection: browser.connection, sessionId: 'S1', contextId: 1, frame: { id: 'F1', loaderId: 'D1', url: tab.url } };
  const stream = {
    id: 's1', wire: 2, tab_id: 't1', generation: 1, issued: 1, acked: 1, resetAt: 1,
    document_id: 'D1', policy: 'p1', layoutKey: '390x716#0', fallback: null,
    world, frames: new Map(), frameSlots: new Map(), frameSlot: 0,
    resources: new Map(), ownScrolls: new Map(), attrSequence: new Map(),
    introduced: new Map(), identity: new Map(),
    tileHashes: new Map(), opaqueStills: new Set(), realStills: new Set(),
    header: {}, sentScroll: [0, 0], pageScroll: '[0,0]',
  };
  const host = {
    protection: 'p1', generation: 1, browser,
    tabs: new Map([['t1', tab]]), scales: new Map([['t1', 1]]),
    pageSize: () => ({ width: 390, height: 716 }),
    layoutRevision: () => 0,
    displays: new Map(),
  };
  const service = { host, streams: new Map([['s1', stream]]), require: () => stream };
  const mirror = new Mirror2(service);
  mirror.world = async () => world;
  mirror.syncScriptFonts = async () => false;
  mirror.tiles = async () => [];
  mirror.regions = { record() {}, revalidateStreamLeases() {} };
  mirror.frames.attach = async (_w, _s, ids) => {
    attachedIds.push(...ids);
    return { records: [], ops: [], sheetOps: [], opaque: [], resources: [] };
  };
  mirror.frames.drain = async () => ({ ops: [], sheetOps: [], resources: [], changed: [], opaqueGrew: false });
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.drain(')) {
      return {
        ops: [{
          op: 'children', id: 'n1', children: ['n20', 'n21'],
          nodes: [
            { id: 'n20', parent: 'n1', kind: 'frame', foreign: true, size: [0, 0] },
            { id: 'n21', parent: 'n1', kind: 'frame', foreign: true, size: [300, 250] },
          ],
        }],
        resources: [], sheets: [], changed: [], scroll: [0, 0],
        focused: null, focus_visible: false, selection: null, fragment: null,
        font_failures: [], snapshot_complete: true, opaque: false, loaded: 0,
      };
    }
    return {};
  };
  const pkt = await mirror.build(stream, { subscription_id: 's1', after_sequence: 1, generation: 1 }, 'scope', Date.now() + 5000);
  assert.deepEqual(attachedIds, ['n21'], 'only non-zero foreign iframe reaches frames.attach; 0x0 tracker stays opaque');
  assert.ok(pkt, 'packet built cleanly');
});

test('row 3079 review P1: tilesDue stays false during 1.5s reset-tile defer window so long-poll sleeps instead of spinning empty packets', () => {
  const mirror = new Mirror2({
    host: { h264: true, chromium: { display: true }, browser: {} },
  });
  const now = Date.now();
  const stream = {
    issued: 1, tilesAt: 0, tilesPending: true, resetTileDeferAt: now, firstImageSent: false,
    movedAt: 0, inputAt: 0, scrollTilesPending: false, tileKeys: '',
    resources: new Map([
      ['r1', { key: 'r1', url: 'https://cdn.example/logo.png', kind: 'image', state: 'new', sent: false }],
    ]),
  };
  assert.equal(mirror.tilesDue(stream), false, 'tilesDue must be false while deferring reset screenshot crop for pending initial images');
  const wait = mirror.resetTileWaitMs(stream, now + 200);
  assert.equal(wait, 1300, 'resetTileWaitMs bounds long-poll wake to the remaining 1.5s defer cap');

  // Once the 1.5s cap elapses, tilesDue flips true immediately.
  stream.resetTileDeferAt = now - 1600;
  assert.equal(mirror.tilesDue(stream), true, 'tilesDue becomes true once 1.5s defer cap expires');
  assert.equal(mirror.resetTileWaitMs(stream), Infinity);

  // Or once firstImageSent flips true inside the 1.5s window, tilesDue flips true immediately.
  stream.resetTileDeferAt = now;
  stream.firstImageSent = true;
  assert.equal(mirror.tilesDue(stream), true, 'tilesDue becomes true as soon as firstImageSent flips');
});

test('row 3079 review P2: concurrent sibling attach + nested frame never exceeds MAX_FRAMES', async () => {
  const mirror = {
    host: {},
    opaque(records, ids) {
      for (const r of records) if (r.foreign) { delete r.foreign; if (ids.includes(r.id)) r.kind = 'tile'; }
    },
    async protectTargets() {},
    async markClosedHosts() {},
    async watchCss() {},
    viewerDensity: () => 1,
  };
  const frames = new MirrorFrames(mirror);
  // Pre-fill 14 of 16 slots so free = 2 for siblings A (n20) and B (n21); A also hosts nested frame A1 (n2).
  const stream = { id: 's1', frames: new Map(), frameSlots: new Map(), frameSlot: 14 };
  for (let i = 1; i <= 14; i++) {
    const e = { slot: i, owner: `n${i}`, child: { frame: { id: `pre-${i}` } }, hostSlot: 0 };
    stream.frames.set(e.owner, e);
    stream.frameSlots.set(i, e);
  }
  frames.owners = async world => {
    if (world.ref === 'main') return new Map([['n20', { id: 'f-A', url: 'https://a.example/' }], ['n21', { id: 'f-B', url: 'https://b.example/' }]]);
    if (world.frame?.id === 'f-A') return new Map([['n2', { id: 'f-A1', url: 'https://a1.example/' }]]);
    return new Map();
  };
  frames.world = async (_host, frame) => ({ ref: `w-${frame.id}`, frame, sessionId: `sess-${frame.id}`, contextId: 1 });
  frames.loaderId = async child => `L-${child.frame.id}`;
  frames.snapshot = async child => {
    // Sibling B waits longer than sibling A so A enters nest() while B is still in snapshot().
    if (child.frame.id === 'f-B') await new Promise(r => setTimeout(r, 40));
    const nodes = [{ id: 'n1', parent: null, kind: 'document' }];
    if (child.frame.id === 'f-A') nodes.push({ id: 'n2', parent: 'n1', kind: 'frame', foreign: true, size: [200, 100] });
    return { nodes, ops: [], sheetOps: [], resources: [], scroll: [0, 0], focused: null, selection: null, opaque_count: 0 };
  };
  const res = await frames.attach({ ref: 'main' }, stream, ['n20', 'n21'], {}, { tab_id: 't1' });
  assert.equal(stream.frames.size, 16, 'concurrent sibling + nested attach never exceeds MAX_FRAMES (16)');
  assert.equal(stream.framesMounting ?? 0, 0, 'framesMounting counter returns to 0');
  assert.equal(stream.frames.has('n20'), true, 'sibling A mounted');
  assert.equal(stream.frames.has('n21'), true, 'sibling B kept its reserved slot');
  assert.ok(res.records.some(r => r.kind === 'tile' && r.size?.[0] === 200 && r.size?.[1] === 100), 'nested A1 turned opaque when B reserved the 16th slot');
});

test('row 3079: cross-origin iframe starting at height 0 is re-announced when it grows to 300 px so it attaches live', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');

  const observers = [];
  class FakeMutationObserver {
    constructor(cb) { this.cb = cb; this.pending = []; observers.push(this); }
    observe() {}
    disconnect() {}
    takeRecords() { const out = this.pending; this.pending = []; return out; }
  }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1',
    position: 'static', overflowX: 'visible', overflowY: 'visible',
    transform: 'none', perspective: 'none', filter: 'none', backdropFilter: 'none',
    rotate: 'none', scale: 'none', translate: 'none', contain: 'none', willChange: 'auto',
    contentVisibility: 'visible', mixBlendMode: 'normal', fontFamily: 'sans-serif',
    paddingLeft: '0px', paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px',
    borderLeftWidth: '0px', borderTopWidth: '0px', borderRightWidth: '0px', borderBottomWidth: '0px',
  };
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'zero-height-frame-lab',
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, addEventListener() {}, removeEventListener() {}, getSelection: () => null,
    visibilityState: 'visible',
  };
  const allNodes = [];
  const makeNode = (tag, parent, rect, extra = {}) => {
    const node = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      attributes: extra.id ? [{ name: 'id', value: extra.id }] : [], childNodes: [], children: [],
      validity: { customError: false }, validationMessage: '',
      parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: doc, isConnected: true, assignedSlot: null, shadowRoot: null,
      scrollLeft: 0, scrollTop: 0, scrollWidth: rect.width, scrollHeight: rect.height,
      clientLeft: 0, clientTop: 0, clientWidth: rect.width, clientHeight: rect.height,
      offsetWidth: rect.width, offsetHeight: rect.height,
      getAttribute: (name) => name === 'id' ? (extra.id ?? null) : null,
      hasAttribute: (name) => name === 'id' && Boolean(extra.id),
      getRootNode: () => doc,
      getBoundingClientRect: () => ({ x: rect.x, y: rect.y, left: rect.x, top: rect.y, width: rect.width, height: rect.height, right: rect.x + rect.width, bottom: rect.y + rect.height }),
      matches: () => false, querySelectorAll: () => [],
      _style: { ...defaultStyle },
      ...('contentDocument' in extra ? { contentDocument: extra.contentDocument } : {}),
    };
    if (parent) { parent.childNodes.push(node); parent.children?.push(node); }
    allNodes.push(node);
    return node;
  };
  const html = makeNode('html', null, { x: 0, y: 0, width: 1280, height: 800 });
  const body = makeNode('body', html, { x: 0, y: 0, width: 1280, height: 800 });
  doc.documentElement = html; doc.body = body; doc.childNodes = [html];
  html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes;

  const frameRect = { x: 20, y: 40, width: 400, height: 0 };
  let frameRectReads = 0;
  const signInFrame = makeNode('iframe', body, frameRect, { id: 'signInFrame', contentDocument: null });
  signInFrame.getBoundingClientRect = () => {
    frameRectReads += 1;
    return {
      x: frameRect.x, y: frameRect.y, left: frameRect.x, top: frameRect.y,
      width: frameRect.width, height: frameRect.height,
      right: frameRect.x + frameRect.width, bottom: frameRect.y + frameRect.height,
    };
  };

  let nowMs = 100;
  const scheduledTimers = [];
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 }, ShadowRoot: function ShadowRoot() {},
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    getComputedStyle: (el) => el._style ?? defaultStyle,
    addEventListener() {}, removeEventListener() {},
    setTimeout: (fn, ms) => { const id = scheduledTimers.length + 1; scheduledTimers.push({ id, fn, ms, cleared: false }); return id; },
    clearTimeout: (id) => { const entry = scheduledTimers.find(t => t.id === id); if (entry) entry.cleared = true; },
    requestAnimationFrame: (fn) => setTimeout(fn, 0), cancelAnimationFrame: clearTimeout,
    performance: { now: () => nowMs },
  };
  win.window = win; win.top = win; win.parent = win;
  doc.defaultView = win;

  vm.runInNewContext(mirror2ObserverExpression(), { ...win, globalThis: win, window: win, document: doc });
  const obs = win.__charioxMirror2.get('s-zero-frame');
  try {
    // 1. Initial snapshot sees the cross-origin iframe at height 0 (filtered to opaque by snapshot()).
    const snap = obs.snapshot([]);
    const initialFrame = snap.nodes.find(n => n.attrs?.id === 'signInFrame');
    assert.ok(initialFrame && initialFrame.foreign === true, 'initial snapshot reports foreign iframe');
    assert.deepEqual(Array.from(initialFrame.size), [400, 0]);

    // 2. Urgent DOM echo (typing/hover attribute mutation on an unrelated node) must NOT call
    // getBoundingClientRect() on a hidden 0x0 foreign iframe (avoids forcing full-document layout).
    frameRectReads = 0;
    body.attributes.push({ name: 'class', value: 'hovered' });
    observers[0].cb([{ type: 'attributes', target: body, attributeName: 'class' }]);
    const urgentDelta = obs.drain(false, true);
    assert.equal(frameRectReads, 0, 'urgent drain must defer getBoundingClientRect() on untouched 0x0 foreign iframe');
    assert.ok(urgentDelta.ops.some(op => op.op === 'attr' && op.name === 'class'), 'urgent echo still ships immediately');
    assert.ok(scheduledTimers.some(t => !t.cleared && t.ms === 100), 'deferred frame check must schedule the 100ms idle wake');

    // 3. Frame grows to 300 px tall -> after the idle wake, non-urgent drain reads its box and
    // re-announces it via op:children with foreign:true & size [400, 300] so processDelta() attaches it live.
    nowMs += 100;
    frameRect.height = 300;
    const delta = obs.drain();
    const childrenOp = delta.ops.find(op => op.op === 'children' && op.nodes?.some(n => n.attrs?.id === 'signInFrame'));
    assert.ok(childrenOp, `growing zero-height foreign iframe must re-announce via op:children, got ops=${JSON.stringify(delta.ops)}`);
    const grownNode = childrenOp.nodes.find(n => n.attrs?.id === 'signInFrame');
    assert.equal(grownNode.foreign, true, 're-announced grown iframe must carry foreign:true');
    assert.deepEqual(Array.from(grownNode.size), [400, 300]);
    assert.notEqual(grownNode.id, initialFrame.id, 'replaceNode issues a fresh node id for live attach');

    // 4. Verify Mirror2.processDelta-style attach filter treats the re-announced [400, 300] frame as visible (live), not zeroArea!
    const foreign = childrenOp.nodes.filter(r => r.foreign);
    const zeroArea = foreign.filter(r => Array.isArray(r.size) && (r.size[0] <= 0 || r.size[1] <= 0)).map(r => r.id);
    const visible = foreign.filter(r => !(Array.isArray(r.size) && (r.size[0] <= 0 || r.size[1] <= 0))).map(r => r.id);
    assert.deepEqual(Array.from(zeroArea), []);
    assert.deepEqual(Array.from(visible), [grownNode.id]);

    // 5. Subsequent resizes once visible must NOT keep replacing the live attached frame.
    frameRect.height = 360;
    const delta2 = obs.drain();
    const repeatedChildren = delta2.ops.find(op => op.op === 'children' && op.nodes?.some(n => n.attrs?.id === 'signInFrame'));
    assert.equal(repeatedChildren, undefined, 'already-visible foreign iframe must not be replaced again on further resizes');
  } finally {
    obs.dispose();
  }
});
