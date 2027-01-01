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
import { decodePng, encodePng } from './kernel-browser-pixels.mjs';
const { Mirror2, MAX_NEAR_VIDEO_STILLS } = mirrorMod;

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
    scroll: [0, 7200],
    focused: null,
    selection: null,
    ops: [],
    resources: [],
    tiles,
  };
}

function makeObserverHarness(videosSpec, innerWidth = 1338, innerHeight = 575) {
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  class FakeDOMMatrixReadOnly {
    constructor() { this.is2D = true; this.a = 1; this.b = 0; this.c = 0; this.d = 1; }
  }
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1',
    position: 'static', zIndex: 'auto', overflowX: 'visible', overflowY: 'visible',
    transform: 'none', perspective: 'none', filter: 'none', backdropFilter: 'none',
    rotate: 'none', scale: 'none', translate: 'none', contain: 'none', willChange: 'auto',
    contentVisibility: 'visible', mixBlendMode: 'normal', fontFamily: 'sans-serif',
    clipPath: 'none', maskImage: 'none', webkitMaskImage: 'none',
    backgroundColor: 'rgba(0, 0, 0, 0)', backgroundImage: 'none', pointerEvents: 'auto', isolation: 'auto',
    borderTopLeftRadius: '0px', borderTopRightRadius: '0px', borderBottomRightRadius: '0px', borderBottomLeftRadius: '0px',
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
      contains: (other) => { for (let cur = other; cur; cur = cur.parentNode) if (cur === node) return true; return false; },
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
    let parent = body;
    for (const ancStyle of spec.ancestors ?? []) {
      const wrap = makeNode('div', parent, spec.rect, {});
      Object.assign(wrap._style, ancStyle);
      parent = wrap;
    }
    const vid = makeNode(spec.tag ?? 'video', parent, spec.rect, spec);
    if (spec.style) Object.assign(vid._style, spec.style);
    videoNodes.set(spec.id, vid);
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
  return { obs, snap, doc, body, makeNode, videoNodes };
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
  const validateMirror2Packet = await loadValidateMirror2Packet();
  const clearEviction = evictTiles.find(t => t.node_id === 'n1');
  assert.ok(clearEviction && clearEviction.width > 0 && clearEviction.height > 0 && clearEviction.data_base64.startsWith('iVBORw0KGgo'), 'kernel must emit positive-dimension CLEAR_STILL for evicted off-screen video n1');
  const prevRecords = new Map([
    ['n1', { id: 'n1', parent: 'n100', kind: 'tile', tag: 'video', size: [1338, 580] }],
    ['n2', { id: 'n2', parent: 'n100', kind: 'tile', tag: 'video', size: [1338, 580] }],
    ['n3', { id: 'n3', parent: 'n100', kind: 'tile', tag: 'video', size: [1338, 580] }],
    ['n4', { id: 'n4', parent: 'n100', kind: 'tile', tag: 'video', size: [1338, 580] }],
    ['n5', { id: 'n5', parent: 'n100', kind: 'tile', tag: 'video', size: [1338, 580] }],
  ]);
  assert.doesNotThrow(
    () => validateMirror2Packet(makeDeltaPacket(evictTiles), prevRecords),
    'eviction packet with CLEAR_STILL tile must pass viewer validateMirror2Packet',
  );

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
  assert.equal(screenshotCalls, 0, 'visible video start picture must use elementPixels only when readable, never Page.captureScreenshot');
  assert.ok(elementCalls[0].budget > 0 && elementCalls[0].budget <= 512 * 1024, 'visible hero video start picture stays within packet budget');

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

test('Row 3098 contract: every Mirror2.tiles() emission site (eviction, clear-still, elementPixels, nearVideo, screenshot crop) passes validateMirror2Packet across 0-sized boxes, removed/non-tile nodes, and >256 tiles', async () => {
  const validateMirror2Packet = await loadValidateMirror2Packet();
  const tinyPng = encodePng(40, 40, Buffer.alloc(40 * 40 * 4, 255));
  const host = {
    pageSize: () => ({ width: 1298, height: 634 }),
    scales: new Map([['t1', 1]]),
    displays: new Map(),
    timing: () => {},
    screenshot: async () => ({ data_base64: tinyPng }),
  };
  const mirror = new Mirror2({ host, service: { streams: new Map() } });
  mirror.regions = new Mirror2Regions(mirror);
  mirror.frames = { opaqueBoxes: async () => [] };

  let boxes = [];
  let elementPixelReply = () => null;
  mirror.evaluate = async (_world, expr) => {
    if (expr.includes('.opaqueBoxes(')) return boxes;
    if (expr.includes('.coveredBy(')) return {};
    if (expr.includes('.videoLayers(')) return [];
    const m = /\.elementPixels\("([^"]+)",(\d+),(\d+)\)/.exec(expr);
    if (m) return elementPixelReply(m[1]);
    return null;
  };

  const world = { ref: '__obs', connection: { send: async () => ({}) }, sessionId: 's1' };
  const tab = { tab_id: 't1', document_id: 'd1' };

  // Case 1: All 4 emission sites in one pass with 0-wide/0-high boxes, removed node, non-tile node, and valid tiles.
  const previous1 = new Map([
    ['n10', { id: 'n10', parent: 'n1', kind: 'tile', tag: 'canvas', size: [40, 40] }],
    ['n11', { id: 'n11', parent: 'n1', kind: 'tile', tag: 'canvas', size: [0, 40] }],
    ['n12', { id: 'n12', parent: 'n1', kind: 'tile', tag: 'canvas', size: [40, 0] }],
    ['n13', { id: 'n13', parent: 'n1', kind: 'tile', tag: 'video', size: [40, 40] }],
    ['n14', { id: 'n14', parent: 'n1', kind: 'tile', tag: 'video', size: [40, 40] }],
    ['n15', { id: 'n15', parent: 'n1', kind: 'element', tag: 'div' }],
    ['n16', { id: 'n16', parent: 'n1', kind: 'tile', tag: 'canvas', size: [40, 40] }],
    ['n17', { id: 'n17', parent: 'n1', kind: 'tile', tag: 'video', size: [40, 40] }],
    ['n18', { id: 'n18', parent: 'n1', kind: 'tile', tag: 'video', size: [40, 40] }],
    ['n20', { id: 'n20', parent: 'n1', kind: 'tile', tag: 'video', size: [40, 40] }],
    ['n21', { id: 'n21', parent: 'n1', kind: 'element', tag: 'div' }],
    ['n22', { id: 'n22', parent: 'n1', kind: 'tile', tag: 'video', size: [40, 40] }],
    ['n23', { id: 'n23', parent: 'n1', kind: 'tile', tag: 'video', size: [40, 40] }],
    ['n24', { id: 'n24', parent: 'n1', kind: 'tile', tag: 'video', size: [40, 40] }],
    ['n25', { id: 'n25', parent: 'n1', kind: 'tile', tag: 'video', size: [40, 40] }],
  ]);
  const regionRecords1 = new Map([...previous1.entries()].map(([k, v]) => [k, { kind: v.kind }]));
  const stream1 = {
    id: 'm1', tilesAt: 0, movedAt: 0, tileKeys: '', tilesPending: false,
    scrollTilesPending: false, frames: new Map(), frameSlots: new Map(),
    tileHashes: new Map([['n20', 'h20'], ['n21', 'h21'], ['n29', 'h29']]),
    realStills: new Set(['n20', 'n21', 'n29']),
    opaqueStills: new Set(['n20', 'n21', 'n29']),
    // n20 valid tile victim, n21 changed to element, n29 removed from regionRecords
    videoStills: new Set(['n20', 'n21', 'n29', 'n22', 'n23', 'n24', 'n25']),
    regionRecords: regionRecords1,
  };
  boxes = [
    // Site 3483 (own.clear distorted): valid box, 0-wide box with ink, 0-high box with ink
    { id: 'n10', box: [0, 0, 40, 40], view: [1298, 634], distorted: 'transform' },
    { id: 'n11', box: [0, 0, 0, 40], ink: [0, 0, 40, 40], view: [1298, 634], distorted: 'transform' },
    { id: 'n12', box: [0, 0, 40, 0], ink: [0, 0, 40, 40], view: [1298, 634], distorted: 'transform' },
    // Site 3484 (elementPixels visible): valid, 0-wide elementPixels reply, non-tile kind:element, removed node n99
    { id: 'n13', box: [0, 0, 40, 40], view: [1298, 634], video: true },
    { id: 'n14', box: [0, 0, 40, 40], view: [1298, 634], video: true },
    { id: 'n15', box: [0, 0, 40, 40], view: [1298, 634] },
    { id: 'n99', box: [0, 0, 40, 40], view: [1298, 634] },
    // Site 3587 (screenshot crop shots): valid canvas (own=null -> shots) + non-tile n15 already skipped
    { id: 'n16', box: [0, 0, 40, 40], view: [1298, 634] },
    // Site 3496 (pendingNear): valid near video n17 + 0-height elementPixels reply on n18
    { id: 'n17', box: [0, 700, 40, 40], view: [1298, 634], video: true, nearVideo: true },
    { id: 'n18', box: [0, 720, 40, 40], view: [1298, 634], video: true, nearVideo: true },
  ];
  elementPixelReply = id => {
    if (id === 'n10' || id === 'n11' || id === 'n12') return { clear: true, flat: true };
    if (id === 'n13' || id === 'n15' || id === 'n99' || id === 'n17') return { x: 0, y: 0, width: 40, height: 40, data_base64: 'AAAA', opaque: true };
    if (id === 'n14') return { x: 0, y: 0, width: 0, height: 40, data_base64: 'AAAA', opaque: true };
    if (id === 'n18') return { x: 0, y: 0, width: 40, height: 0, data_base64: 'AAAA', opaque: true };
    return null; // n16 falls through to screenshot crop (site 3587)
  };

  const tiles1 = await mirror.tiles(world, tab, stream1, false, true, false, true);
  assert.doesNotThrow(
    () => validateMirror2Packet(makeDeltaPacket(tiles1, 2), previous1),
    'all 4 emission sites must produce a packet accepted by viewer validateMirror2Packet',
  );
  const emittedIds1 = new Set(tiles1.map(t => t.node_id));
  assert.equal(emittedIds1.has('n10'), true, 'valid distorted clear still emitted');
  assert.equal(emittedIds1.has('n11'), false, '0-wide distorted clear still must not emit');
  assert.equal(emittedIds1.has('n12'), false, '0-high distorted clear still must not emit');
  assert.equal(emittedIds1.has('n13'), true, 'valid visible elementPixels emitted');
  assert.equal(emittedIds1.has('n14'), false, '0-wide elementPixels reply must not emit');
  assert.equal(emittedIds1.has('n15'), false, 'non-tile element must not emit');
  assert.equal(emittedIds1.has('n99'), false, 'removed element not in regionRecords must not emit');
  assert.equal(emittedIds1.has('n16'), true, 'valid screenshot crop tile emitted');
  assert.equal(emittedIds1.has('n17'), true, 'valid near-video elementPixels emitted');
  assert.equal(emittedIds1.has('n18'), false, '0-high near-video elementPixels must not emit');
  assert.equal(emittedIds1.has('n20'), true, 'valid evicted off-screen video emits 1x1 CLEAR_STILL');
  assert.equal(emittedIds1.has('n21'), false, 'non-tile evicted victim must not emit CLEAR_STILL');
  assert.equal(emittedIds1.has('n29'), false, 'removed evicted victim must not emit CLEAR_STILL');
  assert.equal(stream1.videoStills.has('n21'), false, 'non-tile victim still cleaned from videoStills');
  assert.equal(stream1.videoStills.has('n29'), false, 'removed victim still cleaned from videoStills');

  // Case 2: > 256 tiles at once (266 off-screen video evictions) -> capped at 256 per packet, remainder deferred to next packet, BOTH pass validateMirror2Packet!
  const previous2 = new Map();
  const regionRecords2 = new Map();
  const videoStills2 = new Set();
  for (let i = 1; i <= 270; i++) {
    const id = `n${i}`;
    previous2.set(id, { id, parent: 'n9999', kind: 'tile', tag: 'video', size: [40, 40] });
    regionRecords2.set(id, { kind: 'tile' });
    videoStills2.add(id);
  }
  const stream2 = {
    id: 'm2', tilesAt: 0, movedAt: 0, tileKeys: '', tilesPending: false,
    scrollTilesPending: false, frames: new Map(), frameSlots: new Map(),
    tileHashes: new Map(), realStills: new Set(), opaqueStills: new Set(),
    videoStills: videoStills2,
    regionRecords: regionRecords2,
  };
  boxes = [{ id: 'n270', box: [0, 0, 40, 40], view: [1298, 634], video: true }];
  elementPixelReply = () => ({ x: 0, y: 0, width: 40, height: 40, data_base64: 'AAAA', opaque: true });

  const batch1 = await mirror.tiles(world, tab, stream2, false, true, false, true);
  assert.ok(batch1.length <= 256, `packet tiles must stay <= 256, got ${batch1.length}`);
  assert.equal(stream2.tilesPending, true, 'overflow evictions must schedule next packet via tilesPending');
  assert.doesNotThrow(
    () => validateMirror2Packet(makeDeltaPacket(batch1, 2), previous2),
    'capped 256-tile first batch must pass validateMirror2Packet',
  );

  stream2.tilesAt = 0;
  const batch2 = await mirror.tiles(world, tab, stream2, false, true, false, true);
  assert.ok(batch2.length > 0 && batch2.length <= 256, `second batch must flush remaining evictions within <= 256, got ${batch2.length}`);
  assert.doesNotThrow(
    () => validateMirror2Packet(makeDeltaPacket(batch2, 3), previous2),
    'second eviction batch must pass validateMirror2Packet',
  );
  // 1 visible (n270) + MAX_NEAR_VIDEO_STILLS (4) off-screen left tracked
  assert.equal(stream2.videoStills.size, 1 + MAX_NEAR_VIDEO_STILLS);
});

