// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3103 (charioxai/tracker#2049): Mirror2 clears closed-shadow external-ink stills when dismissed,
// keeps scrolled-offscreen ink stills intact, handles empty list / two windows / reopen, and validates
// every emitted tile through the real viewer validateMirror2Packet() contract.
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';
import { Mirror2 } from './kernel-browser-mirror2.mjs';
import { encodePng } from './kernel-browser-pixels.mjs';

const CLEAR_STILL = encodePng(1, 1, Buffer.alloc(4));

async function loadValidateMirror2Packet() {
  try {
    return (await import('../../../../packages/ui-shell/src/kernel/browser-mirror2-security.ts')).validateMirror2Packet;
  } catch {
    return (await import('../../../../packages/ui-shell/dist/kernel/browser-mirror2-security.js')).validateMirror2Packet;
  }
}

function makeDeltaPacket(tiles, sequence = 2) {
  return {
    wire: 2,
    subscription_id: 'sub-1',
    tab_id: 't1',
    generation: 1,
    document_id: 'd1',
    sequence,
    base_sequence: sequence - 1,
    reset: false,
    css_width: 1298,
    css_height: 634,
    device_scale_factor: 1,
    scroll: [0, 0],
    focused: null,
    selection: null,
    ops: [],
    resources: [],
    tiles,
  };
}

function makeClosedHostHarness(hostsSpec, { innerWidth = 1306, innerHeight = 722 } = {}) {
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1', position: 'static',
    overflowX: 'visible', overflowY: 'visible', transform: 'none', perspective: 'none',
    filter: 'none', backdropFilter: 'none', rotate: 'none', scale: 'none', translate: 'none',
    contain: 'none', willChange: 'auto', contentVisibility: 'visible', mixBlendMode: 'normal',
    fontFamily: 'sans-serif', paddingLeft: '0px', paddingTop: '0px',
    borderLeftWidth: '0px', borderTopWidth: '0px',
  };
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'closed-ink',
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, fullscreenElement: null, addEventListener() {}, removeEventListener() {},
    getSelection: () => null, visibilityState: 'visible', childNodes: [],
  };
  const allNodes = [];
  const makeNode = (tag, parent, attrs = {}, extra = {}) => {
    const attrMap = new Map(Object.entries(attrs));
    const node = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      get attributes() { return [...attrMap.entries()].map(([name, value]) => ({ name, value })); },
      childNodes: [], children: [],
      validity: { customError: false }, validationMessage: '',
      parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: doc, isConnected: true, assignedSlot: null,
      scrollLeft: 0, scrollTop: 0, scrollWidth: 0, scrollHeight: 0,
      clientLeft: 0, clientTop: 0, clientWidth: 0, clientHeight: 0,
      offsetWidth: 0, offsetHeight: 0,
      getAttribute: name => (attrMap.has(name) ? attrMap.get(name) : null),
      hasAttribute: name => attrMap.has(name),
      getRootNode: () => extra.root ?? doc,
      getBoundingClientRect: () => extra.rect ? extra.rect() : { x: 0, y: 0, left: 0, top: 0, width: 0, height: 0, right: 0, bottom: 0 },
      matches: () => false,
      querySelectorAll: () => [],
      _style: { ...defaultStyle, ...(extra.style ?? {}) },
    };
    if (parent) { parent.childNodes.push(node); if (parent.children) parent.children.push(node); }
    allNodes.push(node);
    return node;
  };
  const html = makeNode('html', null, {}, { rect: () => ({ x: 0, y: 0, left: 0, top: 0, width: innerWidth, height: innerHeight, right: innerWidth, bottom: innerHeight }) });
  const body = makeNode('body', html, {}, { rect: () => ({ x: 0, y: 0, left: 0, top: 0, width: innerWidth, height: innerHeight, right: innerWidth, bottom: innerHeight }) });
  doc.documentElement = html; doc.body = body; doc.childNodes = [html]; html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes;

  function FakeElement() {}
  FakeElement.prototype.attachShadow = function attachShadow(init) {
    const root = {
      nodeType: 11,
      host: this,
      mode: init?.mode ?? 'open',
      childNodes: [],
      adoptedStyleSheets: [],
      _cards: [],
      querySelectorAll() { return this._cards; },
    };
    if (root.mode === 'open') this.shadowRoot = root;
    return root;
  };

  const win = {
    document: doc,
    Element: FakeElement,
    MutationObserver: FakeMutationObserver,
    PerformanceObserver: FakePerformanceObserver,
    AbortController,
    Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1,
    innerWidth,
    innerHeight,
    scrollX: 0,
    scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: el => el._style ?? defaultStyle,
    addEventListener() {},
    removeEventListener() {},
    URL,
    setTimeout: () => 1,
    clearTimeout: () => {},
  };
  const ctx = vm.createContext(win);
  vm.runInContext('window = globalThis; top = globalThis; document.defaultView = globalThis;', ctx);
  vm.runInContext(mirror2ObserverExpression(), ctx);

  const obs = ctx.__charioxMirror2.get('s1');
  // Create closed shadow hosts AFTER getting the observer so attachShadow hook registers closedRoots.
  const hostHandles = new Map();
  for (const spec of hostsSpec) {
    const hostRect = { ...(spec.hostRect ?? { x: 0, y: 0, width: 0, height: 0 }) };
    const host = makeNode('div', body, { id: spec.id }, {
      style: { position: spec.position ?? 'fixed' },
      rect: () => ({ x: hostRect.x, y: hostRect.y, left: hostRect.x, top: hostRect.y, width: hostRect.width, height: hostRect.height, right: hostRect.x + hostRect.width, bottom: hostRect.y + hostRect.height }),
    });
    const root = ctx.Element.prototype.attachShadow.call(host, { mode: 'closed' });
    obs.markClosedHost.call(host, false, root);
    const cardRect = { ...spec.cardRect };
    const card = {
      nodeType: 1,
      localName: 'div',
      ownerDocument: doc,
      isConnected: true,
      _style: { ...defaultStyle, position: spec.cardPosition ?? 'fixed' },
      getBoundingClientRect: () => ({ x: cardRect.x, y: cardRect.y, left: cardRect.x, top: cardRect.y, width: cardRect.width, height: cardRect.height, right: cardRect.x + cardRect.width, bottom: cardRect.y + cardRect.height }),
    };
    root._cards = [card];
    hostHandles.set(spec.id, { host, root, card, hostRect, cardRect });
  }

  const snap = obs.snapshot([]);
  const idByDomId = new Map();
  const records = new Map();
  for (const r of snap.nodes) {
    records.set(r.id, r);
    const idAttr = Array.isArray(r.attrs) ? r.attrs.find(([k]) => k === 'id')?.[1] : r.attrs?.id;
    if (idAttr) idByDomId.set(idAttr, r.id);
  }
  return { obs, snap, records, idByDomId, hostHandles, win };
}

