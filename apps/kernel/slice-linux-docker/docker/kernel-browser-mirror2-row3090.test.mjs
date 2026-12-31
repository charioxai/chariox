// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { Mirror2 } from './kernel-browser-mirror2.mjs';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';
import { encodePng } from './kernel-browser-pixels.mjs';

const PNG_1X1 = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2dIAAAAASUVORK5CYII=', 'base64');
// Minimal valid WOFF2 header signature ('wOF2') + padding so mirrorResourceType detects font/woff2.
const WOFF2_STUB = Buffer.concat([Buffer.from('wOF2\x00\x01\x00\x00'), Buffer.alloc(64, 0)]);

function emptyDelta(overrides = {}) {
  return {
    turn: 1,
    ops: [],
    resources: [],
    sheets: [],
    changed: [],
    scroll: [0, 0],
    focused: null,
    focus_visible: false,
    selection: null,
    fragment: null,
    snapshot_complete: true,
    snapshot_viewport_complete: true,
    font_failures: [],
    opaque: false,
    opaque_count: 0,
    pressed: 0,
    loaded: 1,
    ...overrides,
  };
}

function makeMirror({ cachedImpl, resourceTreeCalls }) {
  let treeCount = 0;
  let ioSeq = 0;
  const ioBuffers = new Map();
  const connection = {
    isOpen: () => true,
    send: async (method, params) => {
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'f-main' }, childFrames: [] } };
      if (method === 'Page.getResourceTree') {
        treeCount++;
        if (resourceTreeCalls) resourceTreeCalls.count = treeCount;
        return { frameTree: { frame: { id: 'f-main' }, resources: [], childFrames: [] } };
      }
      if (method === 'Network.loadNetworkResource') {
        const body = await cachedImpl(params.url);
        if (!body) return { resource: { success: false, httpStatusCode: 504 } };
        const handle = `io-${++ioSeq}`;
        ioBuffers.set(handle, body);
        return { resource: { success: true, httpStatusCode: 200, stream: handle } };
      }
      if (method === 'IO.read') {
        const buf = ioBuffers.get(params.handle);
        ioBuffers.delete(params.handle);
        return { data: buf ? buf.toString('base64') : '', base64Encoded: true, eof: true };
      }
      if (method === 'IO.close') {
        ioBuffers.delete(params.handle);
        return {};
      }
      return {};
    },
  };
  const world = {
    ref: '__m',
    connection,
    sessionId: 'sess-1',
    frame: { id: 'f-main', loaderId: 'doc-1', url: 'https://news.example/' },
    documentId: 'doc-1',
    contextId: 1,
  };
  const tab = { tab_id: 'tab-1', target_id: 'target-1', document_id: 'doc-1', url: 'https://news.example/' };
  const host = {
    protection: 'mask',
    generation: 1,
    tabs: new Map([[tab.tab_id, tab]]),
    scales: new Map([[tab.tab_id, 1]]),
    pageSize: () => ({ width: 1280, height: 800 }),
    timing: () => {},
    browser: {
      connection,
      sessionsByTarget: new Map([['target-1', 'sess-1']]),
      documentIdsByTarget: new Map([['target-1', 'doc-1']]),
      whenDocumentMoves: () => ({ promise: new Promise(() => {}), cancel: () => {} }),
      responseBodies: { settled: 1, read: async () => null, pendingUntil: () => 0, isPending: () => false, hasInFlight: () => false, forgetFonts: () => {} },
    },
  };
  const service = { host, streams: new Map(), require: () => stream };
  const mirror = new Mirror2(service);
  const stream = mirror.stream({ id: 'sub-1', tab_id: tab.tab_id });
  service.streams.set(stream.id, stream);
  stream.world = world;
  stream.policy = 'mask';
  stream.generation = 1;
  stream.document_id = 'doc-1';
  stream.issued = 5;
  stream.acked = 5;
  stream.bulkSeq = 0;
  stream.layoutKey = '1280x800#0';
  stream.viewportFirst = true;
  stream.sentScroll = [0, 0];
  stream.pageScroll = JSON.stringify([0, 0]);
  stream.title = 'News';
  stream.header = {
    snapshot_complete: 'true',
    snapshot_viewport_complete: 'true',
    font_failures: '[]',
    scroll: '[0,0]',
    focused: 'null',
    focus_visible: 'false',
    selection: 'null',
    fragment: 'null',
    page_wheel: 'false',
    media_playing: 'false',
  };
  stream.introduced = new Map();
  stream.identity = new Map();
  stream.lists = new Map();
  mirror.world = async () => world;
  mirror.syncScriptFonts = async () => false;
  mirror.protectTargets = async () => {};
  mirror.askWheelBackground = () => {};
  mirror.askWheel = async () => {};
  mirror.askBehindRead = () => {};
  mirror.prefetchSheets = () => {};
  mirror.sheetOps = async () => [];
  mirror.tiles = async () => [];
  mirror.fontSubsets = { subset: async body => body };
  mirror.wake = st => { st._wakes = (st._wakes ?? 0) + 1; };
  return { mirror, stream, world, tab };
}