test('Train 2 large-canvas guard: >60% viewport canvas with clear/null elementPixels never calls Page.captureScreenshot while >60% video/canvas own-pixel start pictures still emit', async () => {
  const { encodePng } = await import('./kernel-browser-pixels.mjs');
  const viewport = { width: 1298, height: 634 };
  let screenshotCalls = 0;
  let frameTick = 0;
  const host = {
    h264: true,
    chromium: { display: ':99' },
    browser: {},
    displays: new Map(),
    scales: new Map([['t1', 1]]),
    pageSize: () => viewport,
    screenshot: async (_tab, clip) => {
      screenshotCalls++;
      // Vary bytes per tick like a 60 fps animated WebGL page so tileHashes never dedupes repeated screenshots.
      const fill = (100 + frameTick * 17) & 255;
      return { data_base64: encodePng(clip.width, clip.height, Buffer.alloc(clip.width * clip.height * 4, fill)) };
    },
  };
  const mirror = new Mirror2({ host, streams: new Map() });
  mirror.regions = {
    hasActiveDisplay: () => false,
    hasPresentedDisplay: () => false,
  };
  mirror.frames = { opaqueBoxes: async () => [] };

  let boxes = [];
  let elementReply = () => null;
  const elementCalls = [];
  mirror.evaluate = async (_world, expr) => {
    if (expr.includes('.opaqueBoxes(')) return boxes;
    const m = /\.elementPixels\("([^"]+)",(\d+),(\d+)\)/.exec(expr);
    if (m) {
      elementCalls.push({ id: m[1], scale: Number(m[2]), budget: Number(m[3]) });
      return elementReply(m[1]);
    }
    if (expr.includes('.coveredBy(')) return {};
    return null;
  };

  const world = { ref: '__obs' };
  const tab = { tab_id: 't1', document_id: 'd1' };

  // 1. lenis.dev pattern: full-viewport WebGL <canvas> (>60% viewport) whose elementPixels reads { clear: true }
  //    across 3 ticks must NEVER fall through to whole-page Page.captureScreenshot (shots).
  const streamClear = {
    id: 'm-clear', tilesAt: 0, movedAt: 0, tileKeys: '', tilesPending: false,
    scrollTilesPending: false, frames: new Map(), frameSlots: new Map(),
  };
  boxes = [{ id: 'nCanvas', box: [0, 0, 1298, 634], view: [1298, 634], distorted: 'canvas' }];
  elementReply = () => ({ clear: true, flat: false });
  let clearTiles = 0;
  for (let tick = 0; tick < 3; tick++) {
    frameTick = tick;
    streamClear.tilesAt = 0;
    const tiles = await mirror.tiles(world, tab, streamClear, false, true, false, true);
    clearTiles += tiles.length;
  }
  assert.equal(screenshotCalls, 0, `expected 0 Page.captureScreenshot calls across 3 ticks for >60% clear canvas, got ${screenshotCalls}`);
  assert.equal(clearTiles, 0, `expected 0 whole-page screenshot tiles across 3 ticks for >60% clear canvas, got ${clearTiles}`);

  // 2. Row 2961 (#4884) case: >60% viewport <video> whose elementPixels returns its own pixels
  //    still emits ONE compact start picture (<= NEAR_VIDEO_STILL_BUDGET) with 0 whole-page screenshots,
  //    and does not re-capture once realStills holds it.
  elementCalls.length = 0;
  const streamVideo = {
    id: 'm-video', tilesAt: 0, movedAt: 0, tileKeys: '', tilesPending: false,
    scrollTilesPending: false, frames: new Map(), frameSlots: new Map(),
  };
  boxes = [{ id: 'nHeroVideo', box: [0, 0, 1298, 580], view: [1298, 634], video: true }];
  elementReply = id => ({ x: 0, y: 0, width: 1298, height: 580, data_base64: `OWN_${id}_${frameTick}`, opaque: true });
  frameTick = 1;
  const videoStart = await mirror.tiles(world, tab, streamVideo, false, true, false, true);
  assert.equal(videoStart.length, 1, 'Row 2961: >60% video must still emit its own-pixel start picture');
  assert.equal(videoStart[0].node_id, 'nHeroVideo');
  assert.ok(elementCalls[0].budget <= mirrorMod.NEAR_VIDEO_STILL_BUDGET, 'start picture must use compact NEAR_VIDEO_STILL_BUDGET');
  assert.equal(screenshotCalls, 0, 'own-pixel video start picture must not call Page.captureScreenshot');

  frameTick = 2;
  streamVideo.tilesAt = 0;
  const videoSecond = await mirror.tiles(world, tab, streamVideo, false, true, false, true);
  assert.equal(videoSecond.length, 0, 'over-budget video start picture is one-shot once realStills holds it');
  assert.equal(screenshotCalls, 0);

  // 3. >60% readable <canvas> that DOES return its own non-clear pixels emits ONE compact start picture with 0 screenshots.
  elementCalls.length = 0;
  const streamReadable = {
    id: 'm-readable-canvas', tilesAt: 0, movedAt: 0, tileKeys: '', tilesPending: false,
    scrollTilesPending: false, frames: new Map(), frameSlots: new Map(),
  };
  boxes = [{ id: 'nCanvas2d', box: [0, 0, 1298, 600], view: [1298, 634] }];
  frameTick = 3;
  const canvasStart = await mirror.tiles(world, tab, streamReadable, false, true, false, true);
  assert.equal(canvasStart.length, 1, '>60% canvas returning own pixels gets one compact start picture');
  assert.equal(canvasStart[0].node_id, 'nCanvas2d');
  assert.ok(elementCalls[0].budget <= mirrorMod.NEAR_VIDEO_STILL_BUDGET);
  assert.equal(screenshotCalls, 0);

  frameTick = 4;
  streamReadable.tilesAt = 0;
  const canvasSecond = await mirror.tiles(world, tab, streamReadable, false, true, false, true);
  assert.equal(canvasSecond.length, 0, 'over-budget canvas start picture is one-shot once realStills holds it');
  assert.equal(screenshotCalls, 0);
});

