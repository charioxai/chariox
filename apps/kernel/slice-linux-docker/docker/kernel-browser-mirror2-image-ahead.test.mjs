// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { Mirror2 } from './kernel-browser-mirror2.mjs';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';

function makeObserverHarness(images) {
  const mkEl = (tag, attrs = {}, rect = { x: 0, y: 0, width: 0, height: 0, top: 0, left: 0, right: 0, bottom: 0 }, style = {}) => {
    const map = new Map(Object.entries(attrs));
    return {
      nodeType: 1,
      localName: tag,
      namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null,
      childNodes: [],
      isConnected: true,
      baseURI: 'https://example.test/',
      src: attrs.src ?? '',
      currentSrc: attrs.src ?? '',
      complete: true,
      naturalWidth: rect.width || 300,
      naturalHeight: rect.height || 200,
      attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
      getAttribute: n => map.get(n) ?? null,
      hasAttribute: n => map.has(n),
      matches: () => false,
      addEventListener() {},
      removeEventListener() {},
      getBoundingClientRect: () => rect,
      _style: {
        display: 'block', visibility: 'visible', opacity: '1', filter: 'none',
        transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal',
        contentVisibility: 'visible', fontFamily: 'sans-serif', ...style,
      },
    };
  };
  const html = mkEl('html');
  const body = mkEl('body');
  const imgs = images.map(spec => mkEl(
    'img',
    { src: spec.src },
    {
      x: spec.rect.left, y: spec.rect.top, width: spec.rect.width, height: spec.rect.height,
      left: spec.rect.left, top: spec.rect.top, right: spec.rect.left + spec.rect.width, bottom: spec.rect.top + spec.rect.height,
    },
    spec.style,
  ));
  html.childNodes.push(body);
  body.parentNode = html;
  for (const img of imgs) {
    body.childNodes.push(img);
    img.parentNode = body;
  }
  const doc = {
    nodeType: 9,
    documentElement: html,
    body,
    childNodes: [html],
    title: 'Gallery',
    readyState: 'complete',
    compatMode: 'CSS1Compat',
    baseURI: 'https://example.test/',
    location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [],
    adoptedStyleSheets: [],
    activeElement: body,
    getSelection: () => null,
    getElementsByTagName: () => [html, body, ...imgs],
    addEventListener() {},
    removeEventListener() {},
  };
  html.parentNode = doc;
  for (const n of [html, body, ...imgs]) n.ownerDocument = doc;
  const win = {
    document: doc,
    MutationObserver: class { observe() {} disconnect() {} },
    PerformanceObserver: class { observe() {} disconnect() {} },
    AbortController,
    Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1,
    innerWidth: 900,
    innerHeight: 600,
    scrollX: 0,
    scrollY: 0,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    getComputedStyle: el => el?._style ?? {
      display: 'block', visibility: 'visible', opacity: '1', filter: 'none',
      transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal',
      contentVisibility: 'visible', fontFamily: 'sans-serif',
    },
    addEventListener() {},
    removeEventListener() {},
    URL,
    setTimeout: () => 0,
    clearTimeout() {},
  };
  win.window = win;
  win.top = win;
  win.globalThis = win;
  doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);
  const keyByUrl = new Map(snap.resources.map(r => [r.url, r.key]));
  return { obs, keyByUrl, dispose: () => obs.dispose() };
}