test('Row 3090 (1): unanswered foreign Network.loadNetworkResource never stalls visible text past 300 ms and delivers bytes in background when ready', async () => {
  let resolveSlow;
  const slowDone = new Promise(r => { resolveSlow = r; });
  const { mirror, stream } = makeMirror({
    cachedImpl: async url => {
      if (url.includes('hung.foreign')) return slowDone;
      return null;
    },
  });

  let step = 0;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('drain') || expr.includes('waitDrain')) {
      step++;
      if (step === 1) {
        return emptyDelta({
          ops: [{ op: 'children', id: 'n2', children: ['n20'], nodes: [{ id: 'n20', kind: 'element', tag: 'img', parent: 'n2', res: 'r1' }] }],
          resources: [{ key: 'r1', kind: 'image', url: 'https://hung.foreign/slow.png' }],
          loaded: 2,
        });
      }
      return emptyDelta({ loaded: 2 });
    }
    if (expr.includes('loadedCount')) return 2;
    if (expr.includes('loaded()')) return ['r1'];
    if (expr.includes('nearImages')) return { all: ['r1'], near: [['r1', 300, 200, 60000]], hidden: [] };
    if (expr.includes('imagePixels')) return null;
    return null;
  };

  const t0 = Date.now();
  const p1 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: 5, wait_ms: 50 }, 'scope');
  const elapsed = Date.now() - t0;
  assert.ok(elapsed < 300, `visible DOM must ship within 300 ms even when foreign Network.loadNetworkResource hangs (took ${elapsed} ms)`);
  assert.ok(p1.ops?.some(op => op.op === 'children'), 'new visible DOM op must ship immediately');
  assert.equal(p1.resources?.length ?? 0, 0, 'hung resource must not be in packet 1');

  // Later the background fetch finishes -> wakes stream -> follow-up packet ships the image bytes.
  resolveSlow(PNG_1X1);
  await new Promise(r => setTimeout(r, 30));
  assert.ok((stream._wakes ?? 0) >= 1, 'completed background fetch must wake the stream');

  const p2 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: p1.sequence, wait_ms: 50 }, 'scope');
  assert.equal(p2.resources?.length, 1, 'follow-up packet must carry completed background resource');
  assert.equal(p2.resources[0].key, 'r1');
});

test('Row 3090 (2): failed fallback Network.loadNetworkResource is one-shot (bgFailed) and Page.getResourceTree is cached', async () => {
  let cachedCalls = 0;
  const resourceTreeCalls = { count: 0 };
  const { mirror, stream } = makeMirror({
    cachedImpl: async () => { cachedCalls++; return null; },
    resourceTreeCalls,
  });

  stream.resources.set('r1', { key: 'r1', kind: 'image', url: 'https://dead.foreign/fail.png', slot: 0, state: 'new', tries: 0 });
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('loadedCount')) return 1;
    if (expr.includes('loaded()')) return ['r1', 'r2'];
    if (expr.includes('nearImages')) return { all: ['r1', 'r2'], near: [['r1', 200, 100, 20000], ['r2', 200, 100, 19000]], hidden: [] };
    if (expr.includes('imagePixels')) return null;
    return null;
  };

  await mirror.materialize(stream.world, stream, null, 1, false);
  await new Promise(r => setTimeout(r, 30));
  assert.equal(cachedCalls, 1, 'background fetch attempted once');
  assert.equal(stream.resources.get('r1').state, 'failed', 'unanswered fallback must be marked failed after one attempt');

  // Even after new page loads increment loadedCount, bgFailed resource is NOT retried.
  stream.resources.set('r2', { key: 'r2', kind: 'image', url: 'https://other.foreign/a.png', slot: 0, state: 'new', tries: 0 });
  await mirror.materialize(stream.world, stream, null, 1, false);
  await new Promise(r => setTimeout(r, 20));
  assert.equal(cachedCalls, 2, 'r1 must not be re-fetched; only r2 attempted');
  assert.equal(resourceTreeCalls.count, 1, 'Page.getResourceTree must be cached across materialize calls with same loadedCount/frames/settled');
});