test('PR #4889 P2: video_ready_gen wakes credit build before and inside long-poll wait to pre-capture near-viewport video still', async () => {
  const policy = { targets: [] };
  const tab = { tab_id: 't1', target_id: 'T1', document_id: 'D1' };
  const connection = { isOpen: () => true };
  const world = { connection, sessionId: 'S1', frame: { loaderId: 'D1' }, ref: 'm' };
  const stream = {
    id: 's1', fontRequirements: true, tab_id: 't1', world, issued: 0, document_id: 'D1',
    policy, fallback: null, header: {}, resources: new Map(), attrSequence: new Map(),
    ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0,
    tileKeys: '', hurry: 0,
  };
  const host = {
    h264: true,
    chromium: { display: ':99' },
    protection: policy,
    generation: 1,
    pageSize: () => ({ width: 1298, height: 634 }),
    scales: new Map([['t1', 1]]),
    displays: new Map(),
    tabs: new Map([['t1', tab]]),
    displayTarget: async () => tab,
    browser: {
      connection,
      documentIdsByTarget: new Map([['T1', 'D1']]),
      sessionsByTarget: new Map([['T1', 'S1']]),
    },
  };
  const mirror = new Mirror2({ host, assertWebTab() {}, require: () => stream, streams: new Map([['s1', stream]]) });
  mirror.world = async () => world;
  mirror.frames = {
    attach: async () => ({ records: [], ops: [], opaque: [] }),
    drain: async () => ({ ops: [], resources: [], changed: [] }),
    opaqueBoxes: async () => [],
    project: (_stream, source) => source,
  };
  mirror.sheetOps = async () => [];
  mirror.materialize = async () => [];
  mirror.refreshFonts = async () => {};
  mirror.syncScriptFonts = async () => {};
  mirror.askWheel = async () => {};
  mirror.encode = async (_stream, packet) => packet;

  let videoReadyGen = 0;
  let nearReady = false;
  let waitDrainCalls = 0;
  let releaseWaitDrain = null;
  const baseState = () => ({
    ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0],
    focused: null, focus_visible: false, selection: null, fragment: null,
    opaque: true, opaque_count: 1, pressed: 0, snapshot_complete: true,
    loaded: 1, media_playing: false,
    ...(videoReadyGen > 0 ? { video_ready_gen: videoReadyGen } : {}),
  });
  const nodes = [
    { id: 'n1', parent: null, kind: 'document' },
    { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
    { id: 'n3', parent: 'n2', kind: 'element', tag: 'body' },
    { id: 'n4', parent: 'n3', kind: 'tile', tag: 'video', size: [1298, 580] },
    { id: 'n5', parent: 'n3', kind: 'tile', tag: 'video', size: [1298, 580] },
  ];

  mirror.evaluate = async (_world, expr) => {
    if (expr.endsWith('.snapshot()')) return { ...baseState(), nodes, root: 'n1' };
    if (expr.includes('.waitDrain(')) {
      waitDrainCalls += 1;
      return await new Promise(resolve => { releaseWaitDrain = () => resolve(baseState()); });
    }
    if (expr.includes('.drain(')) return baseState();
    if (expr.includes('.opaqueBoxes(')) {
      const boxes = [];
      if (nearReady) boxes.push({ id: 'n4', box: [0, 700, 1298, 580], view: [1298, 634], video: true, nearVideo: true });
      if (videoReadyGen >= 2) boxes.push({ id: 'n5', box: [0, 760, 1298, 580], view: [1298, 634], video: true, nearVideo: true });
      return boxes;
    }
    const m = /\.elementPixels\("([^"]+)"/.exec(expr);
    if (m) {
      return { x: 0, y: 0, width: 1298, height: 580, data_base64: `STILL_${m[1]}_GEN_${videoReadyGen}`, opaque: true };
    }
    if (expr.includes('.coveredBy(')) return {};
    return null;
  };

  // Initial settled snapshot: video n4 is unloaded so tileKeys is empty and no tiles emit.
  const first = await mirror.packet(stream, { subscription_id: 's1', generation: 1, after_sequence: 0 }, 'scope', undefined, Date.now() + 4000);
  assert.equal(first.reset, true);
  assert.equal(first.tiles, undefined);
  assert.equal(stream.tileKeys, '');
  assert.equal(stream.videoReadyGen, 0);

  // Case A (inside long-poll wait): settled page parks in waitDrain; loadeddata fires and bumps ONLY video_ready_gen ->
  // credit MUST exit long-poll immediately (not wait out 4000ms deadline) and pre-capture n4's start picture!
  const startedA = Date.now();
  const pendingA = mirror.packet(stream, { subscription_id: 's1', generation: 1, after_sequence: 1, wait_ms: 4000 }, 'scope', undefined, startedA + 4000);
  for (let i = 0; i < 20 && !releaseWaitDrain; i++) await new Promise(r => setTimeout(r, 5));
  assert.equal(waitDrainCalls, 1, 'settled credit should park in waitDrain');
  videoReadyGen = 1;
  nearReady = true;
  releaseWaitDrain();
  releaseWaitDrain = null;

  const pktA = await Promise.race([
    pendingA,
    new Promise((_, reject) => setTimeout(() => reject(new Error('timed out waiting for video_ready_gen wake inside long-poll')), 500)),
  ]).finally(() => { releaseWaitDrain?.(); });
  assert.equal(pktA.sequence, 2);
  assert.equal(stream.videoReadyGen, 1);
  assert.equal(pktA.tiles?.length, 1, 'must pre-capture near-viewport video still immediately on video_ready_gen wake');
  assert.equal(pktA.tiles[0].node_id, 'n4');
  assert.equal(pktA.tiles[0].data_base64, 'STILL_n4_GEN_1');

  // Case B (before entering long-poll wait): drain() already returns video_ready_gen=2 with empty DOM when n5 decodes ->
  // credit MUST NOT enter waitDrain at all and MUST pre-capture n5's start picture immediately!
  videoReadyGen = 2;
  const pktB = await Promise.race([
    mirror.packet(stream, { subscription_id: 's1', generation: 1, after_sequence: 2, wait_ms: 4000 }, 'scope', undefined, Date.now() + 4000),
    new Promise((_, reject) => setTimeout(() => reject(new Error('timed out waiting for pre-loop video_ready_gen')), 500)),
  ]);
  assert.equal(waitDrainCalls, 1, 'pre-loop video_ready_gen change must bypass waitDrain completely');
  assert.equal(pktB.sequence, 3);
  assert.equal(stream.videoReadyGen, 2);
  assert.equal(pktB.tiles?.length, 1);
  assert.equal(pktB.tiles[0].node_id, 'n5');
  assert.equal(pktB.tiles[0].data_base64, 'STILL_n5_GEN_2');
});