function makeMirrorHarness(obs, records, { width = 1306, height = 722 } = {}) {
  const host = {
    pageSize: () => ({ width, height }),
    scales: new Map([['t1', 1]]),
    h264: false,
    chromium: null,
    screenshot: async (_tab, clip) => {
      const pixels = Buffer.alloc(clip.width * clip.height * 4, 0xff);
      return { data_base64: encodePng(clip.width, clip.height, pixels) };
    },
    browser: {},
  };
  const mirror = new Mirror2({ host, streams: new Map() });
  mirror.evaluate = async (_world, expression) => {
    const fn = new Function('__obs', `return (${expression.replace(/^__obs\./, '__obs.')});`);
    return fn(obs);
  };
  mirror.frames = { opaqueBoxes: async () => [] };
  const world = {
    ref: '__obs',
    sessionId: 'sess-1',
    connection: { send: async () => ({}) },
  };
  const tab = { tab_id: 't1', document_id: 'd1' };
  const stream = mirror.stream({ id: 'sub-1', tab_id: 't1', document_id: 'd1' });
  stream.regionRecords = new Map([...records].map(([id, r]) => [id, { parent: r.parent, kind: r.kind, foreign: false, children: new Set() }]));
  return { mirror, world, tab, stream };
}

test('Row 3103: last closed-shadow banner emits valid 1x1 CLEAR_STILL on close, advances input watch cleanly, and repaints on reopen', async () => {
  const validateMirror2Packet = await loadValidateMirror2Packet();
  const h = makeClosedHostHarness([
    { id: 'transcend-consent-manager', cardRect: { x: 338, y: 499, width: 630, height: 201 } },
  ]);
  const bannerId = h.idByDomId.get('transcend-consent-manager');
  assert.ok(bannerId, 'closed shadow host must be in snapshot');
  assert.equal(h.records.get(bannerId).kind, 'tile');
  const { mirror, world, tab, stream } = makeMirrorHarness(h.obs, h.records);

  // 1. Initial capture paints the closed-shadow banner via ink still.
  const firstTiles = await mirror.tiles(world, tab, stream, true, true, false, true);
  assert.equal(firstTiles.length, 1);
  assert.equal(firstTiles[0].node_id, bannerId);
  assert.equal(firstTiles[0].width, 630);
  assert.equal(firstTiles[0].height, 201);
  assert.doesNotThrow(() => validateMirror2Packet(makeDeltaPacket(firstTiles, 2), h.records));

  // 2. Dismiss modal inside closed shadow root (host stays connected at 0x0, boxes becomes []).
  const handle = h.hostHandles.get('transcend-consent-manager');
  handle.root._cards = [];
  assert.equal(h.obs.opaqueBoxes().length, 0);

  const clearTiles = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(clearTiles.length, 1, 'dismissing the last closed-shadow window must emit CLEAR_STILL even when opaqueBoxes() is empty');
  assert.equal(clearTiles[0].node_id, bannerId);
  assert.equal(clearTiles[0].data_base64, CLEAR_STILL);
  assert.equal(clearTiles[0].width, 1, 'CLEAR_STILL must use 1x1 dimensions, never 0x0');
  assert.equal(clearTiles[0].height, 1, 'CLEAR_STILL must use 1x1 dimensions, never 0x0');
  assert.doesNotThrow(
    () => validateMirror2Packet(makeDeltaPacket(clearTiles, 3), h.records),
    '1x1 CLEAR_STILL tile must pass viewer validateMirror2Packet()',
  );

  // Idle tab must not spin 1 Hz wakes once closed, yet user input must still watch the dormant closed host.
  assert.equal(mirror.hasUnbackedTiles(stream), false, 'dismissed closed-shadow banner must not cause 1 Hz idle wakeups');
  stream.tilesDirtyAt = Date.now() - 100;
  stream.tilesInputAt = 0;
  assert.equal(mirror.inputTilesDue(stream), true, 'user input on a page with a dormant closed host must trigger inputTilesDue');
  // Clicking while modal remains closed must advance tilesInputAt so inputTilesDue does not spin.
  const quietTiles = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.deepEqual(quietTiles, []);
  assert.equal(mirror.inputTilesDue(stream), false, 'empty tiles() pass must advance tilesInputAt to prevent spin');

  // 3. Re-open the modal with the exact same geometry & pixels -> MUST re-emit a real still!
  handle.root._cards = [handle.card];
  const reopenTiles = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(reopenTiles.length, 1, 're-opened closed-shadow modal must repaint even with identical pixels');
  assert.equal(reopenTiles[0].node_id, bannerId);
  assert.notEqual(reopenTiles[0].data_base64, CLEAR_STILL);
  assert.equal(reopenTiles[0].width, 630);
  assert.equal(reopenTiles[0].height, 201);
  assert.doesNotThrow(() => validateMirror2Packet(makeDeltaPacket(reopenTiles, 4), h.records));
});