test('nearImages returns directional scroll-ahead tier ordered by distance, excluding far/hidden/opposite-direction and deduplicating near', () => {
  const h = makeObserverHarness([
    { src: 'https://example.test/vis.jpg', rect: { left: 10, top: 100, width: 300, height: 200 } },
    { src: 'https://example.test/near.jpg', rect: { left: 10, top: 900, width: 300, height: 200 } },
    { src: 'https://example.test/ahead2.jpg', rect: { left: 10, top: 2600, width: 300, height: 200 } },
    { src: 'https://example.test/ahead1.jpg', rect: { left: 10, top: 1800, width: 300, height: 200 } },
    { src: 'https://example.test/vis.jpg', rect: { left: 10, top: 2000, width: 300, height: 200 } },
    { src: 'https://example.test/far.jpg', rect: { left: 10, top: 4500, width: 300, height: 200 } },
    { src: 'https://example.test/hid.jpg', rect: { left: 10, top: 1600, width: 300, height: 200 }, style: { opacity: '0' } },
    { src: 'https://example.test/above.jpg', rect: { left: 10, top: -1500, width: 300, height: 200 } },
  ]);
  try {
    const k = name => h.keyByUrl.get(`https://example.test/${name}.jpg`);

    const keys = list => [...(list ?? [])].map(([key]) => key);
    // Scrolling down: aheadBelow=2400, aheadAbove=0
    const down = h.obs.nearImages(800, 2400, 0);
    assert.deepEqual(keys(down.near), [k('vis'), k('near')]);
    assert.deepEqual(keys(down.ahead), [k('ahead1'), k('ahead2')], 'ahead includes visible below images in distance order, excludes dup/far/hidden/above');

    // Scrolling up: aheadBelow=0, aheadAbove=2400
    const up = h.obs.nearImages(800, 0, 2400);
    assert.deepEqual(keys(up.near), [k('vis'), k('near')]);
    assert.deepEqual(keys(up.ahead), [k('above')], 'scrolling up looks ahead above viewport only');

    // Viewport-only (margin=0, no ahead args)
    const vp = h.obs.nearImages(0);
    assert.deepEqual(keys(vp.near), [k('vis')]);
    assert.deepEqual(keys(vp.ahead), []);
  } finally {
    h.dispose();
  }
});