test('drop-shadow-only filter marks video as drop_shadow(_ancestor) with video:true while real filters/opacity/scale keep blocking fallback stills', () => {
  const { obs, snap } = makeObserverHarness([
    {
      id: 'vid-ds-anc',
      rect: { x: 40, y: 40, width: 711, height: 400 },
      readyState: 4, videoWidth: 1080, videoHeight: 675,
      ancestors: [{ filter: 'drop-shadow(rgba(0, 0, 0, 0.1) 0px 16px 32px)' }],
    },
    {
      id: 'vid-ds-self',
      rect: { x: 40, y: 40, width: 320, height: 180 },
      readyState: 4, videoWidth: 640, videoHeight: 360,
      style: { filter: 'drop-shadow(0px 4px 8px rgb(0, 0, 0)) drop-shadow(0px 1px 2px rgba(0, 0, 0, 0.2))' },
    },
    {
      id: 'vid-blur',
      rect: { x: 40, y: 40, width: 320, height: 180 },
      readyState: 4, videoWidth: 640, videoHeight: 360,
      ancestors: [{ filter: 'blur(4px)' }],
    },
    {
      id: 'vid-mixed-filter',
      rect: { x: 40, y: 40, width: 320, height: 180 },
      readyState: 4, videoWidth: 640, videoHeight: 360,
      ancestors: [{ filter: 'drop-shadow(0px 4px 8px black) brightness(0.8)' }],
    },
    {
      id: 'vid-url-filter',
      rect: { x: 40, y: 40, width: 320, height: 180 },
      readyState: 4, videoWidth: 640, videoHeight: 360,
      ancestors: [{ filter: 'url(#shadow)' }],
    },
    {
      id: 'vid-ds-plus-opacity',
      rect: { x: 40, y: 40, width: 320, height: 180 },
      readyState: 4, videoWidth: 640, videoHeight: 360,
      ancestors: [{ opacity: '0.5' }, { filter: 'drop-shadow(0px 8px 16px rgba(0, 0, 0, 0.2))' }],
    },
    {
      id: 'vid-ds-plus-scale',
      rect: { x: 40, y: 40, width: 320, height: 180 },
      readyState: 4, videoWidth: 640, videoHeight: 360,
      ancestors: [{ scale: '1.2' }, { filter: 'drop-shadow(0px 8px 16px rgba(0, 0, 0, 0.2))' }],
    },
  ]);

  const idOf = domId => snap.nodes.find(n => n.attrs?.id === domId)?.id;
  try {
    const boxes = new Map(Array.from(obs.opaqueBoxes()).map(b => [b.id, b]));

    const dsAnc = boxes.get(idOf('vid-ds-anc'));
    assert.equal(dsAnc?.distorted, 'drop_shadow_ancestor');
    assert.equal(dsAnc?.video, true, 'pure drop-shadow ancestor video keeps video:true for fallback still');
    assert.equal(obs.regionShape(idOf('vid-ds-anc')).distorted, 'drop_shadow_ancestor', 'regionShape stays truthy/composited');

    const dsSelf = boxes.get(idOf('vid-ds-self'));
    assert.equal(dsSelf?.distorted, 'drop_shadow');
    assert.equal(dsSelf?.video, true);

    const blur = boxes.get(idOf('vid-blur'));
    assert.equal(blur?.distorted, 'filter_ancestor');
    assert.equal(blur?.video, undefined);

    const mixed = boxes.get(idOf('vid-mixed-filter'));
    assert.equal(mixed?.distorted, 'filter_ancestor');
    assert.equal(mixed?.video, undefined);

    const urlFx = boxes.get(idOf('vid-url-filter'));
    assert.equal(urlFx?.distorted, 'filter_ancestor');
    assert.equal(urlFx?.video, undefined);

    const dsOpacity = boxes.get(idOf('vid-ds-plus-opacity'));
    assert.equal(dsOpacity?.distorted, 'opacity_ancestor', 'outer opacity must override inner drop-shadow');
    assert.equal(dsOpacity?.video, undefined);

    const dsScale = boxes.get(idOf('vid-ds-plus-scale'));
    assert.equal(dsScale?.distorted, 'scale_ancestor', 'outer scale must override inner drop-shadow');
    assert.equal(dsScale?.video, undefined);
  } finally {
    obs.dispose();
  }
});

test('drop-shadow paired with clip-path or border-radius stays distorted as filter(_ancestor) and disables video fallback stills', () => {
  const { obs, snap } = makeObserverHarness([
    {
      id: 'vid-ds-rounded-self',
      rect: { x: 40, y: 40, width: 320, height: 180 },
      readyState: 4, videoWidth: 640, videoHeight: 360,
      ancestors: [{ filter: 'drop-shadow(0px 8px 16px rgba(0, 0, 0, 0.2))' }],
      style: { borderTopLeftRadius: '16px', borderTopRightRadius: '16px', borderBottomRightRadius: '16px', borderBottomLeftRadius: '16px' },
    },
    {
      id: 'vid-ds-rounded-parent',
      rect: { x: 40, y: 40, width: 320, height: 180 },
      readyState: 4, videoWidth: 640, videoHeight: 360,
      ancestors: [{ filter: 'drop-shadow(0px 8px 16px rgba(0, 0, 0, 0.2))', overflowX: 'hidden', overflowY: 'hidden', borderTopLeftRadius: '12px' }],
    },
    {
      id: 'vid-ds-clip-parent',
      rect: { x: 40, y: 40, width: 320, height: 180 },
      readyState: 4, videoWidth: 640, videoHeight: 360,
      ancestors: [{ filter: 'drop-shadow(0px 8px 16px rgba(0, 0, 0, 0.2))', clipPath: 'inset(0px round 16px)' }],
    },
    {
      id: 'vid-ds-clip-self',
      rect: { x: 40, y: 40, width: 320, height: 180 },
      readyState: 4, videoWidth: 640, videoHeight: 360,
      style: { filter: 'drop-shadow(0px 8px 16px rgba(0, 0, 0, 0.2))', clipPath: 'circle(50%)' },
    },
    {
      id: 'vid-plain-rounded',
      rect: { x: 40, y: 40, width: 320, height: 180 },
      readyState: 4, videoWidth: 640, videoHeight: 360,
      style: { borderTopLeftRadius: '16px' },
    },
  ]);

  const idOf = domId => snap.nodes.find(n => n.attrs?.id === domId)?.id;
  try {
    const boxes = new Map(Array.from(obs.opaqueBoxes()).map(b => [b.id, b]));

    assert.equal(boxes.get(idOf('vid-ds-rounded-self'))?.distorted, 'filter_ancestor');
    assert.equal(boxes.get(idOf('vid-ds-rounded-self'))?.video, undefined);

    assert.equal(boxes.get(idOf('vid-ds-rounded-parent'))?.distorted, 'filter_ancestor');
    assert.equal(boxes.get(idOf('vid-ds-rounded-parent'))?.video, undefined);

    assert.equal(boxes.get(idOf('vid-ds-clip-parent'))?.distorted, 'filter_ancestor');
    assert.equal(boxes.get(idOf('vid-ds-clip-parent'))?.video, undefined);

    assert.equal(boxes.get(idOf('vid-ds-clip-self'))?.distorted, 'filter');
    assert.equal(boxes.get(idOf('vid-ds-clip-self'))?.video, undefined);

    assert.equal(boxes.get(idOf('vid-plain-rounded'))?.distorted, undefined);
    assert.equal(boxes.get(idOf('vid-plain-rounded'))?.video, true);
  } finally {
    obs.dispose();
  }
});

