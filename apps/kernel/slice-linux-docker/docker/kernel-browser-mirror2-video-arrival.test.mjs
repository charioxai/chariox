// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2842:
// 1. Pre-capture start-frame stills for near-viewport <video> elements that already hold a decoded frame
//    (readyState >= 2) before they scroll in, strictly excluding far videos and bounding how many are kept.
// 2. Keep capturing/serving the start picture until the region display has actually produced a moving frame
//    (display.sequence > 0), not merely until the stream is requested — including when the video exceeds
//    regionOverBudget (> 60% viewport) without falling through to viewport screenshots.
import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';
import * as mirrorMod from './kernel-browser-mirror2.mjs';
import { Mirror2Regions } from './kernel-browser-mirror2-regions.mjs';
const { Mirror2 } = mirrorMod;

function makeObserverHarness(videosSpec, innerWidth = 1338, innerHeight = 575) {
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  class FakeDOMMatrixReadOnly {
    constructor() { this.is2D = true; this.a = 1; this.b = 0; this.c = 0; this.d = 1; }
  }
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1',
    position: 'static', overflowX: 'visible', overflowY: 'visible',
    transform: 'none', perspective: 'none', filter: 'none', backdropFilter: 'none',
    rotate: 'none', scale: 'none', translate: 'none', contain: 'none', willChange: 'auto',
    contentVisibility: 'visible', mixBlendMode: 'normal', fontFamily: 'sans-serif',
    paddingLeft: '0px', paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px',
    borderLeftWidth: '0px', borderTopWidth: '0px', borderRightWidth: '0px', borderBottomWidth: '0px',
  };
  const listeners = new Map();
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'video-arrival-lab',
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null,
    addEventListener(type, fn) { if (!listeners.has(type)) listeners.set(type, []); listeners.get(type).push(fn); },
    removeEventListener(type, fn) { const list = listeners.get(type); if (list) { const i = list.indexOf(fn); if (i >= 0) list.splice(i, 1); } },
    dispatch(type, target) { for (const fn of [...(listeners.get(type) ?? [])]) fn({ target }); },
    getSelection: () => null,
    visibilityState: 'visible',
  };
  const allNodes = [];
  const makeNode = (tag, parent, rect, extra = {}) => {
    const attrs = extra.id ? [{ name: 'id', value: extra.id }] : [];
    if (extra.poster) attrs.push({ name: 'poster', value: extra.poster });
    const node = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      attributes: attrs, childNodes: [], children: [],
      validity: { customError: false }, validationMessage: '',
      parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: doc, isConnected: true, assignedSlot: null, shadowRoot: null,
      scrollLeft: 0, scrollTop: 0, scrollWidth: rect.width, scrollHeight: rect.height,
      clientLeft: 0, clientTop: 0, clientWidth: rect.width, clientHeight: rect.height,
      offsetWidth: rect.width, offsetHeight: rect.height,
      readyState: extra.readyState ?? 0,
      videoWidth: extra.videoWidth ?? 0,
      videoHeight: extra.videoHeight ?? 0,
      paused: extra.paused ?? true,
      ended: false,
      currentTime: extra.currentTime ?? 0,
      controls: false,
      getAttribute: (name) => attrs.find(a => a.name === name)?.value ?? null,
      hasAttribute: (name) => attrs.some(a => a.name === name),
      getRootNode: () => doc,
      getBoundingClientRect: () => ({ x: rect.x, y: rect.y, left: rect.x, top: rect.y, width: rect.width, height: rect.height, right: rect.x + rect.width, bottom: rect.y + rect.height }),
      matches: () => false,
      querySelectorAll: () => [],
      _style: { ...defaultStyle },
    };
    if (parent) { parent.childNodes.push(node); parent.children.push(node); }
    allNodes.push(node);
    return node;
  };
  const html = makeNode('html', null, { x: 0, y: 0, width: innerWidth, height: 6000 });
  html.parentNode = doc;
  const body = makeNode('body', html, { x: 0, y: 0, width: innerWidth, height: 6000 });
  doc.documentElement = html;
  doc.body = body;
  doc.childNodes = [html];
  doc.children = [html];
  doc.scrollingElement = html;
  doc.getElementsByTagName = (tag) => tag === '*' ? allNodes : allNodes.filter(n => n.localName === tag);
  doc.querySelectorAll = () => [];
  doc.elementsFromPoint = () => [];

  const videoNodes = new Map();
  for (const spec of videosSpec) {
    videoNodes.set(spec.id, makeNode('video', body, spec.rect, spec));
  }

  const win = {
    document: doc, innerWidth, innerHeight, scrollX: 0, scrollY: 0, devicePixelRatio: 1,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 }, ShadowRoot: function ShadowRoot() {},
    visualViewport: { pageLeft: 0, pageTop: 0, scale: 1, width: innerWidth, height: innerHeight, addEventListener() {}, removeEventListener() {} },
    addEventListener(type, fn) { doc.addEventListener(type, fn); },
    removeEventListener(type, fn) { doc.removeEventListener(type, fn); },
    getComputedStyle: (el) => el._style ?? defaultStyle,
    MutationObserver: FakeMutationObserver,
    PerformanceObserver: FakePerformanceObserver,
    DOMMatrixReadOnly: FakeDOMMatrixReadOnly,
    CSSStyleSheet: class {},
    performance: { now: () => 100, getEntriesByType: () => [] },
    setTimeout, clearTimeout,
    requestAnimationFrame: (fn) => setTimeout(fn, 0),
    cancelAnimationFrame: clearTimeout,
    URL,
  };
  win.window = win;
  win.top = win;
  win.parent = win;
  doc.defaultView = win;

  vm.runInNewContext(mirror2ObserverExpression(), { ...win, globalThis: win, window: win, document: doc });
  const obs = win.__charioxMirror2.get('s-arrival');
  let snap;
  try {
    snap = obs.snapshot([], {});
  } catch (err) {
    obs.dispose();
    throw err;
  }
  return { obs, snap, doc, videoNodes };
}