test('Row 3103: with two closed-shadow windows, closing one clears only the closed one and keeps the other painted', async () => {
  const validateMirror2Packet = await loadValidateMirror2Packet();
  const h = makeClosedHostHarness([
    { id: 'banner-a', cardRect: { x: 40, y: 40, width: 300, height: 120 } },
    { id: 'banner-b', cardRect: { x: 400, y: 40, width: 300, height: 120 } },
  ]);
  const idA = h.idByDomId.get('banner-a');
  const idB = h.idByDomId.get('banner-b');
  const { mirror, world, tab, stream } = makeMirrorHarness(h.obs, h.records);

  const initial = await mirror.tiles(world, tab, stream, true, true, false, true);
  assert.equal(initial.length, 2);

  // Close banner-a only; banner-b stays open with identical pixels.
  h.hostHandles.get('banner-a').root._cards = [];
  const afterClose = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(afterClose.length, 1, 'only the closed window should emit a tile');
  assert.equal(afterClose[0].node_id, idA);
  assert.equal(afterClose[0].data_base64, CLEAR_STILL);
  assert.equal(afterClose[0].width, 1);
  assert.equal(afterClose[0].height, 1);
  assert.doesNotThrow(() => validateMirror2Packet(makeDeltaPacket(afterClose, 3), h.records));
  assert.equal(stream.realStills.has(idB), true, 'open second closed-shadow window must stay painted');
});

