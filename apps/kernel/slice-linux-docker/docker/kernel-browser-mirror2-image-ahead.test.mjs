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

test('materializeWorld prioritizes near > CSS > hidden > directional ahead, skips ahead during viewportOnly/recentInput, and flips direction on scrollDirY', async () => {
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR4nGNgAAIAAAUAAXpeqz8AAAAASUVORK5CYII=', 'base64');
  const calls = [];
  const world = { frame: { loaderId: 'D1' }, ref: 'm' };
  const stream = {
    tab_id: 't', wire: 2, world, issued: 1, acked: 1, resetAt: 1, document_id: 'D1',
    pageScroll: '[0,0]', scrollEpoch: 0, scrollDirY: 1, loadedCount: 1, movedAt: 0, inputAt: 0,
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
    if (expr === 'm.nearImages(800,2400,0)') return { near: [['rNear', 200, 200, 40000]], hidden: [['rHid', 100, 100, 0]], ahead: [['rAhead1', 200, 200, 0], ['rAheadUnloaded', 200, 200, 0], ['rAhead2', 200, 200, 0]], all: ['rNear', 'rHid', 'rAhead1', 'rAheadUnloaded', 'rAhead2', 'rFar', 'rUp'] };
    if (expr === 'm.nearImages(800,0,2400)') return { near: [['rNear', 200, 200, 40000]], hidden: [], ahead: [['rUp', 200, 200, 0]], all: ['rNear', 'rHid', 'rAhead1', 'rAheadUnloaded', 'rAhead2', 'rFar', 'rUp'] };
    return [];
  };

  const nearCalls = () => calls.filter(c => c.includes('.nearImages('));

  // 1. During recentInput, ahead is suppressed (passes nearImages(800)) and only near + css + hidden ship.
  stream.inputAt = Date.now();
  const due1 = [...stream.resources.values()];
  const out1 = await mirror.materializeWorld(world, due1, 0, 256 * 1024, stream);
  assert.deepEqual(out1.map(r => r.key), ['rNear', 'rCss', 'rHid'], 'recentInput must not spend budget on scroll-ahead images');
  assert.equal(nearCalls().at(-1), 'm.nearImages(800)');

  // 2. Once recentInput expires, stamp invalidates automatically and ready ahead images ship in order while unloaded stays waiting (no fetch) and far stays excluded.
  stream.inputAt = 0;
  const due2 = [...stream.resources.values()].filter(e => !e.sent);
  const out2 = await mirror.materializeWorld(world, due2, 0, 256 * 1024, stream);
  assert.deepEqual(out2.map(r => r.key), ['rAhead1', 'rAhead2'], 'ready scroll-ahead images ship in distance order without blocking on unloaded lazy images or shipping far images');
  assert.equal(stream.resources.get('rAheadUnloaded').state, 'waiting');
  assert.equal(stream.resources.get('rFar').sent, undefined);
  assert.equal(nearCalls().at(-1), 'm.nearImages(800,2400,0)');

  // 3. Reversing scrollDirY invalidates nearStamp and pre-warms above-viewport images.
  stream.scrollDirY = -1;
  const due3 = [...stream.resources.values()].filter(e => !e.sent);
  const out3 = await mirror.materializeWorld(world, due3, 0, 256 * 1024, stream);
  assert.deepEqual(out3.map(r => r.key), ['rUp'], 'reversing scroll direction invalidates nearStamp and pre-warms upward');
  assert.equal(nearCalls().at(-1), 'm.nearImages(800,0,2400)');
});

test('lazy <img srcset loading=lazy> with no src and empty currentSrc pre-registers Blink hostDpr candidate for response wakeup and scroll-ahead', () => {
  const mkEl = (tag, attrs = {}, rect = { x: 0, y: 0, width: 0, height: 0, top: 0, left: 0, right: 0, bottom: 0 }) => {
    const map = new Map(Object.entries(attrs));
    return {
      nodeType: 1,
      localName: tag,
      namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null,
      childNodes: [],
      isConnected: true,
      baseURI: 'https://example.test/',
      src: '',
      currentSrc: '',
      loading: attrs.loading ?? 'auto',
      complete: false,
      naturalWidth: 0,
      naturalHeight: 0,
      attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
      getAttribute: n => map.get(n) ?? null,
      hasAttribute: n => map.has(n),
      matches: () => false,
      addEventListener() {},
      removeEventListener() {},
      getBoundingClientRect: () => rect,
      getClientRects: () => (rect.width > 0 ? [rect] : []),
    };
  };
  const html = mkEl('html');
  const body = mkEl('body');
  const lazyShot = mkEl(
    'img',
    {
      loading: 'lazy',
      srcset: 'https://cdn.example.test/shot-378.jpg 1x, https://cdn.example.test/shot-756.jpg 2x',
    },
    { x: 10, y: 1800, width: 378, height: 284, left: 10, top: 1800, right: 388, bottom: 2084 },
  );
  html.childNodes.push(body);
  body.parentNode = html;
  body.childNodes.push(lazyShot);
  lazyShot.parentNode = body;
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'Shots', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => null, getElementsByTagName: () => [html, body, lazyShot],
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc;
  for (const n of [html, body, lazyShot]) n.ownerDocument = doc;
  const win = {
    document: doc,
    MutationObserver: class { observe() {} disconnect() {} },
    PerformanceObserver: class { observe() {} disconnect() {} },
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 900, innerHeight: 600, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL, setTimeout: () => 0, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  try {
    const snap = obs.snapshot([]);
    const reg = snap.resources.find(r => r.url === 'https://cdn.example.test/shot-378.jpg');
    assert.ok(reg, 'lazy srcset-only <img> must pre-register its hostDpr candidate URL even before Blink sets currentSrc');
    const view = obs.nearImages(800, 2400, 0);
    assert.deepEqual([...view.ahead].map(([key]) => key), [reg.key], 'pre-registered lazy srcset <img> appears in directional ahead tier');
  } finally {
    obs.dispose();
  }
});