test('Row 3090 (3) Limit (a) FONT: NEW in-view content waits up to 100 ms for a font Chrome already shows, then ships without it', async () => {
  // 3a: Fast font (25 ms) -> rides in the SAME packet as the new DOM (no font jump).
  {
    const { mirror, stream } = makeMirror({
      cachedImpl: async () => { await new Promise(r => setTimeout(r, 25)); return WOFF2_STUB; },
    });
    mirror.evaluate = async (_w, expr) => {
      if (expr.includes('drain') || expr.includes('waitDrain')) {
        return emptyDelta({
          ops: [{ op: 'children', id: 'n2', children: ['n30'], nodes: [{ id: 'n30', kind: 'element', tag: 'h1', parent: 'n2' }] }],
          resources: [{ key: 'r10', kind: 'font', url: 'https://cdn.example/headline.woff2' }],
          loaded: 2,
        });
      }
      if (expr.includes('loadedCount')) return 2;
      if (expr.includes('loaded()')) return ['r10'];
      if (expr.includes('activeFontKeys')) return { active: ['r10'] };
      if (expr.includes('textCodePoints')) return [65, 66, 67];
      return null;
    };
    const t0 = Date.now();
    const pkt = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: 5, wait_ms: 50 }, 'scope');
    const dt = Date.now() - t0;
    assert.ok(dt < 180, `fast font packet took ${dt} ms`);
    assert.equal(pkt.resources?.length, 1, 'fast cached font (<=100 ms) must ship in the same packet as new in-view DOM');
    assert.equal(pkt.resources[0].key, 'r10');
    assert.equal(pkt.resources[0].mime_type, 'font/woff2');
  }

  // 3b: Slow font (1500 ms) -> DOM ships at ~100 ms WITHOUT it, font arrives later.
  {
    let releaseFont;
    const slowFont = new Promise(r => { releaseFont = r; });
    const { mirror, stream } = makeMirror({ cachedImpl: async () => slowFont });
    let step = 0;
    mirror.evaluate = async (_w, expr) => {
      if (expr.includes('drain') || expr.includes('waitDrain')) {
        step++;
        if (step === 1) {
          return emptyDelta({
            ops: [{ op: 'children', id: 'n2', children: ['n31'], nodes: [{ id: 'n31', kind: 'element', tag: 'h1', parent: 'n2' }] }],
            resources: [{ key: 'r11', kind: 'font', url: 'https://slow.foreign/late.woff2' }],
            loaded: 2,
          });
        }
        return emptyDelta({ loaded: 2 });
      }
      if (expr.includes('loadedCount')) return 2;
      if (expr.includes('loaded()')) return ['r11'];
      if (expr.includes('activeFontKeys')) return { active: ['r11'] };
      if (expr.includes('textCodePoints')) return [65, 66, 67];
      return null;
    };
    const t0 = Date.now();
    const p1 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: 5, wait_ms: 50 }, 'scope');
    const dt = Date.now() - t0;
    assert.ok(dt >= 85 && dt < 240, `slow font must cap wait around 100 ms (took ${dt} ms)`);
    assert.equal(p1.resources?.length ?? 0, 0, 'slow font (>100 ms) must not delay packet 1');
    releaseFont(WOFF2_STUB);
    await new Promise(r => setTimeout(r, 30));
    const p2 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: p1.sequence, wait_ms: 50 }, 'scope');
    assert.equal(p2.resources?.length, 1, 'slow font must still follow once ready');
    assert.equal(p2.resources[0].key, 'r11');
  }
});