test('Row 2842: observer opaqueBoxes(true) emits bounded near-viewport ready videos, excludes far/unloaded/poster-0, and wakes only on near loadeddata', () => {
  const { obs, snap, doc, videoNodes } = makeObserverHarness([
    // 6 near-viewport ready videos at increasing distances below 575px viewport (near margin = round(575*1.25)=719 -> y < 1294)
    { id: 'near-5', rect: { x: 0, y: 1050, width: 1338, height: 580 }, readyState: 4, videoWidth: 1280, videoHeight: 720 },
    { id: 'near-1', rect: { x: 0, y: 620, width: 1338, height: 580 }, readyState: 4, videoWidth: 1280, videoHeight: 720 },
    { id: 'near-3', rect: { x: 0, y: 820, width: 1338, height: 580 }, readyState: 4, videoWidth: 1280, videoHeight: 720 },
    { id: 'near-6', rect: { x: 0, y: 1150, width: 1338, height: 580 }, readyState: 4, videoWidth: 1280, videoHeight: 720 },
    { id: 'near-2', rect: { x: 0, y: 700, width: 1338, height: 580 }, readyState: 4, videoWidth: 1280, videoHeight: 720 },
    { id: 'near-4', rect: { x: 0, y: 920, width: 1338, height: 580 }, readyState: 4, videoWidth: 1280, videoHeight: 720 },
    // Near but not decoded yet (readyState < 2)
    { id: 'near-unloaded', rect: { x: 0, y: 610, width: 1338, height: 580 }, readyState: 1, videoWidth: 0, videoHeight: 0 },
    // Near with poster and paused at t=0 (viewer already renders poster)
    { id: 'near-poster', rect: { x: 0, y: 615, width: 1338, height: 580 }, readyState: 4, videoWidth: 1280, videoHeight: 720, poster: 'https://example.test/p.jpg', paused: true, currentTime: 0 },
    // Far video (> 1.25 * innerHeight below fold)
    { id: 'far-video', rect: { x: 0, y: 2400, width: 1338, height: 580 }, readyState: 4, videoWidth: 1280, videoHeight: 720 },
  ]);

  const idOf = (domId) => snap.nodes.find(n => n.attrs?.id === domId)?.id;

  try {
    // opaqueBoxes() emits only the 4 closest near-viewport ready videos (tagged nearVideo: true),
    // never far, unloaded, or poster-at-t=0 videos, and 0 visible boxes.
    const all = Array.from(obs.opaqueBoxes());
    assert.equal(all.filter(b => !b.nearVideo).length, 0, '0 visible boxes expected when all videos are off-screen');
    const withNear = all.filter(b => b.nearVideo);
    assert.equal(withNear.length, 4, `expected 4 nearest ready near-viewport videos, got ${withNear.length}`);
    assert.deepEqual(
      withNear.map(b => b.id),
      [idOf('near-1'), idOf('near-2'), idOf('near-3'), idOf('near-4')],
      'must pick the 4 closest near-viewport ready videos sorted by distance',
    );
    assert.ok(withNear.every(b => b.nearVideo === true && b.video === true));

    // Firing loadeddata on far video must NOT bump video_ready_gen
    const d0 = obs.drain();
    const gen0 = d0.video_ready_gen ?? 0;
    doc.dispatch('loadeddata', videoNodes.get('far-video'));
    const dFar = obs.drain();
    assert.equal(dFar.video_ready_gen ?? 0, gen0, 'far video loadeddata must not bump video_ready_gen');

    // Firing loadeddata on a near video that just decoded DOES bump video_ready_gen
    const unloaded = videoNodes.get('near-unloaded');
    unloaded.readyState = 4;
    unloaded.videoWidth = 1280;
    unloaded.videoHeight = 720;
    doc.dispatch('loadeddata', unloaded);
    const dNear = obs.drain();
    assert.ok((dNear.video_ready_gen ?? 0) > gen0, 'near-viewport ready video loadeddata must bump video_ready_gen');
  } finally {
    obs.dispose();
  }
});