test('materializeWorld prioritizes near > CSS > hidden > idle-only directional ahead, caps ahead pieces/page budget, and flips direction on scrollDirY', async () => {
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR4nGNgAAIAAAUAAXpeqz8AAAAASUVORK5CYII=', 'base64');
  const calls = [];
  const world = { frame: { loaderId: 'D1' }, ref: 'm' };
  const stream = {
    tab_id: 't', wire: 2, world, issued: 1, acked: 1, resetAt: 1, document_id: 'D1',
    pageScroll: '[0,0]', scrollEpoch: 0, scrollDirY: 0, loadedCount: 1, movedAt: 0, inputAt: 0,
    inflightBulk: new Map(),
    resources: new Map([
      ['rNear', { key: 'rNear', url: 'https://x/near.png', kind: 'image', state: 'new', tries: 0 }],
      ['rCss', { key: 'rCss', url: 'https://x/css.png', kind: 'image', state: 'new', tries: 0 }],
      ['rHid', { key: 'rHid', url: 'https://x/hid.png', kind: 'image', state: 'new', tries: 0 }],
      ['rAhead1', { key: 'rAhead1', url: 'https://x/a1.png', kind: 'image', state: 'new', tries: 0 }],
      ['rAheadUnloaded', { key: 'rAheadUnloaded', url: 'https://x/unloaded.png', kind: 'image', state: 'new', tries: 0 }],
      ['rAhead2', { key: 'rAhead2', url: 'https://x/a2.png', kind: 'image', state: 'new', tries: 0 }],
      ['rFar', { key: 'rFar', url: 'https://x/far.png', kind: 'image', state: 'new', tries: 0 }],
      ['rUp', { key: 'rUp', url: 'https://x/up.png', kind: 'image', state: 'new', tries: 0 }],
    ]),
    frameSlots: new Map(),
  };
  const host = {
    tabs: new Map([['t', { tab_id: 't', target_id: 'T', document_id: 'D1' }]]),
    browser: { documentIdsByTarget: new Map([['T', 'D1']]) },
  };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.readSource = async (_page, entry) => entry.key === 'rAheadUnloaded'
    ? { body: undefined, pendingUntil: 0, provisional: false, provisionalSettled: 0 }
    : { body: png, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
  mirror.evaluate = async (_w, expr) => {
    calls.push(expr);
    if (expr === 'm.nearImages(0)') return { near: [['rNear', 200, 200, 40000]], hidden: [], ahead: [], all: ['rNear', 'rHid', 'rAhead1', 'rAheadUnloaded', 'rAhead2', 'rFar', 'rUp'] };
    if (expr === 'm.nearImages(800)') return { near: [['rNear', 200, 200, 40000]], hidden: [['rHid', 100, 100, 0]], ahead: [], all: ['rNear', 'rHid', 'rAhead1', 'rAheadUnloaded', 'rAhead2', 'rFar', 'rUp'] };
    if (expr === 'm.nearImages(800,1600,0)') return { near: [['rNear', 200, 200, 40000]], hidden: [['rHid', 100, 100, 0]], ahead: [['rAhead1', 200, 200, 0], ['rAheadUnloaded', 200, 200, 0], ['rAhead2', 200, 200, 0]], all: ['rNear', 'rHid', 'rAhead1', 'rAheadUnloaded', 'rAhead2', 'rFar', 'rUp'] };
    if (expr === 'm.nearImages(800,0,1600)') return { near: [['rNear', 200, 200, 40000]], hidden: [], ahead: [['rUp', 200, 200, 0]], all: ['rNear', 'rHid', 'rAhead1', 'rAheadUnloaded', 'rAhead2', 'rFar', 'rUp'] };
    return [];
  };

  const nearCalls = () => calls.filter(c => c.includes('.nearImages('));

  // 1. Before first scroll (scrollDirY === 0, movedAt === 0), ahead is disabled; only near + css + hidden ship.
  const out0 = await mirror.materializeWorld(world, [...stream.resources.values()], 0, 256 * 1024, stream);
  assert.deepEqual(out0.map(r => r.key), ['rNear', 'rCss', 'rHid'], 'no scroll-ahead before first scroll');
  assert.equal(nearCalls().at(-1), 'm.nearImages(800)');

  // 2. Active scroll + recentInput suppresses ahead.
  stream.scrollDirY = 1;
  stream.movedAt = Date.now();
  stream.inputAt = Date.now();
  const outRecent = await mirror.materializeWorld(world, [...stream.resources.values()].filter(e => !e.sent), 0, 256 * 1024, stream);
  assert.deepEqual(outRecent.map(r => r.key), [], 'recentInput must not spend budget on scroll-ahead images');
  assert.equal(nearCalls().at(-1), 'm.nearImages(800)');

  // 3. Active scroll + saturated inflight bytes (> pipeline/2 on fast link, or > 0 on slow link) suppresses ahead.
  stream.inputAt = 0;
  stream.inflightBulk.set(2, { bytes: 180 * 1024, sentAt: Date.now() });
  const outBusy = await mirror.materializeWorld(world, [...stream.resources.values()].filter(e => !e.sent), 0, 256 * 1024, stream);
  assert.deepEqual(outBusy.map(r => r.key), [], 'saturated inflight bulk bytes must suppress scroll-ahead on fast links');
  stream.inflightBulk.set(2, { bytes: 64 * 1024, sentAt: Date.now() });
  stream.ackRttMs = 400; // slow link still requires idle pipe (0 inflight)
  const outSlowBusy = await mirror.materializeWorld(world, [...stream.resources.values()].filter(e => !e.sent), 0, 256 * 1024, stream);
  assert.deepEqual(outSlowBusy.map(r => r.key), [], 'any inflight bulk bytes must suppress scroll-ahead on slow links');
  stream.ackRttMs = 0;
  stream.inflightBulk.clear();

  // 4. Stale scroll (scrolled > 4s ago) suppresses ahead.
  stream.movedAt = Date.now() - 5000;
  const outStale = await mirror.materializeWorld(world, [...stream.resources.values()].filter(e => !e.sent), 0, 256 * 1024, stream);
  assert.deepEqual(outStale.map(r => r.key), [], 'stale scroll window must stop scroll-ahead');

  // 5. Active recent scroll + idle pipe + all near images sent -> ships ready ahead images in order, skipping unloaded & far.
  stream.movedAt = Date.now() - 300;
  const out2 = await mirror.materializeWorld(world, [...stream.resources.values()].filter(e => !e.sent), 0, 256 * 1024, stream);
  assert.deepEqual(out2.map(r => r.key), ['rAhead1', 'rAhead2'], 'ready scroll-ahead images ship in distance order when pipe is idle');
  assert.equal(stream.resources.get('rAheadUnloaded').state, 'waiting');
  assert.equal(stream.resources.get('rFar').sent, undefined);
  assert.equal(nearCalls().at(-1), 'm.nearImages(800,1600,0)');

  // 6. Reversing scrollDirY invalidates nearStamp and pre-warms upward.
  stream.scrollDirY = -1;
  const out3 = await mirror.materializeWorld(world, [...stream.resources.values()].filter(e => !e.sent), 0, 256 * 1024, stream);
  assert.deepEqual(out3.map(r => r.key), ['rUp'], 'reversing scroll direction invalidates nearStamp and pre-warms upward');
  assert.equal(nearCalls().at(-1), 'm.nearImages(800,0,1600)');
});

test('ahead images yield whenever a visible near image is waiting, respect fast/slow piece caps, and share one fixed page byte cap across viewers', async () => {
  // Build a ~150KB PNG payload (base64 ~200KB > 160KB FAST_AHEAD_PACKET_BYTES > 48KB AHEAD_PACKET_BYTES)
  const bigPng = Buffer.concat([
    Buffer.from('89504e470d0a1a0a', 'hex'),
    Buffer.alloc(150 * 1024, 0x41),
  ]);
  const world = { frame: { loaderId: 'D1' }, ref: 'm' };
  const makeStream = (id) => ({
    id, tab_id: 't', wire: 2, world, issued: 1, acked: 1, resetAt: 1, document_id: 'D1',
    pageScroll: '[0,400]', scrollEpoch: 1, scrollDirY: 1, loadedCount: 1, movedAt: Date.now() - 300, inputAt: 0,
    inflightBulk: new Map(),
    resources: new Map([
      ['rNearWait', { key: 'rNearWait', url: 'https://x/wait.png', kind: 'image', state: 'waiting', tries: 0, triedAt: 1 }],
      ['rAheadBig', { key: 'rAheadBig', url: 'https://x/big.png', kind: 'image', state: 'new', tries: 0 }],
    ]),
    frameSlots: new Map(),
  });
  const s1 = makeStream('s1'), s2 = makeStream('s2'), sSlow = makeStream('sSlow');
  sSlow.ackRttMs = 400;
  const host = {
    tabs: new Map([['t', { tab_id: 't', target_id: 'T', document_id: 'D1' }]]),
    browser: { documentIdsByTarget: new Map([['T', 'D1']]) },
  };
  const mirror = new Mirror2({ host, require: () => s1, assertWebTab: () => {}, streams: new Map([['s1', s1], ['s2', s2], ['sSlow', sSlow]]) });
  mirror.readSource = async () => ({ body: bigPng, pendingUntil: 0, provisional: false, provisionalSettled: 0 });
  mirror.evaluate = async (_w, expr) => expr.includes('nearImages')
    ? { near: [['rNearWait', 400, 300, 120000]], hidden: [], ahead: [['rAheadBig', 400, 300, 0]], all: ['rNearWait', 'rAheadBig'] }
    : '<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300"/>';

  // 1. Even when rNearWait is not in `due` (triedAt === loadedCount), it is still waiting in view -> ZERO ahead!
  const outBlocked = await mirror.materializeWorld(world, [s1.resources.get('rAheadBig')], 0, 256 * 1024, s1);
  assert.deepEqual(outBlocked, [], 'waiting visible image must block speculative ahead bytes');

  // 2a. Slow links keep small <= 48 KB ahead pieces and 2 MB cap.
  sSlow.resources.get('rNearWait').state = 'ok';
  sSlow.resources.get('rNearWait').sent = true;
  sSlow.loadedCount = 2;
  const outSlowPiece = await mirror.materializeWorld(world, [sSlow.resources.get('rAheadBig')], 0, 128 * 1024, sSlow);
  assert.equal(outSlowPiece.length, 1);
  assert.ok(outSlowPiece[0].data_base64.length <= 48 * 1024, `expected slow <=48KB piece, got ${outSlowPiece[0].data_base64.length}`);

  // 2b. Fast links slice large ahead images to <= 160 KB (fitting 1-2 photos per RTT, not full 256 KB packet).
  s1.resources.get('rNearWait').state = 'ok';
  s1.resources.get('rNearWait').sent = true;
  s1.loadedCount = 2;
  const outPiece = await mirror.materializeWorld(world, [s1.resources.get('rAheadBig')], 0, 256 * 1024, s1);
  assert.equal(outPiece.length, 1);
  assert.equal(outPiece[0].key, 'rAheadBig');
  assert.ok(outPiece[0].data_base64.length <= 160 * 1024, `expected fast <=160KB piece, got ${outPiece[0].data_base64.length}`);
  assert.equal(s1.resources.get('rAheadBig').sent, false, 'large ahead image must slice rather than fill 256KB packet');

  // 3. Shared per-page cap across viewers: once page budget reaches 2MB slow link stops, and at 8MB fast link stops!
  mirror.recordAheadBytes(s1, 2 * 1024 * 1024);
  sSlow.loadedCount = 3;
  const outSlowCapped = await mirror.materializeWorld(world, [sSlow.resources.get('rAheadBig')], 0, 128 * 1024, sSlow);
  assert.deepEqual(outSlowCapped, [], 'slow link respects 2MB shared per-page ahead cap');
  mirror.recordAheadBytes(s1, 6 * 1024 * 1024);
  s2.resources.get('rNearWait').state = 'ok';
  s2.resources.get('rNearWait').sent = true;
  const outViewer2 = await mirror.materializeWorld(world, [s2.resources.get('rAheadBig')], 0, 256 * 1024, s2);
  assert.deepEqual(outViewer2, [], 'second viewer on same tab/document must respect shared 8MB fast per-page ahead byte cap');
});

test('slow links preview >32KB images during scroll up to 700ms, refine exact bytes when settled, and ship ahead images as previews only', async () => {
  // ~60KB PNG -> ~80KB base64: below 256KB fast-link threshold, above 32KB slow-link threshold.
  const medPng = Buffer.concat([
    Buffer.from('89504e470d0a1a0a', 'hex'),
    Buffer.alloc(60 * 1024, 0x42),
  ]);
  const world = { frame: { loaderId: 'D1' }, ref: 'm' };
  const makeStream = (ackRttMs) => ({
    tab_id: 't', wire: 2, world, issued: 1, acked: 1, resetAt: 1, document_id: 'D1',
    ackRttMs,
    pageScroll: '[0,400]', scrollEpoch: 1, scrollDirY: 1, loadedCount: 1, movedAt: Date.now() - 350, inputAt: 0,
    inflightBulk: new Map(),
    resources: new Map([
      ['rNear', { key: 'rNear', url: 'https://x/near.png', kind: 'image', state: 'new', tries: 0, sent: false }],
      ['rAhead', { key: 'rAhead', url: 'https://x/ahead.png', kind: 'image', state: 'new', tries: 0, sent: false }],
    ]),
    frameSlots: new Map(),
  });
  const host = {
    tabs: new Map([['t', { tab_id: 't', target_id: 'T', document_id: 'D1' }]]),
    browser: { documentIdsByTarget: new Map([['T', 'D1']]) },
  };

  // 1. Fast link (ackRttMs=20 < 180) at 350ms after scroll: NOT moving, 80KB < 256KB -> exact PNG ships directly.
  const fastStream = makeStream(20);
  const fastMirror = new Mirror2({ host, require: () => fastStream, assertWebTab: () => {}, streams: new Map([['s', fastStream]]) });
  fastMirror.readSource = async () => ({ body: medPng, pendingUntil: 0, provisional: false, provisionalSettled: 0 });
  fastMirror.evaluate = async (_w, expr) => expr.includes('nearImages')
    ? { near: [['rNear', 400, 300, 120000]], hidden: [], ahead: [['rAhead', 400, 300, 0]], all: ['rNear', 'rAhead'] }
    : '<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300"/>';
  const fastOut = await fastMirror.materializeWorld(world, [...fastStream.resources.values()], 0, 256 * 1024, fastStream);
  assert.equal(fastOut.length, 1);
  assert.equal(fastOut[0].key, 'rNear');
  assert.equal(fastOut[0].mime_type, 'image/png', 'fast link ships exact PNG directly for 80KB image');

  // 2. Slow link (ackRttMs=220 >= 180) at 350ms after scroll (< 700ms): near image ships compact SVG preview first!
  const slowStream = makeStream(220);
  const slowMirror = new Mirror2({ host, require: () => slowStream, assertWebTab: () => {}, streams: new Map([['s', slowStream]]) });
  slowMirror.readSource = async () => ({ body: medPng, pendingUntil: 0, provisional: false, provisionalSettled: 0 });
  slowMirror.evaluate = async (_w, expr) => expr.includes('nearImages')
    ? { near: [['rNear', 400, 300, 120000]], hidden: [], ahead: [['rAhead', 400, 300, 0]], all: ['rNear', 'rAhead'] }
    : '<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300"/>';

  const slowMovingOut = await slowMirror.materializeWorld(world, [...slowStream.resources.values()], 0, 128 * 1024, slowStream);
  assert.deepEqual(slowMovingOut.map(r => [r.key, r.mime_type]), [['rNear', 'image/svg+xml']], 'slow link sends preview for >32KB near image while scrolling');
  assert.equal(slowStream.resources.get('rNear').previewed, true);
  assert.equal(slowStream.resources.get('rNear').sent, false);

  // 3. While still scrolling (< 700ms) and near image is already previewed on idle pipe, ahead ships preview ONLY (never raw >32KB).
  slowStream.issued++;
  const slowAheadOut = await slowMirror.materializeWorld(world, [...slowStream.resources.values()].filter(e => !e.sent), 0, 128 * 1024, slowStream);
  assert.deepEqual(slowAheadOut.map(r => [r.key, r.mime_type]), [['rAhead', 'image/svg+xml']], 'slow link ships ahead image as lightweight preview only');
  assert.equal(slowStream.resources.get('rAhead').previewed, true);
  assert.equal(slowStream.resources.get('rAhead').sent, false);

  // 4. Once settled (>= 700ms after scroll), near image refines to exact PNG bytes while offscreen ahead stays preview-only (never clogs slow link).
  slowStream.movedAt = Date.now() - 800;
  slowStream.issued++;
  const slowSettledOut = await slowMirror.materializeWorld(world, [...slowStream.resources.values()].filter(e => !e.sent), 0, 128 * 1024, slowStream);
  assert.deepEqual(slowSettledOut.map(r => [r.key, r.mime_type]), [['rNear', 'image/png']], 'settled slow link refines near image to exact original bytes');
  assert.equal(slowStream.resources.get('rNear').sent, true);

  slowStream.issued++;
  const slowAfterSettled = await slowMirror.materializeWorld(world, [...slowStream.resources.values()].filter(e => !e.sent), 0, 128 * 1024, slowStream);
  assert.deepEqual(slowAfterSettled, [], 'already-previewed offscreen ahead image does not ship raw bytes on slow link until scrolled near');
});