test('Row 3090 (4) Limit (a) PICTURE: NEW in-view content waits up to 100 ms for a picture Chrome already shows, then ships without it', async () => {
  // 4a: Fast picture (25 ms) -> rides in the SAME packet as the new DOM (no empty box).
  {
    const { mirror, stream } = makeMirror({
      cachedImpl: async () => { await new Promise(r => setTimeout(r, 25)); return PNG_1X1; },
    });
    mirror.evaluate = async (_w, expr) => {
      if (expr.includes('drain') || expr.includes('waitDrain')) {
        return emptyDelta({
          ops: [{ op: 'children', id: 'n2', children: ['n40'], nodes: [{ id: 'n40', kind: 'element', tag: 'img', parent: 'n2', res: 'r20' }] }],
          resources: [{ key: 'r20', kind: 'image', url: 'https://cdn.example/hero.png' }],
          loaded: 2,
        });
      }
      if (expr.includes('loadedCount')) return 2;
      if (expr.includes('loaded()')) return ['r20'];
      if (expr.includes('nearImages')) return { all: ['r20'], near: [['r20', 400, 300, 120000]], hidden: [] };
      if (expr.includes('imagePixels')) return null;
      return null;
    };
    const t0 = Date.now();
    const pkt = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: 5, wait_ms: 50 }, 'scope');
    const dt = Date.now() - t0;
    assert.ok(dt < 180, `fast picture packet took ${dt} ms`);
    assert.equal(pkt.resources?.length, 1, 'fast cached in-view picture (<=100 ms) must ship in the same packet as new DOM');
    assert.equal(pkt.resources[0].key, 'r20');
    assert.equal(pkt.resources[0].mime_type, 'image/png');
  }

  // 4b: Slow picture (1500 ms) -> DOM ships at ~100 ms WITHOUT it, picture arrives later.
  {
    let releaseImg;
    const slowImg = new Promise(r => { releaseImg = r; });
    const { mirror, stream } = makeMirror({ cachedImpl: async () => slowImg });
    let step = 0;
    mirror.evaluate = async (_w, expr) => {
      if (expr.includes('drain') || expr.includes('waitDrain')) {
        step++;
        if (step === 1) {
          return emptyDelta({
            ops: [{ op: 'children', id: 'n2', children: ['n41'], nodes: [{ id: 'n41', kind: 'element', tag: 'img', parent: 'n2', res: 'r21' }] }],
            resources: [{ key: 'r21', kind: 'image', url: 'https://slow.foreign/late.png' }],
            loaded: 2,
          });
        }
        return emptyDelta({ loaded: 2 });
      }
      if (expr.includes('loadedCount')) return 2;
      if (expr.includes('loaded()')) return ['r21'];
      if (expr.includes('nearImages')) return { all: ['r21'], near: [['r21', 400, 300, 120000]], hidden: [] };
      if (expr.includes('imagePixels')) return null;
      return null;
    };
    const t0 = Date.now();
    const p1 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: 5, wait_ms: 50 }, 'scope');
    const dt = Date.now() - t0;
    assert.ok(dt >= 85 && dt < 240, `slow picture must cap wait around 100 ms (took ${dt} ms)`);
    assert.equal(p1.resources?.length ?? 0, 0, 'slow picture (>100 ms) must not delay packet 1');
    releaseImg(PNG_1X1);
    await new Promise(r => setTimeout(r, 30));
    const p2 = await mirror.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: p1.sequence, wait_ms: 50 }, 'scope');
    assert.equal(p2.resources?.length, 1, 'slow picture must still follow once ready');
    assert.equal(p2.resources[0].key, 'r21');
  }
});