test('a transparent shadow player keeps the still and only its painted controls mask the video', () => {
  const rect = { x: 100, y: 120, width: 640, height: 360 };
  const { obs, snap, doc, body, makeNode, videoNodes } = makeObserverHarness([
    { id: 'film', rect, readyState: 4, videoWidth: 640, videoHeight: 360 },
  ], 1280, 720);
  const video = videoNodes.get('film');
  const id = snap.nodes.find(n => n.attrs?.id === 'film').id;
  const host = makeNode('media-controller', body, rect);
  const panel = makeNode('div', null, { ...rect });
  host.shadowRoot = { mode: 'open', querySelectorAll: () => [panel] };
  panel.getRootNode = () => host.shadowRoot;
  host.shadowRoot.host = host;
  doc.elementsFromPoint = () => [host, video, body, doc.documentElement];
  try {
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), [], 'transparent click surface');
    panel._style.backgroundColor = 'rgb(20, 20, 20)';
    assert.equal(obs.videoLayers(id), null, 'opaque panel');
    host._style.opacity = '0';
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), [], 'invisible player controls');
    host._style.opacity = '1';
    panel.getBoundingClientRect = () => ({ x: 100, left: 100, y: 440, top: 440, width: 640, height: 40, right: 740, bottom: 480 });
    const mask = obs.videoLayers(id)?.mask;
    assert.equal(mask?.length, 1);
    assert.deepEqual(Array.from(mask[0]), [0, 316, 640, 44]);
    // Transparent background with painted text (e.g. white time label "0:12") must still be masked out.
    panel._style.backgroundColor = 'rgba(0, 0, 0, 0)';
    panel._style.color = 'rgb(255, 255, 255)';
    panel.childNodes = [{ nodeType: 3, nodeValue: '0:12' }];
    const textMask = obs.videoLayers(id)?.mask;
    assert.equal(textMask?.length, 1, 'transparent shadow control with painted text must mask its bounds');
    assert.deepEqual(Array.from(textMask[0]), [0, 316, 640, 44]);
    panel._style.color = 'rgba(255, 255, 255, 0)';
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), [], 'transparent text color does not mask');

    // Large player shadow tree (~150 elements including <style>, <slot>, <svg>/<path> icons and a painted bottom bar):
    // must NOT return null (which would block the video still); must mask only the painted control bar at the bottom.
    const bar = makeNode('div', null, { x: 100, y: 440, width: 640, height: 40 });
    bar._style.backgroundColor = 'rgb(20, 20, 20)';
    bar.getRootNode = () => host.shadowRoot;
    const largeNodes = [makeNode('style', null, { x: 0, y: 0, width: 0, height: 0 }), makeNode('slot', null, { ...rect })];
    for (let i = 0; i < 148; i++) {
      const btn = makeNode(i % 2 === 0 ? 'button' : 'span', null, { x: 104 + (i % 16) * 36, y: 446, width: 28, height: 28 });
      btn.getRootNode = () => host.shadowRoot;
      largeNodes.push(btn);
    }
    largeNodes.push(bar);
    host.shadowRoot = { mode: 'open', host, querySelectorAll: () => largeNodes };
    const largeMask = obs.videoLayers(id)?.mask;
    assert.ok(Array.isArray(largeMask) && largeMask.length >= 1, '150-element shadow control bar must mask only the bar, never return null');
    assert.deepEqual(Array.from(largeMask[0]), [0, 316, 640, 44]);

    // Huge (>600 elements) transparent shadow tree with NO painted cover over the film must still allow the still (not null).
    const hugeTransparent = [];
    for (let i = 0; i < 600; i++) {
      const n = makeNode('span', null, { x: 100, y: 120, width: 10, height: 10 });
      n.getRootNode = () => host.shadowRoot;
      hugeTransparent.push(n);
    }
    host.shadowRoot = { mode: 'open', host, querySelectorAll: () => hugeTransparent, elementsFromPoint: () => [] };
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), [], 'huge transparent shadow tree must not block video still');

    // Huge (>600 elements) shadow tree containing a full-film opaque cover MUST still block baking the cover in (null).
    const opaqueCoverEl = makeNode('div', null, { ...rect });
    opaqueCoverEl._style.backgroundColor = 'rgb(255, 255, 255)';
    opaqueCoverEl.getRootNode = () => host.shadowRoot;
    host.shadowRoot = {
      mode: 'open', host,
      querySelectorAll: () => [...hugeTransparent, opaqueCoverEl],
      elementsFromPoint: () => [opaqueCoverEl, video, body, doc.documentElement],
    };
    assert.equal(obs.videoLayers(id), null, 'opaque cover inside huge shadow tree must still block fallback still');

    // Light-DOM poster/backdrop painted BEHIND the film also appears in shadowRoot.elementsFromPoint() after video:
    // it must be ignored so a transparent shadow control layer over a film with a full-size poster behind it keeps a clean still.
    const behindPoster = makeNode('img', body, { ...rect });
    host.shadowRoot = {
      mode: 'open', host,
      querySelectorAll: () => [makeNode('div', null, { ...rect })],
      elementsFromPoint: () => [host, video, behindPoster, body, doc.documentElement],
    };
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), [], 'poster/background behind video in shadow elementsFromPoint must not count as a cover');

    // When video is absent from shadowRoot.elementsFromPoint() (idx < 0), light-DOM elements behind the film
    // are still ignored while a shadow-local opaque cover is still caught.
    host.shadowRoot = {
      mode: 'open', host,
      querySelectorAll: () => [makeNode('div', null, { ...rect })],
      elementsFromPoint: () => [host, behindPoster, body, doc.documentElement],
    };
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), [], 'missing video in shadow elementsFromPoint still ignores behind-film poster');
    const localCover = makeNode('div', null, { ...rect });
    localCover._style.backgroundColor = 'rgb(255, 255, 255)';
    host.shadowRoot = {
      mode: 'open', host,
      querySelectorAll: () => [...hugeTransparent, localCover],
      elementsFromPoint: () => [localCover, body, doc.documentElement],
    };
    localCover.getRootNode = () => host.shadowRoot;
    assert.equal(obs.videoLayers(id), null, 'missing video in shadow elementsFromPoint still catches shadow-local opaque cover');
  } finally {
    obs.dispose();
  }
});