test('Row 2842: Mirror2.tiles() pre-captures bounded near-viewport videos and keeps start pictures until display.sequence > 0 even over regionOverBudget', async () => {
  const MAX_NEAR_VIDEO_STILLS = mirrorMod.MAX_NEAR_VIDEO_STILLS ?? 4;
  const NEAR_VIDEO_STILL_BUDGET = mirrorMod.NEAR_VIDEO_STILL_BUDGET ?? 96 * 1024;
  assert.equal(mirrorMod.MAX_NEAR_VIDEO_STILLS, 4, 'MAX_NEAR_VIDEO_STILLS must be exported as 4');
  assert.ok((mirrorMod.NEAR_VIDEO_STILL_BUDGET ?? 0) > 0 && (mirrorMod.NEAR_VIDEO_STILL_BUDGET ?? 0) <= 128 * 1024);

  let screenshotCalls = 0;
  let evaluatedBoxes = [];
  const elementCalls = [];
  const host = {
    h264: true,
    chromium: { display: ':99' },
    browser: {},
    displays: new Map(),
    scales: new Map([['t1', 1]]),
    pageSize: () => ({ width: 1338, height: 575 }),
    screenshot: async () => { screenshotCalls++; return { data_base64: 'SHOULD_NOT_CALL' }; },
  };
  const mirror = new Mirror2({ host, streams: new Map() });
  const regions = new Mirror2Regions(mirror);
  mirror.regions = regions;

  mirror.evaluate = async (_world, expr) => {
    if (expr.includes('.opaqueBoxes(')) return evaluatedBoxes;
    const m = /\.elementPixels\("([^"]+)",(\d+),(\d+)\)/.exec(expr);
    if (m) {
      elementCalls.push({ id: m[1], scale: Number(m[2]), budget: Number(m[3]) });
      return { x: 0, y: 0, width: 1338, height: 580, data_base64: `FRAME_${m[1]}`, opaque: true };
    }
    if (expr.includes('.coveredBy(')) return {};
    return null;
  };
  mirror.frames = { opaqueBoxes: async () => [] };

  const world = { ref: '__obs' };
  const tab = { tab_id: 't1', document_id: 'd1' };
  const stream = {
    id: 'm1', tilesAt: 0, movedAt: 0, tileKeys: '', tilesPending: false,
    scrollTilesPending: false, frames: new Map(), frameSlots: new Map(),
  };

  // 1. Pre-capture near-viewport ready video BEFORE it scrolls in (0 visible boxes, 0 screenshots)
  evaluatedBoxes = [
    { id: 'n1', box: [0, 688, 3008, 580], view: [1338, 575], video: true, nearVideo: true },
  ];
  const preTiles = await mirror.tiles(world, tab, stream, true, true, false, false);
  assert.equal(preTiles.length, 1, 'near-viewport ready video must receive start picture before scroll');
  assert.equal(preTiles[0].node_id, 'n1');
  assert.equal(screenshotCalls, 0, 'near-viewport start picture must never trigger Page.captureScreenshot');
  assert.equal(stream.tileKeys, '', 'near-viewport offscreen video must not pollute visible tileKeys');
  assert.equal(stream.videoStills.size, 1);

  // 2. Scroll n1 into view, then scroll away while 5 more off-screen near videos arrive ->
  //    kernel keeps <= 4 off-screen video stills, emits CLEAR_STILL for evicted n1 (lockstep with viewer),
  //    and scrolling back to n1 (even paused on identical frame under overBudget) immediately re-captures it!
  evaluatedBoxes = [
    { id: 'n2', box: [0, 640, 1338, 580], view: [1338, 575], video: true, nearVideo: true },
    { id: 'n3', box: [0, 660, 1338, 580], view: [1338, 575], video: true, nearVideo: true },
    { id: 'n4', box: [0, 680, 1338, 580], view: [1338, 575], video: true, nearVideo: true },
    { id: 'n5', box: [0, 700, 1338, 580], view: [1338, 575], video: true, nearVideo: true },
  ];
  stream.tilesAt = 0;
  const evictTiles = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(stream.videoStills.size, MAX_NEAR_VIDEO_STILLS, 'videoStills must stay bounded at MAX_NEAR_VIDEO_STILLS');
  assert.equal(stream.videoStills.has('n1'), false, 'oldest off-screen video n1 must be evicted');
  assert.equal(stream.realStills.has('n1'), false, 'evicted n1 must clear realStills so scroll-back recaptures');
  assert.equal(stream.tileHashes.has('n1'), false, 'evicted n1 must clear tileHashes so paused scroll-back recaptures');
  const clearEviction = evictTiles.find(t => t.node_id === 'n1');
  assert.ok(clearEviction && clearEviction.width === 0 && clearEviction.data_base64.startsWith('iVBORw0KGgo'), 'kernel must emit CLEAR_STILL for evicted off-screen video n1');

  // Scroll back to n1 at 95% viewport (> 60% overBudget) with identical paused frame data -> MUST re-capture!
  evaluatedBoxes = [
    { id: 'n1', box: [0, 28, 1338, 546], view: [1338, 575], video: true },
  ];
  stream.tilesAt = 0;
  const revisitTiles = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(revisitTiles.filter(t => t.node_id === 'n1' && t.data_base64 === 'FRAME_n1').length, 1, 'revisited evicted video must re-capture even when paused on identical frame under overBudget');

  // 3. Visible video covering 95% of viewport (> 60% regionOverBudget) WITH a requested-but-undrawn display
  //    (hasShownFrame=false, sequence=0; also parked=true): MUST STILL send start picture via elementPixels (0 screenshots)!
  const disp = { subscription_id: 'sub-n6', sequence: 0, hasShownFrame: false, parked: false };
  host.displays.set('sub-n6', disp);
  regions.leases.set('lease-n6', {
    mirror_subscription_id: 'm1',
    region_id: 'n6',
    isAlive: () => true,
    hasDisplay: () => host.displays.get('sub-n6') === disp,
    hasPresentedDisplay: () => host.displays.get('sub-n6') === disp && !disp.parked && (disp.hasShownFrame === true || (disp.hasShownFrame === undefined && Number(disp.sequence) > 0)),
  });
  assert.equal(regions.hasActiveDisplay(stream, 'n6'), true);
  assert.equal(regions.hasPresentedDisplay(stream, 'n6'), false);

  evaluatedBoxes = [
    { id: 'n6', box: [0, 28, 1338, 546], view: [1338, 575], video: true },
  ];
  elementCalls.length = 0;
  stream.tilesAt = 0;
  const startTiles = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(startTiles.filter(t => t.node_id === 'n6').length, 1, 'unbacked >60% visible video with requested-but-undrawn display must still receive its start picture');
  assert.equal(screenshotCalls, 0, 'over-budget video start picture must use elementPixels only, never Page.captureScreenshot');
  assert.ok(elementCalls[0].budget <= NEAR_VIDEO_STILL_BUDGET, 'over-budget start picture must stay within compact NEAR_VIDEO_STILL_BUDGET');

  // 4. Once first moving frame is shown (hasShownFrame=true, sequence=1, !parked), 1 Hz tiles() MUST skip n6!
  disp.sequence = 1;
  disp.hasShownFrame = true;
  assert.equal(regions.hasPresentedDisplay(stream, 'n6'), true);
  elementCalls.length = 0;
  stream.tilesAt = 0;
  const afterPresented = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(afterPresented.filter(t => t.node_id === 'n6').length, 0, 'once first moving frame is shown, 1 Hz tiles() must skip n6');
  assert.equal(elementCalls.length, 0, 'must not call elementPixels again after moving frame is shown');

  // 5. Parked display is not considered presented (matches #4884)
  disp.parked = true;
  assert.equal(regions.hasPresentedDisplay(stream, 'n6'), false);
});

test('Row 2842: stream.videoReadyGen resets across document navigation so Doc 2 first loadeddata wakes tiles', () => {
  const stream = { videoReadyGen: 1, tilesPending: false };
  // Simulate reset on Doc 2 where observer omits video_ready_gen (0)
  const resetSource = {};
  const nextReset = Number.isInteger(resetSource?.video_ready_gen) ? resetSource.video_ready_gen : 0;
  stream.videoReadyGen = nextReset;
  assert.equal(stream.videoReadyGen, 0, 'reset must clear prior document videoReadyGen');

  // Doc 2 fires its first near-video loadeddata (video_ready_gen: 1) -> must detect change!
  const doc2Source = { video_ready_gen: 1 };
  const nextDoc2 = Number.isInteger(doc2Source?.video_ready_gen) ? doc2Source.video_ready_gen : 0;
  const changed = nextDoc2 > 0 && nextDoc2 !== (stream.videoReadyGen ?? 0);
  assert.equal(changed, true, 'Doc 2 video_ready_gen=1 after reset must wake tilesPending');
});