test('Row 3090 (5) Limit (c): skip 0/1 px <img> strictly by layout size (never by URL/name) and never lose a lazy <img> that starts at 1 px and grows', async () => {
  const HTML = 'http://www.w3.org/1999/xhtml';
  const resizeObservers = [];
  const observedEls = new Set();

  class FakeResizeObserver {
    constructor(cb) { this.cb = cb; resizeObservers.push(this); }
    observe(el) { observedEls.add(el); }
    unobserve(el) { observedEls.delete(el); }
    disconnect() { observedEls.clear(); }
  }

  const baseStyle = {
    display: 'inline', visibility: 'visible', opacity: '1', float: 'none', position: 'static', transform: 'none',
    writingMode: 'horizontal-tb', fontFamily: 'sans-serif', marginTop: '0px', marginBottom: '0px', marginLeft: '0px', marginRight: '0px',
    paddingTop: '0px', paddingBottom: '0px', paddingLeft: '0px', paddingRight: '0px', borderTopWidth: '0px', borderBottomWidth: '0px',
    borderLeftWidth: '0px', borderRightWidth: '0px', boxSizing: 'content-box', overflowX: 'visible', overflowY: 'visible',
    backgroundImage: 'none', maskImage: 'none', webkitMaskImage: 'none', content: 'normal', listStyleImage: 'none',
    borderImageSource: 'none', filter: 'none', backdropFilter: 'none',
  };
  const makeEl = (tag, { attrs = {}, rect = { x: 0, y: 0, width: 100, height: 100 }, style = {}, complete = false, naturalWidth = 0, naturalHeight = 0 } = {}) => {
    const attrMap = new Map(Object.entries(attrs));
    const el = {
      nodeType: 1,
      namespaceURI: HTML,
      localName: tag,
      tagName: tag.toUpperCase(),
      baseURI: 'https://news.example/',
      isConnected: true,
      childNodes: [],
      children: [],
      get firstChild() { return this.childNodes[0] ?? null; },
      parentNode: null,
      parentElement: null,
      ownerDocument: null,
      complete,
      naturalWidth,
      naturalHeight,
      currentSrc: attrs.src || '',
      src: attrs.src || '',
      _rect: rect,
      style: { cssText: attrs.style ?? '' },
      _style: { ...baseStyle, width: `${rect.width}px`, height: `${rect.height}px`, ...style },
      getAttribute: name => (attrMap.has(name) ? attrMap.get(name) : null),
      setAttribute: (name, val) => { attrMap.set(name, String(val)); },
      hasAttribute: name => attrMap.has(name),
      getAttributeNames: () => [...attrMap.keys()],
      get attributes() { return [...attrMap.entries()].map(([name, value]) => ({ name, value })); },
      getBoundingClientRect: () => ({ ...el._rect, top: el._rect.y, left: el._rect.x, right: el._rect.x + el._rect.width, bottom: el._rect.y + el._rect.height }),
      getClientRects: () => (el._rect.width > 0 && el._rect.height > 0 ? [el.getBoundingClientRect()] : []),
      matches: () => false,
      closest: () => null,
      querySelectorAll: () => [],
      getRootNode: () => el.ownerDocument,
      addEventListener: () => {},
      removeEventListener: () => {},
    };
    return el;
  };

  const doc = {
    nodeType: 9,
    baseURI: 'https://news.example/',
    URL: 'https://news.example/',
    location: { href: 'https://news.example/', hash: '' },
    readyState: 'complete',
    compatMode: 'CSS1Compat',
    title: 'Test',
    hidden: false,
    childNodes: [],
    styleSheets: [],
    adoptedStyleSheets: [],
    fonts: { addEventListener: () => {}, removeEventListener: () => {}, [Symbol.iterator]: function* () {} },
    activeElement: null,
    fullscreenElement: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    querySelectorAll: () => [],
    getElementsByTagName: () => [],
    getSelection: () => null,
  };
  const html = makeEl('html', { rect: { x: 0, y: 0, width: 1280, height: 800 }, style: { display: 'block' } });
  const body = makeEl('body', { rect: { x: 0, y: 0, width: 1280, height: 800 }, style: { display: 'block' } });
  // (a) Normal-looking URL, 1x1 layout -> MUST be skipped.
  const imgTinyCss = makeEl('img', {
    attrs: { src: 'https://cdn.example/photo.jpg', style: 'width:1px;height:1px' },
    rect: { x: 0, y: 0, width: 1, height: 1 },
    style: { width: '1px', height: '1px' },
  });
  // (b) Explicit 0x0 tracking img -> MUST be skipped.
  const imgZero = makeEl('img', {
    attrs: { src: 'https://cdn.example/zero.gif', width: '0', height: '0' },
    rect: { x: 0, y: 0, width: 0, height: 0 },
    style: { width: '0px', height: '0px' },
  });
  // (c) Tracker-sounding URL, real visible 300x200 layout -> MUST NOT be skipped!
  const imgNamedPixelBig = makeEl('img', {
    attrs: { src: 'https://ads.tracker.example/1x1-pixel-beacon.gif' },
    rect: { x: 10, y: 10, width: 300, height: 200 },
    style: { width: '300px', height: '200px' },
  });
  // (d) Lazy img starting at 1x1 layout (e.g. 1x1 placeholder) -> initially skipped, then grows to 320x200 via ResizeObserver (NO attr change!) -> MUST NOT be lost!
  const imgLazyGrow = makeEl('img', {
    attrs: { src: 'https://cdn.example/lazy-hero.jpg', loading: 'lazy' },
    rect: { x: 10, y: 220, width: 1, height: 1 },
    style: { width: '1px', height: '1px' },
    complete: true,
    naturalWidth: 1,
    naturalHeight: 1,
  });

  doc.childNodes = [html]; doc.documentElement = html; doc.body = body;
  html.parentNode = doc; html.childNodes = [body]; html.children = [body]; html.ownerDocument = doc;
  body.parentNode = html; body.parentElement = html; body.ownerDocument = doc;
  body.childNodes = [imgTinyCss, imgZero, imgNamedPixelBig, imgLazyGrow];
  body.children = body.childNodes;
  for (const c of body.childNodes) { c.parentNode = body; c.parentElement = body; c.ownerDocument = doc; }

  const win = {
    document: doc,
    location: doc.location,
    innerWidth: 1280,
    innerHeight: 800,
    scrollX: 0,
    scrollY: 0,
    devicePixelRatio: 1,
    visualViewport: { scale: 1, width: 1280, height: 800, offsetTop: 0, offsetLeft: 0, addEventListener() {}, removeEventListener() {} },
    getComputedStyle: el => el._style ?? baseStyle,
    MutationObserver: class { observe() {} disconnect() {} takeRecords() { return []; } },
    PerformanceObserver: class { observe() {} disconnect() {} },
    ResizeObserver: FakeResizeObserver,
    AbortController,
    URL,
    NodeFilter: { SHOW_TEXT: 4, SHOW_ELEMENT: 1 },
    CSSRule: { STYLE_RULE: 1, IMPORT_RULE: 3, MEDIA_RULE: 4, FONT_FACE_RULE: 5, PAGE_RULE: 6, KEYFRAMES_RULE: 7, SUPPORTS_RULE: 12 },
    performance: { now: () => 1000, getEntriesByType: () => [] },
    addEventListener() {},
    removeEventListener() {},
    setTimeout, clearTimeout,
    matchMedia: () => ({ matches: false }),
    HTMLImageElement: function () {},
    HTMLCanvasElement: function () {},
    HTMLVideoElement: function () {},
    HTMLIFrameElement: function () {},
    ShadowRoot: function () {},
    Element: function () {},
    Node: { ELEMENT_NODE: 1, TEXT_NODE: 3, DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11 },
  };
  win.window = win; win.self = win; win.top = win; win.parent = win; doc.defaultView = win;
  const ctx = vm.createContext(win);
  vm.runInContext(mirror2ObserverExpression(), ctx);
  const obs = win.__charioxMirror2.get('r3090-limit-c');
  try {
    const snap = obs.snapshot([], {});
    const urls = new Set((snap.resources ?? []).map(r => r.url));
    assert.equal(urls.has('https://cdn.example/photo.jpg'), false, `1x1 CSS-sized image must be skipped by layout size (got: ${JSON.stringify([...urls])})`);
    assert.equal(urls.has('https://cdn.example/zero.gif'), false, '0x0 image must be skipped by layout size');
    assert.equal(urls.has('https://ads.tracker.example/1x1-pixel-beacon.gif'), true, `visible 300x200 image must NOT be skipped based on tracker-like URL/name (got: ${JSON.stringify([...urls])})`);
    assert.equal(urls.has('https://cdn.example/lazy-hero.jpg'), false, 'lazy image while 1x1 is initially skipped');
    assert.equal(observedEls.has(imgLazyGrow), true, 'skipped 1x1 image must be watched by ResizeObserver');

    // Now the lazy image grows to 320x200 in layout WITHOUT any attribute mutation!
    imgLazyGrow._rect = { x: 10, y: 220, width: 320, height: 200 };
    imgLazyGrow._style.width = '320px';
    imgLazyGrow._style.height = '200px';
    for (const ro of resizeObservers) ro.cb([{ target: imgLazyGrow, contentRect: { width: 320, height: 200 } }]);

    const delta = obs.drain();
    const deltaUrls = new Set((delta.resources ?? []).map(r => r.url));
    assert.equal(deltaUrls.has('https://cdn.example/lazy-hero.jpg'), true, 'lazy image that grew from 1x1 to 320x200 must emit its resource and never be lost');
    assert.ok(delta.ops.some(op => op.op === 'res'), 'delta must emit res op binding the grown lazy image');
  } finally {
    win.__charioxMirror2.drop('r3090-limit-c');
  }
});