test('partial fixed cookie notice or sticky header over a video (with or without drop-shadow) blocks viewport-crop stills until scrolled clear', () => {
  const shadowRect = { x: 200, y: 220, width: 640, height: 350 };
  const plainRect = { x: 200, y: 220, width: 640, height: 350 };
  const { obs, snap, doc, body, makeNode, videoNodes } = makeObserverHarness([
    {
      id: 'vid-shadow',
      rect: shadowRect,
      readyState: 4, videoWidth: 1080, videoHeight: 675,
      ancestors: [{ filter: 'drop-shadow(rgba(0, 0, 0, 0.1) 0px 16px 32px)' }],
    },
    {
      id: 'vid-plain',
      rect: plainRect,
      readyState: 4, videoWidth: 1080, videoHeight: 675,
    },
  ], 1280, 720);

  const shadowVid = videoNodes.get('vid-shadow');
  const plainVid = videoNodes.get('vid-plain');
  shadowVid.getBoundingClientRect = () => ({ x: shadowRect.x, y: shadowRect.y, left: shadowRect.x, top: shadowRect.y, width: shadowRect.width, height: shadowRect.height, right: shadowRect.x + shadowRect.width, bottom: shadowRect.y + shadowRect.height });
  plainVid.getBoundingClientRect = () => ({ x: plainRect.x, y: plainRect.y, left: plainRect.x, top: plainRect.y, width: plainRect.width, height: plainRect.height, right: plainRect.x + plainRect.width, bottom: plainRect.y + plainRect.height });

  // Fixed cookie banner sitting across the bottom-center/bottom-left of the viewport (partially overlapping y=500..570 of video)
  const cookieNotice = makeNode('div', body, { x: 0, y: 500, width: 520, height: 220 }, {});
  Object.assign(cookieNotice._style, { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)' });
  // Narrow bottom-center fixed notice (tests midpoint sampling, misses corners)
  const centerNotice = makeNode('div', body, { x: 420, y: 520, width: 200, height: 180 }, {});
  Object.assign(centerNotice._style, { position: 'fixed', backgroundColor: 'rgba(255, 255, 255, 0.85)' });
  // Shadow DOM cookie banner host: position:static, transparent background on host (real opaque white card lives inside shadowRoot)
  const openShadowBanner = makeNode('div', body, { x: 0, y: 480, width: 520, height: 240 }, {});
  const card = makeNode('div', null, { x: 0, y: 480, width: 520, height: 240 });
  card._style.backgroundColor = 'rgb(255, 255, 255)';
  openShadowBanner.shadowRoot = { mode: 'open', host: openShadowBanner, querySelectorAll: () => [card] };
  // Closed Shadow DOM cookie banner host (shadowRoot === null, registered via markClosedHost)
  const closedShadowBanner = makeNode('div', body, { x: 0, y: 480, width: 520, height: 240 }, {});
  obs.markClosedHost.call(closedShadowBanner, false, { querySelectorAll: () => [] });

  let activeBanner = cookieNotice;
  const hitIn = (el, x, y) => { const r = el.getBoundingClientRect(); return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom; };
  let activeVid = shadowVid;
  doc.elementsFromPoint = (x, y) => {
    const stack = [activeVid, body, doc.documentElement];
    if (activeBanner && hitIn(activeBanner, x, y)) stack.unshift(activeBanner);
    return stack;
  };

  const idOf = domId => snap.nodes.find(n => n.attrs?.id === domId)?.id;
  try {
    // 1. Fixed opaque cookie notice partially covering bottom-left of drop-shadow video -> returns mask rect (NOT null!)
    activeVid = shadowVid;
    activeBanner = cookieNotice;
    const mShadow = JSON.parse(JSON.stringify(obs.videoLayers(idOf('vid-shadow'))));
    assert.ok(mShadow && Array.isArray(mShadow.mask) && mShadow.mask.length >= 1, 'partial fixed cookie notice over drop-shadow video must return overlay mask rects');
    assert.equal(mShadow.mask[0][0], 0);
    assert.ok(mShadow.mask[0][1] <= 280 && mShadow.mask[0][2] >= 320 && mShadow.mask[0][3] >= 70, 'mask rect covers overlapped cookie region');

    // 2. Same partial fixed cookie notice over plain non-shadow video -> returns mask rect
    activeVid = plainVid;
    const mPlain = JSON.parse(JSON.stringify(obs.videoLayers(idOf('vid-plain'))));
    assert.ok(mPlain && Array.isArray(mPlain.mask) && mPlain.mask.length >= 1, 'partial fixed cookie notice over plain video must return overlay mask rects');

    // 3. Narrow bottom-center frosted fixed notice (misses corners, hits bottom-center midpoint) -> returns mask rect
    activeVid = shadowVid;
    activeBanner = centerNotice;
    const mCenter = JSON.parse(JSON.stringify(obs.videoLayers(idOf('vid-shadow'))));
    assert.ok(mCenter && Array.isArray(mCenter.mask) && mCenter.mask.length >= 1, 'narrow bottom-center fixed frosted notice must return overlay mask rects');

    // 4. Open Shadow DOM cookie banner host (position:static, transparent host) over plain or drop-shadow video -> returns mask rect
    activeVid = plainVid;
    activeBanner = openShadowBanner;
    const mOpen = JSON.parse(JSON.stringify(obs.videoLayers(idOf('vid-plain'))));
    assert.ok(mOpen && Array.isArray(mOpen.mask) && mOpen.mask.length >= 1, 'open shadow-host cookie banner over video must return overlay mask rects');

    // 5. Closed Shadow DOM cookie banner host (shadowRoot===null, transparent host) over plain or drop-shadow video -> returns mask rect
    activeBanner = closedShadowBanner;
    const mClosed = JSON.parse(JSON.stringify(obs.videoLayers(idOf('vid-plain'))));
    assert.ok(mClosed && Array.isArray(mClosed.mask) && mClosed.mask.length >= 1, 'closed shadow-host cookie banner over video must return overlay mask rects');

    // 6. Full-video modal covering >=95% of video -> null (cannot extract free pixels)
    const fullModal = makeNode('div', body, { x: 180, y: 200, width: 700, height: 400 }, {});
    Object.assign(fullModal._style, { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)' });
    activeBanner = fullModal;
    assert.equal(obs.videoLayers(idOf('vid-plain')), null, 'full-video opaque cover must return null');

    // 7. After page scrolls so video moves clear above the fixed notice (y=80..430, notice at y=500..720) -> unobstructed ([])
    shadowRect.y = 80;
    plainRect.y = 80;
    activeBanner = cookieNotice;
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(idOf('vid-shadow')))), [], 'unobstructed drop-shadow video after scroll allows fallback still');
    activeVid = plainVid;
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(idOf('vid-plain')))), [], 'unobstructed plain video after scroll allows fallback still');
  } finally {
    obs.dispose();
  }
});