test('Row 3103: scrolling a closed-shadow box out of the viewport and back does NOT emit CLEAR_STILL', async () => {
  const h = makeClosedHostHarness([
    { id: 'inflow-widget', position: 'relative', cardPosition: 'absolute', hostRect: { x: 100, y: 200, width: 0, height: 0 }, cardRect: { x: 100, y: 200, width: 300, height: 150 } },
  ]);
  const widgetId = h.idByDomId.get('inflow-widget');
  const { mirror, world, tab, stream } = makeMirrorHarness(h.obs, h.records);

  const initial = await mirror.tiles(world, tab, stream, true, true, false, true);
  assert.equal(initial.length, 1);
  assert.equal(initial[0].node_id, widgetId);

  // Scroll the closed-shadow box above the viewport (y = -500, still 300x150 and visible).
  const handle = h.hostHandles.get('inflow-widget');
  handle.hostRect.y = -500;
  handle.cardRect.y = -500;
  assert.equal(h.obs.opaqueBoxes().length, 0, 'offscreen widget is omitted from viewport opaqueBoxes()');

  const offscreenTiles = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.deepEqual(offscreenTiles, [], 'scrolling a closed-shadow box out of the viewport must NOT clear its drawing');
  assert.equal(stream.realStills.has(widgetId), true, 'scrolled-offscreen closed-shadow still must remain tracked');
  assert.equal(mirror.hasUnbackedTiles(stream), false, 'scrolled-offscreen closed-shadow still must not trigger 1 Hz idle wakes');
  stream.tilesAt = 0;
  assert.equal(mirror.tilesDue(stream), false, 'scrolled-offscreen closed-shadow still must keep tilesDue false while idle');

  // Scroll it back into the viewport: stays painted without a clear/re-create cycle.
  handle.hostRect.y = 200;
  handle.cardRect.y = 200;
  assert.equal(h.obs.opaqueBoxes().length, 1);
  const backTiles = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.deepEqual(backTiles, [], 'returning with identical pixels needs no redraw because the still was preserved');
});

test('Row 3103: a closed-shadow host removed from the DOM is forgotten without emitting an invalid tile', async () => {
  const h = makeClosedHostHarness([
    { id: 'removed-banner', cardRect: { x: 100, y: 100, width: 300, height: 120 } },
  ]);
  const id = h.idByDomId.get('removed-banner');
  const { mirror, world, tab, stream } = makeMirrorHarness(h.obs, h.records);

  const initial = await mirror.tiles(world, tab, stream, true, true, false, true);
  assert.equal(initial.length, 1);

  h.hostHandles.get('removed-banner').host.isConnected = false;
  const afterRemove = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.deepEqual(afterRemove, [], 'removed host must not emit CLEAR_STILL targeting a gone node');
  assert.equal(stream.realStills.has(id), false, 'removed host state must be cleaned up');
});

test('Row 3103: dismissed closed-shadow banner still emits 1x1 CLEAR_STILL when all remaining regions have active video displays', async () => {
  const validateMirror2Packet = await loadValidateMirror2Packet();
  const h = makeClosedHostHarness([
    { id: 'banner', cardRect: { x: 338, y: 499, width: 630, height: 201 } },
    { id: 'hero-backed', cardRect: { x: 32, y: 84, width: 400, height: 200 } },
  ]);
  const bannerId = h.idByDomId.get('banner');
  const heroId = h.idByDomId.get('hero-backed');
  const { mirror, world, tab, stream } = makeMirrorHarness(h.obs, h.records);
  mirror.regions = { hasActiveDisplay: (_s, id) => id === heroId };

  const initial = await mirror.tiles(world, tab, stream, true, true, false, true);
  assert.equal(initial.some(t => t.node_id === bannerId), true);

  h.hostHandles.get('banner').root._cards = [];
  const cleared = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(cleared.length, 1, 'CLEAR_STILL must not be dropped when remaining boxes are video-backed');
  assert.equal(cleared[0].node_id, bannerId);
  assert.equal(cleared[0].data_base64, CLEAR_STILL);
  assert.equal(cleared[0].width, 1);
  assert.equal(cleared[0].height, 1);
  assert.doesNotThrow(() => validateMirror2Packet(makeDeltaPacket(cleared, 3), h.records));
});