test('Row 3090 (6): kernel scroll_to wakes parked stream for incomplete continuation and increments scrollEpoch', async () => {
  const { mirror, stream } = makeMirror({ cachedImpl: async () => null });
  stream.hasOpaque = false;
  stream.header.snapshot_complete = 'false';
  const prevEpoch = stream.scrollEpoch ?? 0;
  const woke = [];
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.scrollTo(')) return { pos: [0, 6000], clamped: [false, false] };
    if (expr.includes('.wake()')) { woke.push(expr); return true; }
    return {};
  };
  const resolved = await mirror.resolveInput(stream, { tab_id: 'tab-1', target_id: 'target-1', document_id: 'doc-1' }, { subscription_id: stream.id, sequence: 5, action: { kind: 'scroll_to', node_id: null, x: 0, y: 6000 } }, 'scope');
  await resolved.perform();
  assert.ok(woke.length >= 1, 'scroll_to must wake parked stream when snapshot_complete is false');
  assert.ok((stream.scrollEpoch ?? 0) > prevEpoch, 'scroll_to must advance scrollEpoch so nearImages re-evaluates');
});

test('Row 3090 (7): tiles() after input must not bump bgFetchEpoch or drop in-flight background fetches', async () => {
  let releaseBg;
  const pendingBg = new Promise(r => { releaseBg = r; });
  const { mirror, stream, world } = makeMirror({ cachedImpl: async () => pendingBg });
  const tab = { tab_id: 'tab-1', target_id: 'target-1', document_id: 'doc-1' };
  const entry = { key: 'r77', kind: 'image', url: 'https://slow.foreign/after-input.png' };
  stream.resources.set('r77', entry);

  mirror.startBackgroundCachedFetch(stream, world, entry, false, 0);
  const epochBefore = stream.bgFetchEpoch ?? 0;
  assert.equal(stream.bgFetchActive, 1, 'background fetch should be active');

  // Simulate user input marking tiles dirty, then running real Mirror2.prototype.tiles() on the live document.
  delete mirror.tiles;
  stream.tilesDirtyAt = Date.now() - 10;
  stream.inputAt = Date.now() - 10;
  const rgbaPng = encodePng(16, 16, Buffer.alloc(16 * 16 * 4, 200));
  mirror.opaqueBoxes = async () => [{ id: 'vid-1', box: [0, 0, 16, 16], kind: 'video', occluded: [] }];
  mirror.host.screenshot = async () => ({ data_base64: rgbaPng.toString('base64') });
  mirror.evaluate = async () => null;
  await mirror.tiles(world, tab, stream, false, true, false, true);

  assert.equal(stream.bgFetchEpoch ?? 0, epochBefore, 'tiles() after input must not bump bgFetchEpoch on live document');
  assert.equal(stream.bgFetchActive, 1, 'tiles() after input must not zero bgFetchActive while fetch is in flight');

  // Now the background fetch settles: it must land in entry.bgFetch.result (not be dropped by stale epoch).
  releaseBg(PNG_1X1);
  await new Promise(r => setTimeout(r, 25));
  assert.equal(stream.bgFetchActive, 0, 'bgFetchActive must decrement to 0 when fetch finishes');
  assert.equal(entry.bgFetch?.done, true, 'in-flight background fetch must settle and not be dropped after tiles()');
  assert.ok(Buffer.isBuffer(entry.bgFetch?.result?.body), 'settled background fetch must preserve fetched body');
});