test('Mirror2.tiles() falls back to viewport screenshot crop for cross-origin drop-shadow video but never for filter_ancestor/opacity_ancestor', async () => {
  const pngBytes = (w, h, r, g, b) => {
    const pixels = Buffer.alloc(w * h * 4);
    for (let i = 0; i < pixels.length; i += 4) {
      pixels[i] = r; pixels[i + 1] = g; pixels[i + 2] = b; pixels[i + 3] = 255;
    }
    return encodePng(w, h, pixels);
  };

  let screenshotCalls = 0;
  let evaluatedBoxes = [];
  let ownPixelsById = new Map();
  const host = {
    h264: true,
    chromium: { display: ':99' },
    browser: {},
    displays: new Map(),
    scales: new Map([['t1', 1]]),
    pageSize: () => ({ width: 1280, height: 800 }),
    screenshot: async (_tab, clip) => {
      screenshotCalls += 1;
      return { data_base64: pngBytes(clip.width, clip.height, 24, 96, 180) };
    },
  };
  const mirror = new Mirror2({ host, streams: new Map() });
  mirror.regions = new Mirror2Regions(mirror);
  mirror.evaluate = async (_world, expr) => {
    if (expr.includes('.opaqueBoxes(')) return evaluatedBoxes;
    const ep = /\.elementPixels\("([^"]+)"/.exec(expr);
    if (ep) return ownPixelsById.get(ep[1]) ?? null;
    if (expr.includes('.coveredBy(')) return {};
    if (expr.includes('.videoLayers(')) return [];
    return null;
  };
  mirror.frames = { opaqueBoxes: async () => [] };

  const world = { ref: '__obs', connection: null, sessionId: null };
  const tab = { tab_id: 't1', document_id: 'd1' };
  const stream = {
    id: 'm-ds', tilesAt: 0, movedAt: 0, tileKeys: '', tilesPending: false,
    scrollTilesPending: false, frames: new Map(), frameSlots: new Map(),
    tileHashes: new Map(), opaqueStills: new Set(), realStills: new Set(),
    videoStills: new Set(), unreadableStills: new Map(), inkStills: new Set(),
    dormantInkStills: new Set(),
    regionRecords: new Map([
      ['n1', { parent: null, kind: 'document', foreign: false, children: new Set(['n2', 'n3', 'n4', 'n5']) }],
      ['n2', { parent: 'n1', kind: 'tile', foreign: false, children: new Set() }],
      ['n3', { parent: 'n1', kind: 'tile', foreign: false, children: new Set() }],
      ['n4', { parent: 'n1', kind: 'tile', foreign: false, children: new Set() }],
      ['n5', { parent: 'n1', kind: 'tile', foreign: false, children: new Set() }],
    ]),
  };

  // Cross-origin video inside drop-shadow ancestor (n2) MUST receive screenshot fallback;
  // real filter_ancestor (n3) and opacity_ancestor (n4) MUST NOT receive screenshot fallback.
  evaluatedBoxes = [
    { id: 'n2', box: [40, 60, 200, 120], view: [1280, 800], distorted: 'drop_shadow_ancestor', tag: 'video', video: true },
    { id: 'n3', box: [300, 60, 200, 120], view: [1280, 800], distorted: 'filter_ancestor', tag: 'video' },
    { id: 'n4', box: [560, 60, 200, 120], view: [1280, 800], distorted: 'opacity_ancestor', tag: 'video' },
  ];
  const out1 = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(screenshotCalls, 1, 'cross-origin drop-shadow video must trigger screenshot fallback');
  assert.deepEqual(out1.map(t => t.node_id), ['n2'], 'only drop-shadow video may receive screenshot fallback');
  assert.equal(stream.realStills.has('n2'), true);
  assert.equal(stream.videoStills.has('n2'), true);

  // Same-origin video inside drop-shadow ancestor (n5) MUST use elementPixels directly without screenshot().
  evaluatedBoxes = [
    { id: 'n5', box: [40, 240, 200, 120], view: [1280, 800], distorted: 'drop_shadow_ancestor', tag: 'video', video: true },
  ];
  ownPixelsById.set('n5', { x: 0, y: 0, width: 200, height: 120, data_base64: 'DIRECT_OWN_FRAME', opaque: true });
  const out2 = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(screenshotCalls, 1, 'readable drop-shadow video must not call screenshot()');
  assert.deepEqual(out2.map(t => [t.node_id, t.data_base64]), [['n5', 'DIRECT_OWN_FRAME']]);
  assert.equal(stream.videoStills.has('n5'), true);

  // If the page scrolls while screenshot() is in flight (stream.movedAt or window.scrollY changes),
  // Mirror2.tiles() MUST discard the raced crop instead of pasting a wrong-height slice.
  stream.realStills.delete('n2');
  stream.tileHashes.delete('n2');
  evaluatedBoxes = [
    { id: 'n2', box: [40, 60, 200, 120], view: [1280, 800], distorted: 'drop_shadow_ancestor', tag: 'video', video: true },
  ];
  let simScrollY = 1200;
  mirror.evaluate = async (_world, expr) => {
    if (expr.includes('.opaqueBoxes(')) return evaluatedBoxes;
    if (expr.includes('.elementPixels(')) return null;
    if (expr.includes('.coveredBy(')) return {};
    if (expr.includes('.videoLayers(')) return [];
    if (expr.includes('window.scrollX')) return [0, simScrollY];
    return null;
  };
  host.screenshot = async (_tab, clip) => {
    screenshotCalls += 1;
    simScrollY = 1440; // page scrolled 240px mid-capture!
    return { data_base64: pngBytes(clip.width, clip.height, 24, 96, 180) };
  };
  const outRaced = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outRaced.length, 0, 'screenshot raced across a scroll must be discarded');
  assert.equal(stream.tilesPending, true, 'raced scroll must keep tilesPending=true for clean retry');
  assert.equal(stream.realStills.has('n2'), false, 'raced scroll must not mark video as having a real still');

  // Partial overlay mask erases covered pixels to transparent RGBA(0,0,0,0) while keeping free video pixels,
  // rejects a masked still whose remaining unmasked pixels are a flat empty panel (e.g. blank white margin),
  // upgrades a real masked still to a full clean still once scrolled clear, and never downgrades an already-clean still.
  const patternedPngBytes = (w, h) => {
    const pixels = Buffer.alloc(w * h * 4);
    for (let y = 0; y < h; y++) {
      for (let x = 0; x < w; x++) {
        const off = (y * w + x) * 4;
        const isCard = x >= w * 0.25 && x < w * 0.75 && y >= 10 && y < h * 0.45;
        pixels[off] = isCard ? 36 : 250;
        pixels[off + 1] = isCard ? 110 : 250;
        pixels[off + 2] = isCard ? 190 : 250;
        pixels[off + 3] = 255;
      }
    }
    return encodePng(w, h, pixels);
  };
  let layerReply = { layers: [], exclude: [], mask: [[0, 40, 200, 80]] };
  mirror.evaluate = async (_world, expr) => {
    if (expr.includes('.opaqueBoxes(')) return evaluatedBoxes;
    if (expr.includes('.elementPixels(')) return null;
    if (expr.includes('.coveredBy(')) return {};
    if (expr.includes('.videoLayers(')) return layerReply;
    if (expr.includes('window.scrollX')) return [0, 1200];
    return null;
  };
  // Planted flat-white masked video (overlay covers bottom 67%, top 33% is pure white margin): MUST be rejected
  // so it never paints a blank panel or marks realStills/maskedVideoStills (which would delay unmasked capture on scroll clear).
  host.screenshot = async (_tab, clip) => {
    screenshotCalls += 1;
    return { data_base64: pngBytes(clip.width, clip.height, 255, 255, 255) };
  };
  const outFlatMasked = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outFlatMasked.length, 0, 'flat empty masked video strip must be rejected instead of emitted as a real still');
  assert.equal(stream.realStills.has('n2'), false, 'rejected flat masked strip must not set realStills');
  assert.equal(stream.maskedVideoStills.has('n2'), false, 'rejected flat masked strip must not set maskedVideoStills');
  assert.equal(stream.tilesPending, true, 'rejected flat masked strip stays pending for clean capture once clear');

  // Real picture in unmasked region (top 50% contains distinct card pixels): emitted with covered bottom erased to alpha=0.
  layerReply = { layers: [], exclude: [], mask: [[0, 60, 200, 60]] };
  host.screenshot = async (_tab, clip) => {
    screenshotCalls += 1;
    return { data_base64: patternedPngBytes(clip.width, clip.height) };
  };
  const outMasked = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outMasked.length, 1, 'partial overlay mask emits a still of the free video region');
  assert.equal(stream.maskedVideoStills.has('n2'), true, 'masked video still is tracked for clean upgrade');
  assert.equal(stream.tilesPending, false, 'valid masked still must not spin tilesPending while video sits behind a notice');
  const decMasked = decodePng(outMasked[0].data_base64, 1);
  // Top free pixel (10, 10) keeps original video pixel alpha=255; bottom covered pixel (10, 90) is transparent alpha=0!
  assert.equal(decMasked.pixels[(10 * decMasked.width + 10) * 4 + 3], 255, 'free video pixel remains opaque');
  assert.equal(decMasked.pixels[(90 * decMasked.width + 10) * 4 + 3], 0, 'covered overlay pixel is erased to transparent alpha=0');

  // Once scrolled clear (mask=[]), upgrades cleanly and clears maskedVideoStills.
  layerReply = [];
  const outClean = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outClean.length, 1, 'unobstructed video upgrades masked still to full clean still');
  assert.equal(stream.maskedVideoStills.has('n2'), false, 'full clean still clears maskedVideoStills');
  const decClean = decodePng(outClean[0].data_base64, 1);
  assert.equal(decClean.pixels[(90 * decClean.width + 10) * 4 + 3], 255, 'upgraded clean still restores bottom pixels');

  // If an overlay later slides over n2, Mirror2.tiles() keeps the existing clean full still (0 screenshots!).
  const shotsBefore = screenshotCalls;
  layerReply = { layers: [], exclude: [], mask: [[0, 60, 200, 60]] };
  const outKept = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outKept.length, 0, 'already-clean video keeps its unmasked still when overlay later covers part of it');
  assert.equal(screenshotCalls, shotsBefore, 'keeping existing clean still avoids taking a degraded screenshot');
});