test('Row 3090 (8): failed background fallback for an in-flight image must not block later responseBodies delivery', async () => {
  let cachedCalls = 0;
  let inFlight = true;
  let settledBody = null;
  const { mirror, stream, world } = makeMirror({
    cachedImpl: async () => { cachedCalls++; return null; },
  });
  mirror.resourceInFlight = () => inFlight;
  mirror.resourceBody = async () => settledBody;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.nearImages(')) return { near: [['r88', 300, 200, 60000]], all: ['r88'] };
    if (expr.includes('.loaded()')) return ['r88'];
    if (expr.includes('.imagePixels(')) return null;
    return 0;
  };
  mirror.resourceTree = async () => ({ frameTree: { frame: { id: 'f-1' }, resources: [], childFrames: [] } });
  const entry = { key: 'r88', kind: 'image', url: 'https://i.guim.co.uk/img/story.jpg', state: 'new', tries: 0, sent: false, slot: 0 };
  stream.resources.set('r88', entry);

  // First pass: body not in responseBodies yet while stillInFlight=true -> kicks off one background cached() fetch.
  const out1 = await mirror.materialize(world, stream, null, 1, false, true, 0);
  assert.equal(out1.length, 0);
  await new Promise(r => setTimeout(r, 25));
  assert.equal(cachedCalls, 1, 'cached() called once');
  assert.equal(entry.bgFailed, true, 'failed fallback marked bgFailed so cached() is never called again');
  assert.equal(entry.state, 'waiting', 'in-flight entry must stay waiting so responseBodies completion can still deliver it');

  // Now the real in-flight response settles into responseBodies -> materialize must deliver it without calling cached() again.
  inFlight = false;
  settledBody = PNG_1X1;
  mirror.host.browser.responseBodies.settled = 2;
  const out2 = await mirror.materialize(world, stream, null, 2, false, true, 0);
  assert.equal(cachedCalls, 1, 'must NEVER call cached() a second time');
  assert.equal(out2.length, 1, 'settled responseBodies image must be delivered');
  assert.equal(out2[0].key, 'r88');
});