test('Mirror2.tiles() yields viewport-crop screenshots to queued region operations and starting live video displays', async () => {
  const pngBytes = (w, h, r, g, b) => {
    const pixels = Buffer.alloc(w * h * 4);
    for (let i = 0; i < pixels.length; i += 4) {
      pixels[i] = r; pixels[i + 1] = g; pixels[i + 2] = b; pixels[i + 3] = 255;
    }
    return encodePng(w, h, pixels);
  };

  let screenshotCalls = 0;
  const host = {
    h264: true,
    chromium: { display: ':99' },
    browser: {},
    displays: new Map(),
    scales: new Map([['t1', 1]]),
    pageSize: () => ({ width: 1280, height: 800 }),
    screenshot: async (_tab, clip) => {
      screenshotCalls += 1;
      return { data_base64: pngBytes(clip.width, clip.height, 40, 120, 200) };
    },
  };
  const mirror = new Mirror2({ host, streams: new Map() });
  const active = new Set();
  const presented = new Set();
  mirror.regions = {
    hasActiveDisplay: (_stream, id) => active.has(id),
    hasPresentedDisplay: (_stream, id) => presented.has(id),
  };
  const boxes = [
    { id: 'n2', box: [40, 60, 200, 120], view: [1280, 800], distorted: 'drop_shadow_ancestor', tag: 'video', video: true },
  ];
  mirror.evaluate = async (_world, expr) => {
    if (expr.includes('.opaqueBoxes(')) return boxes;
    if (expr.includes('.elementPixels(')) return null;
    if (expr.includes('.coveredBy(')) return {};
    if (expr.includes('.videoLayers(')) return [];
    if (expr.includes('window.scrollX')) return [0, 800];
    return null;
  };
  mirror.frames = { opaqueBoxes: async () => [] };

  const world = { ref: '__obs', connection: null, sessionId: null };
  const tab = { tab_id: 't1', document_id: 'd1' };
  const stream = {
    id: 'm-yield', tilesAt: 0, movedAt: 0, tileKeys: '', tilesPending: false,
    scrollTilesPending: false, regionWaiting: 1, frames: new Map(), frameSlots: new Map(),
    tileHashes: new Map(), opaqueStills: new Set(), realStills: new Set(),
    videoStills: new Set(), unreadableStills: new Map(), inkStills: new Set(),
    dormantInkStills: new Set(),
    regionRecords: new Map([
      ['n1', { parent: null, kind: 'document', foreign: false, children: new Set(['n2']) }],
      ['n2', { parent: 'n1', kind: 'tile', foreign: false, children: new Set() }],
    ]),
  };

  // 1. Queued region operation (regionWaiting > 0) must preempt slow screenshot capture immediately.
  const outWaiting = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outWaiting.length, 0, 'queued region operation must defer screenshot crop');
  assert.equal(screenshotCalls, 0, 'must not call screenshot() while regionWaiting > 0');
  assert.equal(stream.tilesPending, true, 'deferred screenshot remains pending for next credit');
  assert.equal(stream.tilesAt, 0, 'regionWaiting yield resets tilesAt for immediate retry once region finishes');

  // 2. Starting live display (active && !presented) defers screenshot without hot-looping (tilesAt kept > 0).
  stream.regionWaiting = 0;
  active.add('n2');
  const outStarting = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outStarting.length, 0, 'starting live video display must not be blocked by screenshot crop');
  assert.equal(screenshotCalls, 0, 'must not call screenshot() while live video display is starting');
  assert.equal(stream.tilesPending, true, 'unbacked starting video schedules quiet backup still');
  assert.ok(stream.tilesAt > 0, 'starting-display defer keeps tilesAt > 0 to avoid hot-looping');
  assert.equal(stream.deferredVideoShots?.has('n2'), true, 'tracks deferred cross-origin video for one quiet backup still');

  // 3. Once the live display has presented its first moving frame, one quiet backup still is captured and clears deferredVideoShots.
  presented.add('n2');
  stream.tilesAt = 0;
  const outBackup = await mirror.tiles(world, tab, stream, false, true, false, false);
  assert.equal(outBackup.length, 1, 'presented cross-origin video captures one quiet backup still after startup');
  assert.equal(screenshotCalls, 1);
  assert.equal(stream.realStills.has('n2'), true);
  assert.equal(stream.deferredVideoShots?.has('n2'), false, 'backup still clears deferredVideoShots');
  assert.equal(stream.tilesPending, false, 'backup still stops further refresh work');

  // 4. Subsequent refresh while already presented + backed takes zero screenshots.
  stream.tilesAt = 0;
  const outSteady = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outSteady.length, 0);
  assert.equal(screenshotCalls, 1, 'already-backed presented video takes no more screenshots');

  // 5. Scrolling to a new stop where n2 already has a real still and a new live display is starting skips screenshot without pending retry.
  presented.clear();
  stream.tilesAt = 0;
  const outReopen = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outReopen.length, 0, 'already-backed video skips screenshot while new live display starts');
  assert.equal(screenshotCalls, 1, 'must not compete with new live display startup when still is already painted');
  assert.equal(stream.tilesPending, false, 'already-backed video does not schedule extra retry while display starts');

  // 6. Right after scroll settles (< 1000ms grace window), an ALREADY-BACKED tile defers its screenshot refresh
  //    so smooth-scroll deceleration + region resolve() arrives first without queuing behind Page.captureScreenshot(),
  //    while an UNBACKED tile (no still yet) captures immediately so the first picture is never delayed.
  active.clear();
  presented.clear();
  stream.realStills.add('n2');
  stream.tileHashes.clear();
  stream.deferredVideoShots.clear();
  stream.movedAt = Date.now() - 600;
  stream.tilesAt = 0;
  const outGrace = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outGrace.length, 0, 'post-scroll grace window must defer screenshot refresh for already-backed tile');
  assert.equal(screenshotCalls, 1, 'must not call screenshot() during post-scroll grace window for already-backed tile');
  assert.equal(stream.tilesPending, true, 'grace-deferred screenshot stays pending');
  assert.equal(mirror.tilesDue(stream), false, 'tilesDue must stay false until grace window expires (no spin)');

  // A tile already backed by a real masked still (maskedVideoStills) ALSO defers its clean-still upgrade during
  // the 1000ms post-scroll grace window so live video resolve() is not delayed after scroll.
  stream.realStills.delete('n2');
  stream.maskedVideoStills.add('n2');
  stream.movedAt = Date.now() - 600;
  stream.tilesAt = 0;
  const outMaskedGrace = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outMaskedGrace.length, 0, 'post-scroll grace window must also defer screenshot upgrade for masked-still-backed tile');
  assert.equal(screenshotCalls, 1, 'must not call screenshot() during post-scroll grace window for masked-still-backed tile');
  assert.equal(stream.tilesPending, true, 'masked-still upgrade stays pending until grace expires');
  assert.equal(mirror.tilesDue(stream), false, 'tilesDue must stay false until grace window expires for masked still');

  // An unbacked video (!realStills.has && !maskedVideoStills.has) gets a short 300ms post-scroll head-start
  // on headed H.264 hosts so the viewer's SCROLL_SETTLE_MS (120ms) + display_subscribe arrives before
  // Page.captureScreenshot() can hold stream.chain/compositor, then captures immediately once the window passes.
  stream.maskedVideoStills.delete('n2');
  stream.movedAt = Date.now() - 160;
  stream.tilesAt = 0;
  const outUnbackedGrace = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outUnbackedGrace.length, 0, 'unbacked video defers screenshot during short 300ms post-scroll video head-start');
  assert.equal(screenshotCalls, 1, 'must not call screenshot() during 300ms unbacked video head-start');
  assert.equal(stream.tilesPending, true, 'head-start-deferred unbacked video stays pending');
  assert.equal(mirror.tilesDue(stream), false, 'tilesDue stays false until 300ms head-start expires');

  // Once the 300ms head-start passes (no live lease starting), the unbacked video captures its fallback still immediately.
  stream.movedAt = Date.now() - 320;
  stream.tilesAt = 0;
  const outUnbacked = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outUnbacked.length, 1, 'unbacked video captures first still immediately after 300ms head-start');
  assert.equal(screenshotCalls, 2);

  // 7. A pre-attach live lease (hasLiveLease && !hasActiveDisplay && !hasPresentedDisplay — i.e., inside
  //    openRegionSource / NativeWindowRegionCapture.start before attachDisplay) must ALSO count as starting so
  //    Page.captureScreenshot() never collides with live video startup; if regionWaiting rises during async
  //    readVideoLayers() right before screenshot(), tiles() must still yield stream.chain.
  stream.realStills.delete('n2');
  stream.tileHashes.clear();
  stream.deferredVideoShots.clear();
  stream.movedAt = Date.now() - 500;
  stream.tilesAt = 0;
  const liveLease = new Set(['n2']);
  mirror.regions.hasLiveLease = (_s, id) => liveLease.has(id);
  const outPreAttach = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outPreAttach.length, 0, 'pre-attach live lease must defer screenshot crop');
  assert.equal(screenshotCalls, 2, 'must not call screenshot() while pre-attach live lease is starting');
  assert.equal(stream.deferredVideoShots?.has('n2'), true, 'tracks pre-attach deferred video for backup/fallback');

  // When a lease fails before presenting (failedVideoLeaseAt >= movedAt), the head-start is bypassed immediately.
  liveLease.clear();
  stream.movedAt = Date.now() - 160;
  stream.failedVideoLeaseAt = new Map([['n2', Date.now()]]);
  stream.tilesAt = 0;
  const outAfterFail = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outAfterFail.length, 1, 'failed live lease bypasses post-scroll head-start for immediate fallback still');
  assert.equal(screenshotCalls, 3);

  // 8. Bounded regionWaiting yield: continuous regionWaiting > 0 (e.g. other live videos validating at 4 Hz)
  //    must not starve an unbacked video's still forever; after MAX_REGION_YIELD_MS (500 ms), tiles() proceeds,
  //    and the second check (after readVideoLayers) never starts a fresh 500 ms wait when regionYieldSince === 0.
  stream.realStills.delete('n2');
  stream.tileHashes.clear();
  stream.movedAt = Date.now() - 500;
  stream.regionWaiting = 1;
  stream.regionYieldSince = Date.now() - 600;
  stream.tilesAt = 0;
  const outBounded = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(outBounded.length, 1, 'unbacked video must not starve indefinitely under continuous regionWaiting > 0');
  assert.equal(screenshotCalls, 4);

  stream.realStills.delete('n2');
  stream.tileHashes.clear();
  stream.regionWaiting = 0;
  stream.regionYieldSince = 0;
  stream.tilesAt = 0;
  const origEvalForLate = mirror.evaluate;
  mirror.evaluate = async (w, expr) => {
    if (expr.includes('.videoLayers(')) stream.regionWaiting = 1;
    return origEvalForLate(w, expr);
  };
  const outLateWait = await mirror.tiles(world, tab, stream, false, true, false, true);
  mirror.evaluate = origEvalForLate;
  assert.equal(outLateWait.length, 1, 'second regionWaiting check must not start a new 500 ms yield when no wait was already running');
  assert.equal(screenshotCalls, 5);
});