test('Row 3090: a late fetch from the previous document cannot free a slot on the new page', async () => {
  let finishOld, finishNew;
  const oldBody = new Promise(resolve => { finishOld = resolve; });
  const newBody = new Promise(resolve => { finishNew = resolve; });
  const { mirror, stream, world } = makeMirror({ cachedImpl: url => url.endsWith('/old') ? oldBody : newBody });
  const start = key => {
    const entry = { key, kind: 'image', url: 'https://news.example/' + key };
    stream.resources.set(key, entry);
    mirror.startBackgroundCachedFetch(stream, stream.world, entry, false, 0);
    return entry.bgFetch?.promise;
  };
  const old = start('old');
  mirror.invalidate(stream);
  stream.world = { ...world, documentId: 'doc-2' };
  const current = Array.from({ length: 8 }, (_, i) => start('new' + i));
  assert.ok(current.every(Boolean));
  finishOld(PNG_1X1);
  await old;
  assert.equal(stream.bgFetchActive, 8);
  assert.equal(start('extra'), undefined);
  finishNew(PNG_1X1);
  await Promise.all(current);
  assert.equal(stream.bgFetchActive, 0);
});

test('Row 3090: a late failure cannot clear the replacement fetch for the same entry', async () => {
  let finishOld, finishNew;
  const oldBody = new Promise(resolve => { finishOld = resolve; });
  const newBody = new Promise(resolve => { finishNew = resolve; });
  const bodies = [oldBody, newBody];
  const { mirror, stream, world } = makeMirror({ cachedImpl: () => bodies.shift() });
  const entry = { key: 'r1', slot: 1, kind: 'image', url: 'https://news.example/image' };
  stream.resources.set(entry.key, entry);
  stream.frameSlots.set(1, { child: world });
  mirror.startBackgroundCachedFetch(stream, world, entry, false, 0);
  const old = entry.bgFetch;
  const replacement = { ...world, contextId: 2 };
  stream.frameSlots.set(1, { child: replacement });
  mirror.startBackgroundCachedFetch(stream, replacement, entry, false, 0);
  const current = entry.bgFetch;
  finishOld(null);
  await old.promise;
  assert.equal(stream.bgFetchActive, 1);
  assert.equal(entry.bgFetch, current);
  assert.ok(!entry.bgFailed);
  finishNew(PNG_1X1);
  await current.promise;
  assert.deepEqual(entry.bgFetch.result.body, PNG_1X1);
});
