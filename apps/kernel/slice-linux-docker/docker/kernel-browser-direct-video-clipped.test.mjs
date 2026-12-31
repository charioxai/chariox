// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1127: fail-first tests for clipped direct VideoFrame + WebCodecs capture
// (rotated landscape phone 912x513 video clipped in 912x356 viewport, and video scrolled half out of view).
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { Mirror2Regions } from './kernel-browser-mirror2-regions.mjs';
import { MirrorFrames } from './kernel-browser-mirror2-frames.mjs';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';
import { subscribeScreencastRegion } from './kernel-browser-screencast-region.mjs';
import { displayCredit, displayPushCredit } from './kernel-browser-display-credit.mjs';
import { encodePng, decodePng } from './kernel-browser-pixels.mjs';

// The box Chrome captures: the viewport box at the page origin it was measured at.
const pageClip = ({ origin, ...box }) => ({ ...box, x: box.x + (origin?.pageX ?? 0), y: box.y + (origin?.pageY ?? 0) });

function makeRegionHarness({ viewport, box, clip = null, composited = false, regionId = 'n1', videoSize = [1280, 720], objectFit = 'contain', objectPosition = '50% 50%' }) {
  const tab = { tab_id: 'tab-1', target_id: 'target-1', document_id: 'doc-1' };
  const listeners = new Set();
  const drawCalls = [];
  const encoderConfigs = [];
  let bindingFn = null;
  let installedCtl = null;
  let screencastStarts = 0;

  const sandbox = {
    console,
    performance,
    Date,
    Math,
    Number,
    String,
    Boolean,
    Array,
    Object,
    Uint8Array,
    btoa: s => Buffer.from(s, 'latin1').toString('base64'),
    setTimeout,
    clearTimeout,
    requestAnimationFrame: fn => setTimeout(() => fn(performance.now()), 16),
    cancelAnimationFrame: id => clearTimeout(id),
    getComputedStyle: () => ({
      objectFit,
      objectPosition,
      backgroundColor: 'rgb(0, 0, 0)',
      paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px', paddingLeft: '0px',
      borderTopWidth: '0px', borderRightWidth: '0px', borderBottomWidth: '0px', borderLeftWidth: '0px',
    }),
    OffscreenCanvas: class OffscreenCanvas {
      constructor(w, h) { this.width = w; this.height = h; }
      getContext() {
        return {
          fillStyle: '#000',
          fillRect: (x, y, w, h) => { drawCalls.push({ op: 'fillRect', x, y, w, h, canvas: [this.width, this.height] }); },
          drawImage: (_el, dx, dy, dw, dh) => { drawCalls.push({ op: 'drawImage', dx, dy, dw, dh, canvas: [this.width, this.height] }); },
        };
      }
    },
    VideoFrame: class VideoFrame {
      constructor(src, opts) { this.src = src; this.timestamp = opts?.timestamp; this.closed = false; }
      close() { this.closed = true; }
    },
    VideoEncoder: class VideoEncoder {
      constructor({ output, error }) { this._output = output; this._error = error; this.state = 'unconfigured'; this.encodeQueueSize = 0; }
      configure(cfg) { encoderConfigs.push(cfg); this.state = 'configured'; }
      encode(_vf, { keyFrame }) {
        // Minimal Annex-B IDR/delta stub
        const bytes = keyFrame ? new Uint8Array([0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1e, 0, 0, 0, 1, 0x65, 0x88]) : new Uint8Array([0, 0, 0, 1, 0x41, 0x9a]);
        this._output({
          type: keyFrame ? 'key' : 'delta',
          byteLength: bytes.length,
          copyTo: dst => dst.set(bytes),
        });
      }
      close() { this.state = 'closed'; }
    },
  };
  sandbox.globalThis = sandbox;
  const videoEl = {
    localName: 'video',
    isConnected: true,
    mediaKeys: null,
    controls: false,
    textTracks: [],
    readyState: 4,
    videoWidth: videoSize[0],
    videoHeight: videoSize[1],
    parentElement: null,
    hasAttribute: () => false,
    getBoundingClientRect: () => ({ x: box[0], y: box[1], left: box[0], top: box[1], width: box[2], height: box[3] }),
    addEventListener: () => {},
    removeEventListener: () => {},
    requestVideoFrameCallback: () => 1,
    cancelVideoFrameCallback: () => {},
  };
  sandbox.__world = {
    mediaNode: id => (id === regionId ? videoEl : null),
  };

  const connection = {
    subscribe: fn => { listeners.add(fn); return () => listeners.delete(fn); },
    send: async (method, params) => {
      if (method === 'Runtime.addBinding') {
        sandbox[params.name] = payload => {
          for (const fn of [...listeners]) fn({ sessionId: 'sess-1', method: 'Runtime.bindingCalled', params: { name: params.name, executionContextId: 7, payload } });
        };
        bindingFn = sandbox[params.name];
        return {};
      }
      if (method === 'Runtime.removeBinding') {
        delete sandbox[params.name];
        return {};
      }
      if (method === 'Runtime.evaluate') {
        let value = vm.runInNewContext(params.expression, sandbox);
        if (params.awaitPromise && value && typeof value.then === 'function') value = await value;
        if (value && typeof value === 'object' && value.ok) installedCtl = Object.keys(sandbox).find(k => k.startsWith('__cxDvCtl_'));
        return { result: { value } };
      }
      return {};
    },
  };

  let currentBox = box;
  let currentClip = clip;
  let currentViewport = viewport;
  let currentPageOrigin = { pageX: 0, pageY: 0, scale: 1, scroll_gen: 0 };

  const stream = {
    id: 'm1',
    tab_id: tab.tab_id,
    scope: 'scope-1',
    wire: 2,
    document_id: tab.document_id,
    generation: 1,
    issued: 1,
    resetAt: 1,
    policy: null,
    chain: Promise.resolve(),
    frames: new Map(),
    frameSlots: new Map(),
    introduced: new Map([['doc', 1], [regionId, 1]]),
    identity: new Map(),
    attrSequence: new Map(),
    movedAt: 0,
    world: { connection, sessionId: 'sess-1', contextId: 7, uniqueContextId: 'u7', ref: '__world', frame: { loaderId: tab.document_id, id: 'f1' } },
  };
  connection.isOpen = () => true;
  const host = {
    generation: 1,
    protection: { unknown: false, values: [], targets: [] },
    tabs: new Map([[tab.tab_id, tab]]),
    scales: new Map([[tab.tab_id, 2]]),
    displays: new Map(),
    timing: () => {},
    pageSize: () => currentViewport,
    displayTarget: async () => tab,
    armDisplayExpiry: () => {},
    removeDisplay: async id => { host.displays.delete(id); },
    browser: { connection },
    screencastFor: async () => { screencastStarts++; return { ready: Promise.resolve(), source: { closed: false, fenced: false, subscribe: () => () => {}, sample: () => null } }; },
    spareRegionEncoder: { encoder: { close: async () => {}, encode: async () => null }, timer: null },
    mirror: { v2: null },
  };
  stream.policy = host.protection;
  const service = {
    host,
    streams: new Map([['m1', stream]]),
    require(id, scope, generation) {
      if (id !== 'm1' || scope !== stream.scope || generation !== host.generation) throw Error('foreign');
      return stream;
    },
  };
  const mirror = {
    host,
    service,
    frames: { loaderId: async () => tab.document_id },
    hurry() {},
    regionBoxes: async () => [{ id: regionId, box: currentBox, clip: currentClip ?? currentBox, distorted: composited, page_origin: { ...currentPageOrigin } }],
    regionBox: async () => ({ box: { id: regionId, box: currentBox, clip: currentClip ?? currentBox, distorted: composited, page_origin: { ...currentPageOrigin } } }),
  };
  const regions = new Mirror2Regions(mirror);
  regions.record(stream, { reset: true, nodes: [{ id: 'doc', parent: null, kind: 'document' }, { id: regionId, parent: 'doc', kind: 'tile' }] });
  host.mirror.v2 = { regions };

  class FakeScreencast {
    constructor(opts) { this.opts = opts; this.region = { css_width: opts.rect.width, css_height: opts.rect.height }; }
    async start() {}
    valid() { return true; }
    subscribe() { return () => {}; }
    sample() { return null; }
    async close() {}
  }

  return {
    tab, host, stream, regions, drawCalls, encoderConfigs, FakeScreencast,
    getScreencastStarts: () => screencastStarts,
    setGeometry: ({ box: nextBox, clip: nextClip, viewport: nextViewport, pageOrigin: nextPageOrigin }) => {
      if (nextBox) { currentBox = nextBox; box = nextBox; }
      if (nextClip !== undefined) currentClip = nextClip;
      if (nextViewport) currentViewport = nextViewport;
      if (nextPageOrigin) currentPageOrigin = { scroll_gen: currentPageOrigin.scroll_gen, ...nextPageOrigin };
    },
    getInstalledCtl: () => (installedCtl ? sandbox[installedCtl] : null),
    hasBinding: () => Boolean(bindingFn),
  };
}

test('Row 1127: landscape clipped phone <video> (912x513 in 912x356 viewport) uses hardware DirectVideoCapture with exact visible intersection crop', async () => {
  // Reproduces brmac Row 1127/1301: full-width 16:9 912x513 video placed at y=100.40625 inside 912x356 landscape viewport.
  // Visible intersection: x=0, y=100.40625, w=912, h=255.59375 -> inward-even rounding: 912x254, placement.y = 0.59375.
  const h = makeRegionHarness({
    viewport: { width: 912, height: 356 },
    box: [0, 100.40625, 912, 513],
  });
  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    assert.equal(h.getScreencastStarts(), 0, 'clipped landscape <video> must stay on DirectVideoCapture instead of falling back to Page.startScreencast');
    assert.equal(result.css_width, 912);
    assert.equal(result.css_height, 254, 'visible height 255.59375 rounds inward to even 254 (matching c#1586)');
    assert.ok(Math.abs(result.region_offset.x) < 1e-6);
    assert.ok(Math.abs(result.region_offset.y - 0.59375) < 1e-6, `expected placement.y ~0.59375, got ${result.region_offset.y}`);
    assert.equal(h.encoderConfigs[0]?.hardwareAcceleration, 'prefer-hardware');
    assert.equal(h.encoderConfigs[0]?.width, 912);
    assert.equal(h.encoderConfigs[0]?.height, 254);
    const draw = h.drawCalls.find(c => c.op === 'drawImage');
    assert.ok(draw, 'clipped direct capture must draw through OffscreenCanvas crop');
    assert.deepEqual(draw.canvas, [912, 254]);
    // Full 16:9 element is 912x513 (NOT squished into 912x254!), shifted up by placement.y (0.59375).
    assert.ok(Math.abs(draw.dw - 912) < 0.5, `expected un-squished draw width 912, got ${draw.dw}`);
    assert.ok(Math.abs(draw.dh - 513) < 0.5, `expected un-squished draw height 513, got ${draw.dh}`);
    assert.ok(Math.abs(draw.dx - 0) < 0.5, `expected draw dx 0, got ${draw.dx}`);
    assert.ok(Math.abs(draw.dy - (-0.59375)) < 0.5, `expected draw dy -0.59375, got ${draw.dy}`);
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 1127: <video> scrolled half out of top of viewport uses DirectVideoCapture with element_offset crop and retires cleanly when scroll changes visible height', async () => {
  const h = makeRegionHarness({
    viewport: { width: 432, height: 912 },
    box: [16, -112, 400, 225],
  });
  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    assert.equal(h.getScreencastStarts(), 0, 'video scrolled half out of view must stay on DirectVideoCapture');
    // Visible rect: y=0..113 (113 px) -> inward-even 112 px, placement.y = 112.
    assert.equal(result.css_width, 400);
    assert.equal(result.css_height, 112);
    assert.equal(result.region_offset.x, 0);
    assert.equal(result.region_offset.y, 112);
    const draw = h.drawCalls.find(c => c.op === 'drawImage');
    assert.ok(draw, 'scrolled clipped video must crop via OffscreenCanvas');
    assert.deepEqual(draw.canvas, [400, 112]);
    assert.ok(Math.abs(draw.dw - 400) < 0.5);
    assert.ok(Math.abs(draw.dh - 225) < 0.5);
    // Drawing bottom half starting at element_offset.y=112 shifts source up by -112.
    assert.ok(Math.abs(draw.dy - (-112)) < 0.5, `expected draw dy -112 for scrolled top clip, got ${draw.dy}`);

    // Scrolling deeper changes the visible height (113 -> 80) and placement.y (112 -> 145):
    // moveRegionCrop must return false so the lease retires and the viewer re-subscribes at the new visible intersection.
    const stream = h.host.displays.get(result.subscription_id);
    assert.ok(stream);
    const moved = await stream.moveRegionCrop({
      box: [16, -145, 400, 225],
      rect: { x: 16, y: 0, width: 400, height: 80 },
      viewport: { width: 432, height: 912 },
      composited: false,
    });
    assert.equal(moved, false, 'scroll changing clipped visible height/offset must retire so viewer re-subscribes at new crop');
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 1127: clipped <video> with genuinely unusable visible sliver (<16px) falls back to screencast', async () => {
  const h = makeRegionHarness({
    viewport: { width: 432, height: 912 },
    box: [16, -215, 400, 225], // only 10 px visible at top edge
  });
  const lease = await h.regions.resolve(
    { mirror_subscription_id: 'm1', generation: 1, document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    'scope-1',
  );
  try {
    assert.equal(lease.directElement(), null, 'sliver <16px high must return null from directElement() and fall back');
  } finally {
    await lease.close();
  }
});

test('Row 1127: unclipped <video> at fractional origin keeps zero-copy VideoFrame(el) fast path without OffscreenCanvas', async () => {
  const h = makeRegionHarness({
    viewport: { width: 912, height: 912 },
    box: [0, 100.40625, 912, 513],
  });
  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    assert.equal(h.getScreencastStarts(), 0);
    assert.equal(h.drawCalls.length, 0, 'unclipped 16:9 video must NOT allocate or draw through OffscreenCanvas');
    assert.equal(result.css_width, 912);
    assert.equal(result.css_height, 512);
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 1127: clipped <video> with 4:3 contain letterboxing + horizontal clip preserves aspect and shifts by -cropX/-cropY', async () => {
  const h = makeRegionHarness({
    viewport: { width: 432, height: 356 },
    box: [-100, 100, 640, 360],
    videoSize: [640, 480], // 4:3 inside 640x360 box -> scale k=360/480=0.75 -> 480x360 centered at dx=(640-480)/2=80, dy=0
  });
  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    assert.equal(h.getScreencastStarts(), 0);
    // Visible intersection: x=0..432 (432), y=100..356 (256), element_offset={x:100, y:0}
    assert.equal(result.css_width, 432);
    assert.equal(result.css_height, 256);
    assert.equal(result.region_offset.x, 100);
    assert.equal(result.region_offset.y, 0);
    const draw = h.drawCalls.find(c => c.op === 'drawImage');
    assert.ok(draw);
    assert.deepEqual(draw.canvas, [432, 256]);
    assert.ok(Math.abs(draw.dw - 480) < 0.5);
    assert.ok(Math.abs(draw.dh - 360) < 0.5);
    // dx = 80 (letterbox center) - 100 (cropX) = -20
    assert.ok(Math.abs(draw.dx - (-20)) < 0.5, `expected dx -20, got ${draw.dx}`);
    assert.ok(Math.abs(draw.dy - 0) < 0.5, `expected dy 0, got ${draw.dy}`);
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 1127: ancestor-clipped <video> translating with same size and offset moves in-place; unclipping or element resize below fold retires', async () => {
  const h = makeRegionHarness({
    viewport: { width: 912, height: 600 },
    box: [0, 50, 912, 513],
    clip: [0, 100, 912, 256], // clipped by ancestor overflow:hidden, element_offset.y = 50
  });
  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    const stream = h.host.displays.get(result.subscription_id);
    assert.ok(stream);
    // Translate both box and clip down by 20px -> same visible size 912x256, same element_offset.y=50 -> in-place true
    assert.equal(await stream.moveRegionCrop({
      box: [0, 70, 912, 513],
      rect: { x: 0, y: 120, width: 912, height: 256 },
      viewport: { width: 912, height: 600 },
      composited: false,
    }), true, 'ancestor-clipped video translating with unchanged size and offset should update in place');
    // Element grows below the fold (513 -> 540) -> retire so object-fit scaling updates
    assert.equal(await stream.moveRegionCrop({
      box: [0, 70, 912, 540],
      rect: { x: 0, y: 120, width: 912, height: 256 },
      viewport: { width: 912, height: 600 },
      composited: false,
    }), false, 'element resizing below the fold must retire clipped direct capture');
    // Transitioning from clipped to unclipped -> retire so viewer re-subscribes on zero-copy unclipped path
    assert.equal(await stream.moveRegionCrop({
      box: [0, 50, 912, 256],
      rect: { x: 0, y: 50, width: 912, height: 256 },
      viewport: { width: 912, height: 600 },
      composited: false,
    }), false, 'clipped -> unclipped transition must retire to switch to zero-copy path');
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 1127: clipped <video> whose inward-even rounded width drops below 16px falls back to screencast', async () => {
  // box width 400, clipped to x=0.7..16.9 -> rect.width = 16.2 (>=16), but left=1, floor(16.9)=16 -> even width = 14 (<16)
  const h = makeRegionHarness({
    viewport: { width: 432, height: 912 },
    box: [-383.1, 100, 400, 225],
    clip: [0.7, 100, 16.2, 225],
  });
  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    assert.equal(h.getScreencastStarts(), 1, 'clipped sliver rounding below 16px must fall back to screencast');
    assert.equal(result.css_width, 14);
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 1127: push-delivery credit after scroll (isSteady()=false) runs publishCurrent() to move or retire instead of livelocking before validate()', async () => {
  const h = makeRegionHarness({
    viewport: { width: 432, height: 912 },
    box: [0, 80, 432, 243],
  });
  h.host.inputEpochs = new Map();
  h.host.inputChangedAt = new Map();
  h.host.scrolling = new Map();
  h.host.compositorFor = async (_tab, s) => s.regionSource;
  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    const display = h.host.displays.get(result.subscription_id);
    assert.ok(display);
    // Simulate a page scroll that clips the video half off the top of the viewport:
    // Mirror2 bumps stream.movedAt and calls regions.endDirectLeases(stream) so regionLease.isSteady() flips to false.
    h.setGeometry({ box: [0, -105, 432, 243], clip: [0, -105, 432, 243] });
    h.stream.movedAt = 999;
    h.regions.endDirectLeases(h.stream);
    assert.equal(display.regionLease.isSteady(), false, 'scroll must flip isSteady() to false');

    // A push credit MUST run publishCurrent() -> validate() -> retire('geometry_size') rather than
    // silently returning frame_sent:false at !currentBinding() and leaving the lease deadlocked forever.
    const reply = await displayCredit(
      h.host,
      display,
      { tab_id: 'tab-1', generation: 1, after_sequence: 0, push: { reset: false } },
      new AbortController().signal,
    );
    assert.equal(reply.frame_sent, false);
    assert.equal(display.regionLease.isAlive(), false, 'push credit after clipping scroll must retire the old lease so viewer re-subscribes at the new visible crop');
    assert.equal(h.host.displays.has(result.subscription_id), false, 'retired display must be removed from host.displays');
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('row 2271: a film picture goes out while a page copy holds the line of the place checks', async () => {
  const h = makeRegionHarness({ viewport: { width: 432, height: 912 }, box: [0, 80, 432, 243] });
  h.host.inputEpochs = new Map(); h.host.inputChangedAt = new Map(); h.host.scrolling = new Map();
  h.host.compositorFor = async (_tab, s) => s.regionSource;
  const result = await subscribeScreencastRegion(h.host, {
    op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
    codecs: ['chariox-relay-binary-v96', 'chariox-video-dependencies-v1'],
    target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
  }, 'scope-1', undefined, { Screencast: h.FakeScreencast });
  let copied;
  try {
    const display = h.host.displays.get(result.subscription_id);
    assert.equal(display.regionSource.preencoded, true, 'the film comes from its own element');
    await new Promise(resolve => setTimeout(resolve, 260));
    h.stream.chain = new Promise(resolve => { copied = resolve; });
    const credit = displayCredit(h.host, display, { tab_id: 'tab-1', generation: 1, after_sequence: 0, push: { reset: false } }, new AbortController().signal);
    const reply = await Promise.race([credit, new Promise(resolve => setTimeout(resolve, 500, 'waits for the page copy'))]);
    assert.equal(reply.frame_sent, true, String(reply));
  } finally {
    copied?.();
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

function makeSolidPng(width, height, r, g, b) {
  const pixels = Buffer.alloc(width * height * 4);
  for (let i = 0; i < pixels.length; i += 4) {
    pixels[i] = r; pixels[i + 1] = g; pixels[i + 2] = b; pixels[i + 3] = 255;
  }
  return encodePng(width, height, pixels).toString('base64');
}

test('Row 1301 P2: scrolling a paused clipped video remeasures before exact readback and never publishes a stale-crop PNG', async () => {
  const h = makeRegionHarness({
    viewport: { width: 432, height: 912 },
    box: [-100, 80, 532, 243],
  });
  let pageY = 0;
  const screenshotClips = [];
  const origSend = h.host.browser.connection.send;
  h.host.browser.connection.send = async (method, params, sessionId) => {
    if (method === 'Page.getLayoutMetrics') {
      return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
    }
    return origSend(method, params, sessionId);
  };
  h.host.inputEpochs = new Map([['tab-1', 1]]);
  h.host.inputChangedAt = new Map();
  h.host.scrolling = new Map();
  h.host.compositorFor = async (_tab, s) => s.regionSource;
  h.host.screenshot = async (_tab, box) => { const clip = pageClip(box);
    screenshotClips.push({ ...clip });
    const w = Math.round(clip.width * clip.scale), ht = Math.round(clip.height * clip.scale);
    // Return distinct RGBA pixels: green (0,200,0) for video page y=80, red (220,0,0) for stale y!=80 outside video.
    const isVideo = Math.round(clip.y) === 80;
    return {
      document_id: 'doc-1',
      device_scale_factor: clip.scale,
      data_base64: makeSolidPng(w, ht, isVideo ? 0 : 220, isVideo ? 200 : 0, 0),
    };
  };

  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    const display = h.host.displays.get(result.subscription_id);
    assert.ok(display);
    // 1. Deliver initial keyframe so stream.previous is populated, then hold video serial fixed (paused).
    const first = await displayPushCredit(
      h.host, display,
      { tab_id: 'tab-1', generation: 1, after_sequence: 0, push: { reset: true } },
      new AbortController().signal,
      { budgetMs: 80 },
    );
    assert.equal(first.frame_sent, true);
    assert.equal(first.display_frame.kind, 'video');

    // 2. Scroll page down 60 CSS px: pageY becomes 60 and video box translates in viewport from y=80 to y=20
    //    (same visible width 432 and height 242 -> in-place moveRegionCrop!). Advance input epoch and mirror movedAt.
    pageY = 60;
    h.setGeometry({ box: [-100, 20, 532, 243], clip: [-100, 20, 532, 243], pageOrigin: { pageX: 0, pageY: 60, scale: 1 } });
    h.host.inputEpochs.set('tab-1', 2);
    h.stream.movedAt = 12345;
    // Fast-forward quiet period on the direct source so NativeRefiner fires exactCapture immediately.
    display.regionSource.changedAt = performance.now() - 5000;

    // 3. Issue push credits until exact still refinement is emitted.
    let exactFrame = null;
    for (let i = 0; i < 12 && !exactFrame; i++) {
      const reply = await displayPushCredit(
        h.host, display,
        { tab_id: 'tab-1', generation: 1, after_sequence: display.sequence, push: { reset: false } },
        new AbortController().signal,
        { budgetMs: 80 },
      );
      if (reply.frame_sent && reply.display_frame?.kind === 'png') exactFrame = reply.display_frame;
      else await new Promise(r => setTimeout(r, 15));
    }
    assert.ok(exactFrame, 'paused scrolled clipped video must emit an exact PNG refinement');
    assert.ok(screenshotClips.length >= 1, 'host.screenshot must have been called');
    const lastClip = screenshotClips.at(-1);
    assert.equal(lastClip.y, 80, `exact screenshot must capture video at page y=80 (pageY 60 + updated cropTop 20), not stale y=${lastClip.y}`);
    const decoded = decodePng(Buffer.from(exactFrame.data_base64, 'base64'));
    assert.deepEqual([...decoded.pixels.subarray(0, 4)], [0, 200, 0, 255], 'emitted PNG pixels must be green (video at y=80), never red (stale y=140 outside video)');
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 1301 P2: scroll between live measurement and Page.getLayoutMetrics with delayed mirror movedAt never publishes adjacent red page rows', async () => {
  const h = makeRegionHarness({
    viewport: { width: 432, height: 912 },
    box: [-100, 80, 532, 243],
  });
  let pageY = 0;
  let scrolledDuringMetrics = false;
  const origSend = h.host.browser.connection.send;
  h.host.browser.connection.send = async (method, params, sessionId) => {
    if (method === 'Page.getLayoutMetrics') {
      // Simulate page-driven scrollTo(0, 45) occurring right AFTER pre-readback lease.isCurrent()
      // and BEFORE the first Page.getLayoutMetrics, while Mirror2 movedAt notification is delayed!
      if (!scrolledDuringMetrics) {
        scrolledDuringMetrics = true;
        pageY = 45;
        h.setGeometry({ box: [-100, 35, 532, 243], clip: [-100, 35, 532, 243], pageOrigin: { pageX: 0, pageY: 45, scale: 1 } });
        // Deliberately do NOT bump h.stream.movedAt so the 250ms publishCurrent cache stays warm!
      }
      return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
    }
    return origSend(method, params, sessionId);
  };
  h.host.inputEpochs = new Map([['tab-1', 1]]);
  h.host.inputChangedAt = new Map();
  h.host.scrolling = new Map();
  h.host.compositorFor = async (_tab, s) => s.regionSource;
  h.host.screenshot = async (_tab, box) => { const clip = pageClip(box);
    const w = Math.round(clip.width * clip.scale), ht = Math.round(clip.height * clip.scale);
    // Video spans page y=80..323 (green); rows below y=323 are red page content.
    const pixels = Buffer.alloc(w * ht * 4);
    for (let row = 0; row < ht; row++) {
      const py = clip.y + row / clip.scale;
      const inVideo = py >= 80 && py < 323;
      for (let col = 0; col < w; col++) {
        const idx = (row * w + col) * 4;
        pixels[idx] = inVideo ? 0 : 220;
        pixels[idx + 1] = inVideo ? 200 : 0;
        pixels[idx + 2] = 0;
        pixels[idx + 3] = 255;
      }
    }
    return { document_id: 'doc-1', device_scale_factor: clip.scale, data_base64: encodePng(w, ht, pixels).toString('base64') };
  };

  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    const display = h.host.displays.get(result.subscription_id);
    assert.ok(display);
    const first = await displayPushCredit(
      h.host, display,
      { tab_id: 'tab-1', generation: 1, after_sequence: 0, push: { reset: true } },
      new AbortController().signal,
      { budgetMs: 80 },
    );
    assert.equal(first.frame_sent, true);
    display.regionSource.changedAt = performance.now() - 5000;

    let exactFrame = null;
    for (let i = 0; i < 16 && !exactFrame; i++) {
      const reply = await displayPushCredit(
        h.host, display,
        { tab_id: 'tab-1', generation: 1, after_sequence: display.sequence, push: { reset: false } },
        new AbortController().signal,
        { budgetMs: 80 },
      );
      if (reply.frame_sent && reply.display_frame?.kind === 'png') exactFrame = reply.display_frame;
      else await new Promise(r => setTimeout(r, 15));
    }
    assert.ok(exactFrame, 'delayed-mirror scrolled paused video must eventually emit a clean exact PNG');
    const decoded = decodePng(Buffer.from(exactFrame.data_base64, 'base64'));
    const lastRowOffset = (decoded.height - 1) * decoded.width * 4;
    assert.deepEqual(
      [...decoded.pixels.subarray(lastRowOffset, lastRowOffset + 4)],
      [0, 200, 0, 255],
      'bottom row of first emitted exact still must be green video pixels, never red adjacent page content',
    );
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 1301 P2: scroll-and-return between live region check and post-readback validation never publishes adjacent red page rows', async () => {
  const h = makeRegionHarness({
    viewport: { width: 432, height: 912 },
    box: [-100, 80, 532, 243],
  });
  let pageY = 0;
  let metricsCalls = 0;
  let bouncePhase = 0; // 0 = before bounce, 1 = scrolled to 45 during metrics, 2 = restored to 0 after second metrics
  const screenshotClips = [];
  const origSend = h.host.browser.connection.send;
  h.host.browser.connection.send = async (method, params, sessionId) => {
    if (method === 'Page.getLayoutMetrics') {
      metricsCalls++;
      if (bouncePhase === 0) {
        // 1. Scroll to y=45 right after pre-readback live check and before the first Page.getLayoutMetrics.
        bouncePhase = 1;
        pageY = 45;
        h.setGeometry({ box: [-100, 35, 532, 243], clip: [-100, 35, 532, 243], pageOrigin: { pageX: 0, pageY: 45, scale: 1 } });
        return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
      }
      if (bouncePhase === 1 && metricsCalls === 2) {
        // 2. Second Page.getLayoutMetrics still sees pageY=45, then page restores scrollTo(0, 0)
        //    immediately before post-readback lease.isCurrent()!
        const reply = { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
        bouncePhase = 2;
        pageY = 0;
        h.setGeometry({ box: [-100, 80, 532, 243], clip: [-100, 80, 532, 243], pageOrigin: { pageX: 0, pageY: 0, scale: 1 } });
        return reply;
      }
      return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
    }
    return origSend(method, params, sessionId);
  };
  h.host.inputEpochs = new Map([['tab-1', 1]]);
  h.host.inputChangedAt = new Map();
  h.host.scrolling = new Map();
  h.host.compositorFor = async (_tab, s) => s.regionSource;
  h.host.screenshot = async (_tab, box) => { const clip = pageClip(box);
    screenshotClips.push({ ...clip });
    const w = Math.round(clip.width * clip.scale), ht = Math.round(clip.height * clip.scale);
    // Video spans page y=80..323 (green); rows below y=323 are red adjacent page content.
    const pixels = Buffer.alloc(w * ht * 4);
    for (let row = 0; row < ht; row++) {
      const py = clip.y + row / clip.scale;
      const inVideo = py >= 80 && py < 323;
      for (let col = 0; col < w; col++) {
        const idx = (row * w + col) * 4;
        pixels[idx] = inVideo ? 0 : 220;
        pixels[idx + 1] = inVideo ? 200 : 0;
        pixels[idx + 2] = 0;
        pixels[idx + 3] = 255;
      }
    }
    return { document_id: 'doc-1', device_scale_factor: clip.scale, data_base64: encodePng(w, ht, pixels).toString('base64') };
  };

  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    const display = h.host.displays.get(result.subscription_id);
    assert.ok(display);
    const first = await displayPushCredit(
      h.host, display,
      { tab_id: 'tab-1', generation: 1, after_sequence: 0, push: { reset: true } },
      new AbortController().signal,
      { budgetMs: 80 },
    );
    assert.equal(first.frame_sent, true);
    display.regionSource.changedAt = performance.now() - 5000;

    let exactFrame = null;
    for (let i = 0; i < 20 && !exactFrame; i++) {
      const reply = await displayPushCredit(
        h.host, display,
        { tab_id: 'tab-1', generation: 1, after_sequence: display.sequence, push: { reset: false } },
        new AbortController().signal,
        { budgetMs: 80 },
      );
      if (reply.frame_sent && reply.display_frame?.kind === 'png') exactFrame = reply.display_frame;
      else await new Promise(r => setTimeout(r, 15));
    }
    assert.ok(exactFrame, 'scroll-and-return paused video must reject mismatched metrics and emit a clean exact PNG on retry');
    assert.ok(screenshotClips.every(c => Math.round(c.y) === 80), `every screenshot must stay bound to the co-sampled video origin y=80, saw clips=${JSON.stringify(screenshotClips.map(c => c.y))}`);
    const decoded = decodePng(Buffer.from(exactFrame.data_base64, 'base64'));
    const lastRowOffset = (decoded.height - 1) * decoded.width * 4;
    assert.deepEqual(
      [...decoded.pixels.subarray(lastRowOffset, lastRowOffset + 4)],
      [0, 200, 0, 255],
      'bottom row of emitted exact still after scroll-and-return must be green video pixels, never red adjacent page rows',
    );
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 1301 P2: pinned (fixed/sticky) video whose scroll reverses during retry capture never publishes red page rows', async () => {
  for (const mode of ['fixed', 'sticky']) {
    const h = makeRegionHarness({
      viewport: { width: 432, height: 912 },
      box: [-100, 80, 532, 243],
    });
    let pageY = 0;
    let scrollGen = 0;
    let metricsCalls = 0;
    let restoredAfterShot = false;
    const scrollTo = nextY => {
      if (nextY !== pageY) {
        pageY = nextY;
        scrollGen++;
        // Pinned fixed/sticky element keeps viewport box [-100, 80, 532, 243] while page_origin + scroll_gen advance.
        h.setGeometry({ pageOrigin: { pageX: 0, pageY, scale: 1, scroll_gen: scrollGen } });
      }
    };
    const origSend = h.host.browser.connection.send;
    h.host.browser.connection.send = async (method, params, sessionId) => {
      if (method === 'Page.getLayoutMetrics') {
        metricsCalls++;
        if (metricsCalls === 1) {
          // 1. Scroll to 45 before first Page.getLayoutMetrics -> triggers early rejection and retry.
          scrollTo(45);
          return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
        }
        if (metricsCalls === 2) {
          // 2. Retry's pre-screenshot Page.getLayoutMetrics reads 45, then immediately scrolls to 0 before returning.
          const reply = { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
          scrollTo(0);
          return reply;
        }
        if (metricsCalls === 3 && !restoredAfterShot) {
          // 3. Immediately before post-screenshot Page.getLayoutMetrics, restore scroll back to 45.
          restoredAfterShot = true;
          scrollTo(45);
          return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
        }
        return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
      }
      return origSend(method, params, sessionId);
    };
    h.host.inputEpochs = new Map([['tab-1', 1]]);
    h.host.inputChangedAt = new Map();
    h.host.scrolling = new Map();
    h.host.compositorFor = async (_tab, s) => s.regionSource;
    h.host.screenshot = async (_tab, box) => { const clip = pageClip(box);
      const w = Math.round(clip.width * clip.scale), ht = Math.round(clip.height * clip.scale);
      // Pinned video occupies page y in [pageY + 80, pageY + 323) at the instant Chrome captures; outside is red page.
      const videoTop = pageY + 80, videoBottom = pageY + 323;
      const pixels = Buffer.alloc(w * ht * 4);
      for (let row = 0; row < ht; row++) {
        const py = clip.y + row / clip.scale;
        const inVideo = py >= videoTop && py < videoBottom;
        for (let col = 0; col < w; col++) {
          const idx = (row * w + col) * 4;
          pixels[idx] = inVideo ? 0 : 255;
          pixels[idx + 1] = inVideo ? 221 : 0;
          pixels[idx + 2] = 0;
          pixels[idx + 3] = 255;
        }
      }
      return { document_id: 'doc-1', device_scale_factor: clip.scale, data_base64: encodePng(w, ht, pixels).toString('base64') };
    };

    const result = await subscribeScreencastRegion(
      h.host,
      {
        op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
        codecs: ['chariox-relay-binary-v96'],
        target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
      },
      'scope-1',
      undefined,
      { Screencast: h.FakeScreencast },
    );
    try {
      const display = h.host.displays.get(result.subscription_id);
      assert.ok(display);
      const first = await displayPushCredit(
        h.host, display,
        { tab_id: 'tab-1', generation: 1, after_sequence: 0, push: { reset: true } },
        new AbortController().signal,
        { budgetMs: 80 },
      );
      assert.equal(first.frame_sent, true);
      display.regionSource.changedAt = performance.now() - 5000;

      let exactFrame = null;
      for (let i = 0; i < 24 && !exactFrame; i++) {
        const reply = await displayPushCredit(
          h.host, display,
          { tab_id: 'tab-1', generation: 1, after_sequence: display.sequence, push: { reset: false } },
          new AbortController().signal,
          { budgetMs: 80 },
        );
        if (reply.frame_sent && reply.display_frame?.kind === 'png') exactFrame = reply.display_frame;
        else await new Promise(r => setTimeout(r, 15));
      }
      assert.ok(exactFrame, `${mode} pinned video must reject retry bounce via scroll_gen and emit a clean exact PNG`);
      const decoded = decodePng(Buffer.from(exactFrame.data_base64, 'base64'));
      const lastRowOffset = (decoded.height - 1) * decoded.width * 4;
      assert.deepEqual(
        [...decoded.pixels.subarray(lastRowOffset, lastRowOffset + 4)],
        [0, 221, 0, 255],
        `${mode} pinned video bottom row must be green video pixels, never red adjacent page rows after retry bounce`,
      );
    } finally {
      for (const s of [...h.host.displays.values()]) await s.close();
    }
  }
});

function makeObserverVm({ width = 432, height = 912, videoRect = { x: -100, y: 80, width: 532, height: 243 } } = {}) {
  const makeBus = () => {
    const list = [];
    return {
      addEventListener(type, fn, opts) {
        const entry = { type, fn, capture: typeof opts === 'boolean' ? opts : Boolean(opts?.capture) };
        list.push(entry);
        opts?.signal?.addEventListener?.('abort', () => { const i = list.indexOf(entry); if (i >= 0) list.splice(i, 1); }, { once: true });
      },
      removeEventListener(type, fn, opts) {
        const cap = typeof opts === 'boolean' ? opts : Boolean(opts?.capture);
        const i = list.findIndex(e => e.type === type && e.fn === fn && e.capture === cap);
        if (i >= 0) list.splice(i, 1);
      },
      dispatch(type, event, captureOnly = false) {
        for (const e of [...list]) if (e.type === type && (!captureOnly || e.capture)) e.fn(event);
      },
      count: type => list.filter(e => !type || e.type === type).length,
    };
  };
  const makeEl = (tag, rect) => ({
    nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml', isConnected: true,
    childNodes: [], parentNode: null, parentElement: null, ownerDocument: null, shadowRoot: null,
    clientLeft: 0, clientTop: 0, clientWidth: rect?.width ?? width, clientHeight: rect?.height ?? height,
    scrollLeft: 0, scrollTop: 0, attributes: [], value: '', type: '', validity: { customError: false },
    getAttribute: () => null, hasAttribute: () => false, matches: () => false,
    _rect: rect ? { ...rect, left: rect.x, top: rect.y, right: rect.x + rect.width, bottom: rect.y + rect.height } : { x: 0, y: 0, left: 0, top: 0, right: width, bottom: height, width, height },
    getBoundingClientRect() { return { ...this._rect }; },
  });
  const docBus = makeBus(), winBus = makeBus(), vvBus = makeBus();
  const html = makeEl('html'), body = makeEl('body'), scroller = makeEl('div', { x: 0, y: 0, width, height: 700 });
  const unrelated = makeEl('div', { x: 0, y: 500, width: 300, height: 100 });
  const video = makeEl('video', videoRect);
  video.readyState = 4; video.videoWidth = 1280; video.videoHeight = 720; video.controls = false;
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 't',
    documentElement: html, body, childNodes: [html], activeElement: body,
    styleSheets: [], adoptedStyleSheets: [], location: { href: 'https://example.com/', hash: '' },
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    getElementsByTagName: () => [], getSelection: () => null,
    addEventListener: docBus.addEventListener, removeEventListener: docBus.removeEventListener,
  };
  html.ownerDocument = body.ownerDocument = scroller.ownerDocument = unrelated.ownerDocument = video.ownerDocument = doc;
  html.parentNode = doc; html.childNodes = [body];
  body.parentNode = body.parentElement = html; body.childNodes = [scroller, unrelated];
  scroller.parentNode = scroller.parentElement = body; scroller.childNodes = [video];
  unrelated.parentNode = unrelated.parentElement = body;
  video.parentNode = video.parentElement = scroller;
  const visualViewport = {
    pageLeft: 0, pageTop: 0, scale: 1,
    addEventListener: vvBus.addEventListener, removeEventListener: vvBus.removeEventListener,
  };
  const win = {
    document: doc, location: doc.location, scrollX: 0, scrollY: 0, innerWidth: width, innerHeight: height,
    visualViewport,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    getComputedStyle: () => ({
      display: 'block', visibility: 'visible', opacity: '1', transform: 'none', filter: 'none',
      backdropFilter: 'none', rotate: 'none', scale: 'none', translate: 'none', perspective: 'none',
      mixBlendMode: 'normal', clipPath: 'none', maskImage: 'none', webkitMaskImage: 'none', pointerEvents: 'auto',
      backgroundColor: 'transparent', content: 'none', paddingLeft: '0px', paddingTop: '0px',
      paddingRight: '0px', paddingBottom: '0px', fontFamily: 'sans-serif', fontWeight: '400',
      fontStyle: 'normal', fontStretch: '100%', borderTopLeftRadius: '0px', borderTopRightRadius: '0px',
      borderBottomLeftRadius: '0px', borderBottomRightRadius: '0px',
    }),
    addEventListener: winBus.addEventListener, removeEventListener: winBus.removeEventListener,
    MutationObserver: class { observe() {} disconnect() {} },
    PerformanceObserver: class { observe() {} disconnect() {} },
    AbortController, URL, TextEncoder, Map, Set, WeakMap, WeakSet, Promise, RegExp, Math, JSON, Object, Array, Number, String, Boolean, Error,
    setTimeout: () => 0, clearTimeout() {},
  };
  const ctx = vm.createContext(win);
  vm.runInContext('globalThis.window = globalThis; globalThis.top = globalThis; document.defaultView = globalThis;', ctx);
  vm.runInContext(mirror2ObserverExpression(), ctx);
  const obs = ctx.__charioxMirror2.get('m1');
  const snap = obs.snapshot([]);
  const videoId = snap.nodes.find(n => n.tag === 'video')?.id;
  assert.ok(videoId, 'observer must register video node');
  const dispatchScroll = (target) => {
    const ev = { target };
    // DOM capture phase visits window then document for any element scroll (even though scroll does not bubble).
    winBus.dispatch('scroll', ev, true);
    docBus.dispatch('scroll', ev, true);
  };
  return {
    win, doc, scroller, unrelated, video, obs, videoId, docBus, winBus, vvBus,
    setWindowScroll(x, y) {
      win.scrollX = x; win.scrollY = y;
      visualViewport.pageLeft = x; visualViewport.pageTop = y;
      dispatchScroll(doc);
    },
    setScrollerOffset(dx, dy) {
      scroller.scrollLeft = dx; scroller.scrollTop = dy;
      video._rect = {
        x: videoRect.x - dx, y: videoRect.y - dy, width: videoRect.width, height: videoRect.height,
        left: videoRect.x - dx, top: videoRect.y - dy, right: videoRect.x - dx + videoRect.width, bottom: videoRect.y - dy + videoRect.height,
      };
      dispatchScroll(scroller);
    },
    scrollUnrelated(dx) {
      unrelated.scrollLeft = dx;
      dispatchScroll(unrelated);
    },
  };
}

test('Row 1301 P2: nested overflow:auto vertical container bounce and horizontal carousel bounce during retry invalidate via capture-phase scroll_gen', async () => {
  for (const kind of ['nested_vertical', 'horizontal_carousel']) {
    const horizontal = kind === 'horizontal_carousel';
    const initialBox = horizontal ? [0, 80, 432, 243] : [-100, 80, 532, 243];
    const vmObs = makeObserverVm({
      width: 432, height: 912,
      videoRect: { x: initialBox[0], y: initialBox[1], width: initialBox[2], height: initialBox[3] },
    });
    const h = makeRegionHarness({ viewport: { width: 432, height: 912 }, box: initialBox });
    // Wire Mirror2Regions directly to the REAL isolated-world observer's regionBoxes()/measureRegion()!
    const readRealBox = () => {
      const m = vmObs.obs.measureRegion(vmObs.videoId);
      return m?.box ? { ...m.box, id: 'n1' } : null;
    };
    h.regions.mirror.regionBoxes = async () => [readRealBox()];
    h.regions.mirror.regionBox = async () => ({ box: readRealBox() });

    let pageY = 0;
    let metricsCalls = 0;
    let bounceStep = 0;
    const origSend = h.host.browser.connection.send;
    h.host.browser.connection.send = async (method, params, sessionId) => {
      if (method === 'Page.getLayoutMetrics') {
        metricsCalls++;
        if (metricsCalls === 1) {
          // Step 1: window scrolls 0 -> 20 after metrics read to force retry via scroll_gen (matches reviewer repro).
          const reply = { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
          pageY = 20; vmObs.setWindowScroll(0, 20);
          return reply;
        }
        if (metricsCalls === 2) {
          pageY = 0; vmObs.setWindowScroll(0, 0);
          return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
        }
        if (metricsCalls === 3 && bounceStep === 0) {
          // Step 2 (retry): after pre-capture metrics read, bounce nested scroller 0 -> 45 so capture reads red outside video.
          const reply = { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
          bounceStep = 1;
          if (horizontal) vmObs.setScrollerOffset(45, 0);
          else vmObs.setScrollerOffset(0, 45);
          return reply;
        }
        if (metricsCalls === 4 && bounceStep === 1) {
          // Step 3: restore nested scroller back to 0 before post-readback metrics + live check!
          bounceStep = 2;
          vmObs.setScrollerOffset(0, 0);
          return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
        }
        return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
      }
      return origSend(method, params, sessionId);
    };
    h.host.inputEpochs = new Map([['tab-1', 1]]);
    h.host.inputChangedAt = new Map();
    h.host.scrolling = new Map();
    h.host.compositorFor = async (_tab, s) => s.regionSource;
    h.host.screenshot = async (_tab, box) => { const clip = pageClip(box);
      const w = Math.round(clip.width * clip.scale), ht = Math.round(clip.height * clip.scale);
      const r = vmObs.video._rect;
      // Current video page-space rect at the instant Chrome renders the screenshot:
      const vx0 = pageY * 0 + r.x, vx1 = r.x + r.width, vy0 = pageY + r.y, vy1 = pageY + r.y + r.height;
      const pixels = Buffer.alloc(w * ht * 4);
      for (let row = 0; row < ht; row++) {
        const py = clip.y + row / clip.scale;
        for (let col = 0; col < w; col++) {
          const px = clip.x + col / clip.scale;
          const inVideo = px >= vx0 && px < vx1 && py >= vy0 && py < vy1;
          const idx = (row * w + col) * 4;
          pixels[idx] = inVideo ? 0 : 255;
          pixels[idx + 1] = inVideo ? 221 : 0;
          pixels[idx + 2] = 0;
          pixels[idx + 3] = 255;
        }
      }
      return { document_id: 'doc-1', device_scale_factor: clip.scale, data_base64: encodePng(w, ht, pixels).toString('base64') };
    };

    const result = await subscribeScreencastRegion(
      h.host,
      {
        op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
        codecs: ['chariox-relay-binary-v96'],
        target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
      },
      'scope-1',
      undefined,
      { Screencast: h.FakeScreencast },
    );
    try {
      const display = h.host.displays.get(result.subscription_id);
      assert.ok(display);
      const first = await displayPushCredit(
        h.host, display,
        { tab_id: 'tab-1', generation: 1, after_sequence: 0, push: { reset: true } },
        new AbortController().signal,
        { budgetMs: 80 },
      );
      assert.equal(first.frame_sent, true);
      display.regionSource.changedAt = performance.now() - 5000;

      let exactFrame = null;
      for (let i = 0; i < 30 && !exactFrame; i++) {
        const reply = await displayPushCredit(
          h.host, display,
          { tab_id: 'tab-1', generation: 1, after_sequence: display.sequence, push: { reset: false } },
          new AbortController().signal,
          { budgetMs: 80 },
        );
        if (reply.frame_sent && reply.display_frame?.kind === 'png') exactFrame = reply.display_frame;
        else await new Promise(res => setTimeout(res, 15));
      }
      assert.ok(exactFrame, `${kind}: must invalidate nested bounce and emit a clean exact PNG on retry`);
      const decoded = decodePng(Buffer.from(exactFrame.data_base64, 'base64'));
      const checkOffset = horizontal
        ? ((Math.floor(decoded.height / 2) * decoded.width) + (decoded.width - 1)) * 4
        : (decoded.height - 1) * decoded.width * 4;
      assert.deepEqual(
        [...decoded.pixels.subarray(checkOffset, checkOffset + 4)],
        [0, 221, 0, 255],
        `${kind}: edge pixel must be green video, never red adjacent container/carousel content`,
      );
      // Verify observer dispose() returns every scroll/resize/visualViewport listener to zero baseline.
      vmObs.obs.dispose();
      assert.equal(vmObs.docBus.count('scroll'), 0);
      assert.equal(vmObs.winBus.count('scroll'), 0);
      assert.equal(vmObs.winBus.count('resize'), 0);
      assert.equal(vmObs.vvBus.count('scroll'), 0);
      assert.equal(vmObs.vvBus.count('resize'), 0);
    } finally {
      for (const s of [...h.host.displays.values()]) await s.close();
    }
  }
});

test('Row 1301 P2: cross-origin iframe internal scroller bounce advances combined page_origin.scroll_gen through MirrorFrames.regionBoxes', async () => {
  const childVm = makeObserverVm({ width: 432, height: 600, videoRect: { x: 0, y: 40, width: 432, height: 243 } });
  const hostOrigin = { pageX: 0, pageY: 0, scale: 1, scroll_gen: 0 };
  const frames = new MirrorFrames({
    host: { browser: {} },
    protectTargets: async () => {},
    evaluate: async (world, expr) => {
      if (world.ref === 'host' && expr.includes('regionShape')) {
        return { id: 'n5', box: [0, 40, 432, 600], clip: [0, 40, 432, 600], contentBox: [0, 40, 432, 600], distorted: true, moved: false, page_origin: { ...hostOrigin } };
      }
      if (world.ref === 'child' && expr.includes('regionBoxes')) {
        return childVm.obs.regionBoxes();
      }
      return [];
    },
  });
  frames.loaderId = async () => 'child-doc';
  frames.hostWorld = () => ({ ref: 'host' });
  const fakeStream = {
    frames: new Map([['n5', { slot: 1, hostSlot: 0, loaderId: 'child-doc', child: { ref: 'child', frame: { id: 'child-frame' } } }]]),
  };

  const h = makeRegionHarness({ viewport: { width: 432, height: 912 }, box: [0, 80, 432, 243], composited: true, regionId: 'n1000000008' });
  const childEntry = {
    slot: 1, hostSlot: 0, loaderId: 'child-doc',
    child: { ref: 'child', frame: { id: 'child-frame' }, connection: h.host.browser.connection, sessionId: 'sess-child', contextId: 9 },
  };
  h.stream.frames.set('n5', childEntry);
  h.stream.frameSlots.set(1, childEntry);
  const readIframeBox = async () => {
    const boxes = await frames.regionBoxes(fakeStream, { ref: 'host' }, h.tab, h.host.protection);
    return boxes.map(b => ({ ...b, id: 'n1000000008' }));
  };
  h.regions.mirror.regionBoxes = readIframeBox;
  h.regions.mirror.regionBox = async () => ({ box: (await readIframeBox())[0] });

  let metricsCalls = 0;
  let bounced = 0;
  const origSend = h.host.browser.connection.send;
  h.host.browser.connection.send = async (method, params, sessionId) => {
    if (method === 'Page.getLayoutMetrics') {
      metricsCalls++;
      if (metricsCalls === 1 && bounced === 0) {
        // After pre-capture metrics, iframe's internal scroller scrolls 0 -> 45 so video moves up inside iframe!
        const reply = { cssVisualViewport: { scale: 1, pageX: 0, pageY: 0 } };
        bounced = 1;
        childVm.setScrollerOffset(0, 45);
        return reply;
      }
      if (metricsCalls === 2 && bounced === 1) {
        // Restore iframe internal scroller back to 0 before post-readback validation!
        bounced = 2;
        childVm.setScrollerOffset(0, 0);
        return { cssVisualViewport: { scale: 1, pageX: 0, pageY: 0 } };
      }
      return { cssVisualViewport: { scale: 1, pageX: 0, pageY: 0 } };
    }
    return origSend(method, params, sessionId);
  };
  h.host.inputEpochs = new Map([['tab-1', 1]]);
  h.host.inputChangedAt = new Map();
  h.host.scrolling = new Map();
  h.host.compositorFor = async (_tab, s) => s.regionSource;
  h.host.screenshot = async (_tab, box) => { const clip = pageClip(box);
    const w = Math.round(clip.width * clip.scale), ht = Math.round(clip.height * clip.scale);
    const vy0 = 40 + childVm.video._rect.y, vy1 = vy0 + childVm.video._rect.height;
    const pixels = Buffer.alloc(w * ht * 4);
    for (let row = 0; row < ht; row++) {
      const py = clip.y + row / clip.scale;
      const inVideo = py >= vy0 && py < vy1;
      for (let col = 0; col < w; col++) {
        const idx = (row * w + col) * 4;
        pixels[idx] = inVideo ? 0 : 255;
        pixels[idx + 1] = inVideo ? 221 : 0;
        pixels[idx + 2] = 0;
        pixels[idx + 3] = 255;
      }
    }
    return { document_id: 'doc-1', device_scale_factor: clip.scale, data_base64: encodePng(w, ht, pixels).toString('base64') };
  };

  // Use ScreencastRegionCapture-style exact callback directly (cross-origin iframe uses screencast path, not DirectVideoCapture).
  let capturedExact = null;
  class CapturingScreencast {
    constructor(opts) {
      this.opts = opts;
      this.region = { css_width: opts.rect.width, css_height: opts.rect.height };
      this.connection = h.host.browser.connection;
      this.sessionId = 'sess-1';
      capturedExact = opts.exact;
    }
    async start() {}
    valid() { return true; }
    subscribe() { return () => {}; }
    sample() { return null; }
    async close() {}
  }

  const sub = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1000000008' },
    },
    'scope-1',
    undefined,
    { Screencast: CapturingScreencast },
  );
  try {
    assert.ok(capturedExact, 'iframe region must wire exact capture callback');
    // Attempt 1 bounces child iframe internal scroller 0 -> 45 -> 0 during capture: MUST reject with busy:true!
    await assert.rejects(
      capturedExact(),
      err => err && err.busy === true,
      'iframe-internal scroller bounce during exact capture must be rejected via combined child scroll_gen',
    );
    // Attempt 2 runs with settled iframe scroller -> succeeds cleanly with green pixels!
    const clean = await capturedExact();
    const decoded = decodePng(Buffer.from(clean.data_base64, 'base64'));
    const lastRowOffset = (decoded.height - 1) * decoded.width * 4;
    assert.deepEqual([...decoded.pixels.subarray(lastRowOffset, lastRowOffset + 4)], [0, 221, 0, 255]);
    childVm.obs.dispose();
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 1301 P2: unrelated auto-scrolling sibling carousel next to a paused video does not bump its scroll_gen or starve exact stills', async () => {
  const vmObs = makeObserverVm({ width: 432, height: 912, videoRect: { x: -100, y: 80, width: 532, height: 243 } });
  const h = makeRegionHarness({ viewport: { width: 432, height: 912 }, box: [-100, 80, 532, 243] });
  const readRealBox = () => {
    const m = vmObs.obs.measureRegion(vmObs.videoId);
    return m?.box ? { ...m.box, id: 'n1' } : null;
  };
  h.regions.mirror.regionBoxes = async () => [readRealBox()];
  h.regions.mirror.regionBox = async () => ({ box: readRealBox() });

  let shots = 0;
  let unrelatedTick = 0;
  const origSend = h.host.browser.connection.send;
  h.host.browser.connection.send = async (method, params, sessionId) => {
    if (method === 'Page.getLayoutMetrics') {
      // Simulate an unrelated auto-scrolling strip ticking on every frame/metrics read while video stays still.
      vmObs.scrollUnrelated(++unrelatedTick);
      return { cssVisualViewport: { scale: 1, pageX: 0, pageY: 0 } };
    }
    return origSend(method, params, sessionId);
  };
  h.host.inputEpochs = new Map([['tab-1', 1]]);
  h.host.inputChangedAt = new Map();
  h.host.scrolling = new Map();
  h.host.compositorFor = async (_tab, s) => s.regionSource;
  h.host.screenshot = async (_tab, box) => { const clip = pageClip(box);
    shots++;
    vmObs.scrollUnrelated(++unrelatedTick);
    const w = Math.round(clip.width * clip.scale), ht = Math.round(clip.height * clip.scale);
    return { document_id: 'doc-1', device_scale_factor: clip.scale, data_base64: makeSolidPng(w, ht, 0, 221, 0) };
  };

  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    const display = h.host.displays.get(result.subscription_id);
    assert.ok(display);
    const first = await displayPushCredit(
      h.host, display,
      { tab_id: 'tab-1', generation: 1, after_sequence: 0, push: { reset: true } },
      new AbortController().signal,
      { budgetMs: 80 },
    );
    assert.equal(first.frame_sent, true);
    display.regionSource.changedAt = performance.now() - 5000;

    let exactFrame = null;
    for (let i = 0; i < 10 && !exactFrame; i++) {
      vmObs.scrollUnrelated(++unrelatedTick);
      const reply = await displayPushCredit(
        h.host, display,
        { tab_id: 'tab-1', generation: 1, after_sequence: display.sequence, push: { reset: false } },
        new AbortController().signal,
        { budgetMs: 80 },
      );
      if (reply.frame_sent && reply.display_frame?.kind === 'png') exactFrame = reply.display_frame;
      else await new Promise(res => setTimeout(res, 15));
    }
    assert.ok(exactFrame, 'unrelated auto-scrolling sibling must never starve paused video exact still');
    assert.equal(shots, 1, `unrelated sibling scrolling should accept the first clean screenshot, got ${shots} shots`);
    vmObs.obs.dispose();
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 1301 P2: flushScroll skips busy unrelated sibling cross-origin iframes and fails closed within host deadline when relevant world is throttled', async () => {
  const h = makeRegionHarness({ viewport: { width: 432, height: 912 }, box: [0, 80, 432, 243] });
  let siblingEvalCalls = 0;
  const siblingTimers = [];
  const slowSiblingConn = {
    isOpen: () => true,
    send: () => {
      siblingEvalCalls++;
      return new Promise(resolve => {
        const t = setTimeout(() => resolve({ result: { value: true } }), 1250);
        siblingTimers.push(t);
      });
    },
  };
  const siblingEntry = {
    slot: 1, hostSlot: 0, loaderId: 'sib-doc',
    child: { ref: 'sib', frame: { id: 'sib-frame' }, connection: slowSiblingConn, sessionId: 'sess-sib', contextId: 99 },
  };
  h.stream.frames.set('n9', siblingEntry);
  h.stream.frameSlots.set(1, siblingEntry);

  let throttleMainFlush = false;
  const hungMainTimers = [];
  const origSend = h.host.browser.connection.send;
  h.host.browser.connection.send = async (method, params, sessionId, opts) => {
    if (method === 'Page.getLayoutMetrics') return { cssVisualViewport: { scale: 1, pageX: 0, pageY: 0 } };
    if (method === 'Runtime.evaluate' && params?.awaitPromise && throttleMainFlush) {
      return new Promise(resolve => {
        const t = setTimeout(() => resolve({ result: { value: true } }), 1500);
        hungMainTimers.push(t);
      });
    }
    return origSend(method, params, sessionId, opts);
  };
  h.host.screenshot = async (_tab, box) => { const clip = pageClip(box);
    const w = Math.round(clip.width * clip.scale), ht = Math.round(clip.height * clip.scale);
    return { document_id: 'doc-1', device_scale_factor: clip.scale, data_base64: makeSolidPng(w, ht, 0, 221, 0) };
  };

  let capturedExact = null;
  class CapturingScreencast {
    constructor(opts) {
      this.opts = opts;
      this.region = { css_width: opts.rect.width, css_height: opts.rect.height };
      this.connection = h.host.browser.connection;
      this.sessionId = 'sess-1';
      capturedExact = opts.exact;
    }
    async start() {}
    valid() { return true; }
    subscribe() { return () => {}; }
    sample() { return null; }
    async close() {}
  }

  const prevDirect = process.env.CHARIOX_BROWSER_DIRECT_VIDEO;
  process.env.CHARIOX_BROWSER_DIRECT_VIDEO = '0';
  try {
    await subscribeScreencastRegion(
      h.host,
      {
        op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
        codecs: ['chariox-relay-binary-v96'],
        target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
      },
      'scope-1',
      undefined,
      { Screencast: CapturingScreencast },
    );
    assert.ok(capturedExact);

    // 1. Busy cross-origin sibling iframe (1250ms hung) must NEVER be touched or delay top-level exact still.
    const t0 = performance.now();
    const clean = await capturedExact();
    const elapsed = performance.now() - t0;
    assert.ok(clean?.data_base64, 'top-level exact still must succeed despite busy sibling iframe');
    assert.equal(siblingEvalCalls, 0, 'top-level region flush must NOT evaluate in unrelated sibling iframe');
    assert.ok(elapsed < 250, `top-level exact still must not wait on 1250ms sibling iframe (took ${elapsed.toFixed(1)}ms)`);

    // 2. When THIS region's own relevant world is throttled/stalled (1500ms), host deadline bounds the wait
    //    and fails closed with busy:true so stale pixels are never admitted on timeout.
    throttleMainFlush = true;
    const t1 = performance.now();
    await assert.rejects(
      capturedExact(),
      err => err && err.busy === true,
      'throttled relevant world flush must fail closed as busy:true instead of admitting unconfirmed pixels',
    );
    const throttledMs = performance.now() - t1;
    assert.ok(throttledMs < 250, `host deadline must bound throttled relevant world flush (took ${throttledMs.toFixed(1)}ms)`);
  } finally {
    if (prevDirect === undefined) delete process.env.CHARIOX_BROWSER_DIRECT_VIDEO;
    else process.env.CHARIOX_BROWSER_DIRECT_VIDEO = prevDirect;
    for (const t of [...siblingTimers, ...hungMainTimers]) clearTimeout(t);
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 1301 P2: light-DOM video projected through a shadow <slot> (including nested slots) counts its shadow scrolling ancestor', async () => {
  for (const nested of [false, true]) {
    const vmObs = makeObserverVm({ width: 432, height: 912, videoRect: { x: -100, y: 80, width: 532, height: 243 } });
    // Reparent video as a light-DOM child of shadowHost, projected through <slot> inside an open shadow root's scrolling div
    // (and for nested=true, projected through a second nested <slot> inside an inner shadow scroller).
    const makeNode = (tag, rect) => ({
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml', isConnected: true,
      childNodes: [], parentNode: null, parentElement: null, ownerDocument: vmObs.doc, shadowRoot: null,
      assignedSlot: null, clientLeft: 0, clientTop: 0, clientWidth: rect.width, clientHeight: rect.height,
      scrollLeft: 0, scrollTop: 0, attributes: [], value: '', type: '', validity: { customError: false },
      getAttribute: () => null, hasAttribute: () => false, matches: () => false,
      _rect: { ...rect, left: rect.x, top: rect.y, right: rect.x + rect.width, bottom: rect.y + rect.height },
      getBoundingClientRect() { return { ...this._rect }; },
    });
    const makeShadowRoot = host => {
      const listeners = [];
      const sr = {
        nodeType: 11, host, parentNode: null, ownerDocument: vmObs.doc, childNodes: [], isConnected: true,
        adoptedStyleSheets: [],
        addEventListener(type, fn, opts) {
          const entry = { type, fn, capture: typeof opts === 'boolean' ? opts : Boolean(opts?.capture) };
          listeners.push(entry);
          opts?.signal?.addEventListener?.('abort', () => { const i = listeners.indexOf(entry); if (i >= 0) listeners.splice(i, 1); }, { once: true });
        },
        removeEventListener() {},
        dispatch(type, ev) { for (const e of [...listeners]) if (e.type === type && e.capture) e.fn(ev); },
      };
      host.shadowRoot = sr;
      return sr;
    };
    const hostEl = makeNode('div', { x: 0, y: 0, width: 432, height: 700 });
    const outerRoot = makeShadowRoot(hostEl);
    const outerScroller = makeNode('div', { x: 0, y: 0, width: 432, height: 700 });
    const outerSlot = makeNode('slot', { x: 0, y: 0, width: 432, height: 700 });
    let activeScroller = outerScroller;
    let activeRoot = outerRoot;
    if (nested) {
      const innerHost = makeNode('div', { x: 0, y: 0, width: 432, height: 700 });
      const innerRoot = makeShadowRoot(innerHost);
      const innerScroller = makeNode('div', { x: 0, y: 0, width: 432, height: 700 });
      const innerSlot = makeNode('slot', { x: 0, y: 0, width: 432, height: 700 });
      outerRoot.childNodes = [outerScroller]; outerScroller.parentNode = outerRoot;
      outerScroller.childNodes = [innerHost]; innerHost.parentNode = innerHost.parentElement = outerScroller;
      innerHost.childNodes = [outerSlot]; outerSlot.parentNode = outerSlot.parentElement = innerHost;
      innerRoot.childNodes = [innerScroller]; innerScroller.parentNode = innerRoot;
      innerScroller.childNodes = [innerSlot]; innerSlot.parentNode = innerSlot.parentElement = innerScroller;
      outerSlot.assignedSlot = innerSlot;
      activeScroller = innerScroller;
      activeRoot = innerRoot;
    } else {
      outerRoot.childNodes = [outerScroller]; outerScroller.parentNode = outerRoot;
      outerScroller.childNodes = [outerSlot]; outerSlot.parentNode = outerSlot.parentElement = outerScroller;
    }
    vmObs.doc.body.childNodes = [hostEl];
    hostEl.parentNode = hostEl.parentElement = vmObs.doc.body;
    hostEl.childNodes = [vmObs.video];
    vmObs.video.parentNode = vmObs.video.parentElement = hostEl;
    vmObs.video.assignedSlot = outerSlot;

    // Re-snapshot so the real observer watches the shadow root(s) and registers the slotted video.
    vmObs.obs.dispose();
    const obs2 = vmObs.win.__charioxMirror2.get(nested ? 'slot-nested' : 'slot-single');
    const snap2 = obs2.snapshot([]);
    const vidId = snap2.nodes.find(n => n.tag === 'video')?.id;
    assert.ok(vidId, 'observer must register slotted light-DOM video');

    const h = makeRegionHarness({ viewport: { width: 432, height: 912 }, box: [-100, 80, 532, 243] });
    const readRealBox = () => {
      const m = obs2.measureRegion(vidId);
      return m?.box ? { ...m.box, id: 'n1' } : null;
    };
    h.regions.mirror.regionBoxes = async () => [readRealBox()];
    h.regions.mirror.regionBox = async () => ({ box: readRealBox() });

    const setShadowScroll = dy => {
      activeScroller.scrollTop = dy;
      vmObs.video._rect = { x: -100, y: 80 - dy, width: 532, height: 243, left: -100, top: 80 - dy, right: 432, bottom: 323 - dy };
      activeRoot.dispatch('scroll', { target: activeScroller });
    };

    let pageY = 0, metricsCalls = 0, bounceStep = 0;
    const origSend = h.host.browser.connection.send;
    h.host.browser.connection.send = async (method, params, sessionId) => {
      if (method === 'Page.getLayoutMetrics') {
        metricsCalls++;
        if (metricsCalls === 1) {
          const reply = { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
          pageY = 20; vmObs.setWindowScroll(0, 20);
          return reply;
        }
        if (metricsCalls === 2) {
          pageY = 0; vmObs.setWindowScroll(0, 0);
          return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
        }
        if (metricsCalls === 3 && bounceStep === 0) {
          const reply = { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
          bounceStep = 1;
          setShadowScroll(45);
          return reply;
        }
        if (metricsCalls === 4 && bounceStep === 1) {
          bounceStep = 2;
          setShadowScroll(0);
          return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
        }
        return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
      }
      return origSend(method, params, sessionId);
    };
    h.host.inputEpochs = new Map([['tab-1', 1]]);
    h.host.inputChangedAt = new Map();
    h.host.scrolling = new Map();
    h.host.compositorFor = async (_tab, s) => s.regionSource;
    h.host.screenshot = async (_tab, box) => { const clip = pageClip(box);
      const w = Math.round(clip.width * clip.scale), ht = Math.round(clip.height * clip.scale);
      const vy0 = pageY + vmObs.video._rect.y, vy1 = vy0 + vmObs.video._rect.height;
      const pixels = Buffer.alloc(w * ht * 4);
      for (let row = 0; row < ht; row++) {
        const py = clip.y + row / clip.scale;
        const inVideo = py >= vy0 && py < vy1;
        for (let col = 0; col < w; col++) {
          const idx = (row * w + col) * 4;
          pixels[idx] = inVideo ? 0 : 255;
          pixels[idx + 1] = inVideo ? 221 : 0;
          pixels[idx + 2] = 0;
          pixels[idx + 3] = 255;
        }
      }
      return { document_id: 'doc-1', device_scale_factor: clip.scale, data_base64: encodePng(w, ht, pixels).toString('base64') };
    };

    const result = await subscribeScreencastRegion(
      h.host,
      {
        op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
        codecs: ['chariox-relay-binary-v96'],
        target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
      },
      'scope-1',
      undefined,
      { Screencast: h.FakeScreencast },
    );
    try {
      const display = h.host.displays.get(result.subscription_id);
      assert.ok(display);
      const first = await displayPushCredit(
        h.host, display,
        { tab_id: 'tab-1', generation: 1, after_sequence: 0, push: { reset: true } },
        new AbortController().signal,
        { budgetMs: 80 },
      );
      assert.equal(first.frame_sent, true);
      display.regionSource.changedAt = performance.now() - 5000;

      let exactFrame = null;
      for (let i = 0; i < 30 && !exactFrame; i++) {
        const reply = await displayPushCredit(
          h.host, display,
          { tab_id: 'tab-1', generation: 1, after_sequence: display.sequence, push: { reset: false } },
          new AbortController().signal,
          { budgetMs: 80 },
        );
        if (reply.frame_sent && reply.display_frame?.kind === 'png') exactFrame = reply.display_frame;
        else await new Promise(res => setTimeout(res, 15));
      }
      assert.ok(exactFrame, `slotted (nested=${nested}): must invalidate shadow scroller bounce and emit clean exact PNG`);
      const decoded = decodePng(Buffer.from(exactFrame.data_base64, 'base64'));
      const lastRowOffset = (decoded.height - 1) * decoded.width * 4;
      assert.deepEqual(
        [...decoded.pixels.subarray(lastRowOffset, lastRowOffset + 4)],
        [0, 221, 0, 255],
        `slotted (nested=${nested}): bottom row must be green video, never red adjacent page rows after shadow scroller bounce`,
      );
      obs2.dispose();
    } finally {
      for (const s of [...h.host.displays.values()]) await s.close();
    }
  }
});

test('Row 1301 P2: deep composed slot+wrapper tree exceeding 512 flat-tree steps still counts an outer scrolling ancestor without silent truncation', async () => {
  const vmObs = makeObserverVm({ width: 432, height: 912, videoRect: { x: -100, y: 80, width: 532, height: 243 } });
  const makeNode = (tag, rect = { x: 0, y: 0, width: 432, height: 700 }) => ({
    nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml', isConnected: true,
    childNodes: [], parentNode: null, parentElement: null, ownerDocument: vmObs.doc, shadowRoot: null,
    assignedSlot: null, clientLeft: 0, clientTop: 0, clientWidth: rect.width, clientHeight: rect.height,
    scrollLeft: 0, scrollTop: 0, attributes: [], value: '', type: '', validity: { customError: false },
    getAttribute: () => null, hasAttribute: () => false, matches: () => false,
    _rect: { ...rect, left: rect.x, top: rect.y, right: rect.x + rect.width, bottom: rect.y + rect.height },
    getBoundingClientRect() { return { ...this._rect }; },
  });
  const makeShadowRoot = host => {
    const sr = {
      nodeType: 11, host, parentNode: null, ownerDocument: vmObs.doc, childNodes: [], isConnected: true,
      adoptedStyleSheets: [],
      addEventListener() {}, removeEventListener() {},
    };
    host.shadowRoot = sr;
    return sr;
  };
  // Exact reviewer topology: outer overflow scroller -> tallChild -> 16 shadow hosts, each with 29 nested wrapper
  // divs + <slot> (16 * 32 = 512 steps before reaching tallChild at 513 and outer scroller at 514!).
  const outerScroller = makeNode('div');
  const tallChild = makeNode('div', { x: 0, y: 0, width: 532, height: 2500 });
  vmObs.doc.body.childNodes = [outerScroller];
  outerScroller.parentNode = outerScroller.parentElement = vmObs.doc.body;
  outerScroller.childNodes = [tallChild];
  tallChild.parentNode = tallChild.parentElement = outerScroller;

  let parent = tallChild;
  let lastSlot = null;
  for (let i = 0; i < 16; i++) {
    const host = makeNode('div');
    parent.childNodes = [host];
    host.parentNode = host.parentElement = parent;
    if (lastSlot) host.assignedSlot = lastSlot;
    const sr = makeShadowRoot(host);
    let cur = sr;
    for (let j = 0; j < 29; j++) {
      const wrap = makeNode('div');
      cur.childNodes = [wrap];
      wrap.parentNode = cur;
      if (cur.nodeType === 1) wrap.parentElement = cur;
      cur = wrap;
    }
    const slot = makeNode('slot');
    cur.childNodes = [slot];
    slot.parentNode = slot.parentElement = cur;
    lastSlot = slot;
    parent = host;
  }
  parent.childNodes = [vmObs.video];
  vmObs.video.parentNode = vmObs.video.parentElement = parent;
  vmObs.video.assignedSlot = lastSlot;

  vmObs.obs.dispose();
  const obs2 = vmObs.win.__charioxMirror2.get('deep-slot');
  const snap2 = obs2.snapshot([]);
  const vidId = snap2.nodes.find(n => n.tag === 'video')?.id;
  assert.ok(vidId, 'observer must register deeply slotted video');

  const h = makeRegionHarness({ viewport: { width: 432, height: 912 }, box: [-100, 80, 532, 243] });
  const readRealBox = () => {
    const m = obs2.measureRegion(vidId);
    return m?.box ? { ...m.box, id: 'n1' } : null;
  };
  h.regions.mirror.regionBoxes = async () => [readRealBox()];
  h.regions.mirror.regionBox = async () => ({ box: readRealBox() });

  const setOuterScroll = dy => {
    outerScroller.scrollTop = dy;
    vmObs.video._rect = { x: -100, y: 80 - dy, width: 532, height: 243, left: -100, top: 80 - dy, right: 432, bottom: 323 - dy };
    vmObs.winBus.dispatch('scroll', { target: outerScroller }, true);
    vmObs.docBus.dispatch('scroll', { target: outerScroller }, true);
  };

  let pageY = 0, metricsCalls = 0, bounceStep = 0;
  const origSend = h.host.browser.connection.send;
  h.host.browser.connection.send = async (method, params, sessionId) => {
    if (method === 'Page.getLayoutMetrics') {
      metricsCalls++;
      if (metricsCalls === 1) {
        const reply = { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
        pageY = 20; vmObs.setWindowScroll(0, 20);
        return reply;
      }
      if (metricsCalls === 2) {
        pageY = 0; vmObs.setWindowScroll(0, 0);
        return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
      }
      if (metricsCalls === 3 && bounceStep === 0) {
        const reply = { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
        bounceStep = 1;
        setOuterScroll(45);
        return reply;
      }
      if (metricsCalls === 4 && bounceStep === 1) {
        bounceStep = 2;
        setOuterScroll(0);
        return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
      }
      return { cssVisualViewport: { scale: 1, pageX: 0, pageY } };
    }
    return origSend(method, params, sessionId);
  };
  h.host.inputEpochs = new Map([['tab-1', 1]]);
  h.host.inputChangedAt = new Map();
  h.host.scrolling = new Map();
  h.host.compositorFor = async (_tab, s) => s.regionSource;
  h.host.screenshot = async (_tab, box) => { const clip = pageClip(box);
    const w = Math.round(clip.width * clip.scale), ht = Math.round(clip.height * clip.scale);
    const vy0 = pageY + vmObs.video._rect.y, vy1 = vy0 + vmObs.video._rect.height;
    const pixels = Buffer.alloc(w * ht * 4);
    for (let row = 0; row < ht; row++) {
      const py = clip.y + row / clip.scale;
      const inVideo = py >= vy0 && py < vy1;
      for (let col = 0; col < w; col++) {
        const idx = (row * w + col) * 4;
        pixels[idx] = inVideo ? 0 : 255;
        pixels[idx + 1] = inVideo ? 221 : 0;
        pixels[idx + 2] = 0;
        pixels[idx + 3] = 255;
      }
    }
    return { document_id: 'doc-1', device_scale_factor: clip.scale, data_base64: encodePng(w, ht, pixels).toString('base64') };
  };

  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    const display = h.host.displays.get(result.subscription_id);
    assert.ok(display);
    const first = await displayPushCredit(
      h.host, display,
      { tab_id: 'tab-1', generation: 1, after_sequence: 0, push: { reset: true } },
      new AbortController().signal,
      { budgetMs: 80 },
    );
    assert.equal(first.frame_sent, true);
    display.regionSource.changedAt = performance.now() - 5000;

    let exactFrame = null;
    for (let i = 0; i < 30 && !exactFrame; i++) {
      const reply = await displayPushCredit(
        h.host, display,
        { tab_id: 'tab-1', generation: 1, after_sequence: display.sequence, push: { reset: false } },
        new AbortController().signal,
        { budgetMs: 80 },
      );
      if (reply.frame_sent && reply.display_frame?.kind === 'png') exactFrame = reply.display_frame;
      else await new Promise(res => setTimeout(res, 15));
    }
    assert.ok(exactFrame, 'deep >512-step slotted video must invalidate outer scroller bounce and emit clean exact PNG');
    const decoded = decodePng(Buffer.from(exactFrame.data_base64, 'base64'));
    const lastRowOffset = (decoded.height - 1) * decoded.width * 4;
    assert.deepEqual(
      [...decoded.pixels.subarray(lastRowOffset, lastRowOffset + 4)],
      [0, 221, 0, 255],
      'bottom row must be green video, never red adjacent page rows when outer scroller sits past 512 flat-tree steps',
    );
    obs2.dispose();
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 3241 C2: uncomposited <video> stays alive across half-outside scroll, scrolling-box clip, layout delta, and scroll back up with zero retirements', async () => {
  const h = makeRegionHarness({
    viewport: { width: 800, height: 600 },
    box: [40, 100, 400, 225],
  });
  // Real Mirror2 observer emits tag:'video' on <video> tile records.
  h.regions.record(h.stream, {
    reset: true,
    nodes: [
      { id: 'doc', parent: null, kind: 'document' },
      { id: 'n1', parent: 'doc', kind: 'tile', tag: 'video' },
    ],
  });
  let regionBoxCalls = 0;
  const origRegionBox = h.regions.mirror.regionBox;
  h.regions.mirror.regionBox = async (...args) => { regionBoxCalls++; return origRegionBox(...args); };
  let resolvedInputAction = null;
  h.regions.mirror.resolveInput = async (_stream, _tab, req) => {
    resolvedInputAction = req.action;
    return { input: req.action, guard: async () => {} };
  };

  const result = await subscribeScreencastRegion(
    h.host,
    {
      op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
      codecs: ['chariox-relay-binary-v96'],
      target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
    },
    'scope-1',
    undefined,
    { Screencast: h.FakeScreencast },
  );
  try {
    const stream = h.host.displays.get(result.subscription_id);
    assert.ok(stream);
    assert.equal(h.getScreencastStarts(), 0, 'uncomposited video must stay on DirectVideoCapture');
    assert.equal(result.css_width, 400);
    assert.equal(result.css_height, 224);
    assert.deepEqual(result.region_offset, { x: 0, y: 0 });
    assert.equal(h.drawCalls.length, 0, 'full-element DirectVideoCapture keeps zero-copy VideoFrame(el) path');

    const callsBeforeScroll = regionBoxCalls;
    // 1) Scroll down so video is half outside the top of the viewport.
    h.setGeometry({ box: [40, -112, 400, 225], clip: null, pageOrigin: { pageX: 0, pageY: 212, scale: 1, scroll_gen: 1 } });
    h.regions.prepareScroll(h.stream, null);
    h.regions.reconcileScroll(h.stream, [{ id: 'n1', box: [40, -112, 400, 225], clip: [40, -112, 400, 225], distorted: false, page_origin: { pageX: 0, pageY: 212, scale: 1, scroll_gen: 1 } }], Date.now(), null);
    assert.equal(stream.regionLease.isAlive(), true, 'video half outside top must stay alive');
    assert.equal(stream.regionLease.isSteady(), true, 'reconcileScrollBox must verify synchronously without invalidating steady state');
    assert.equal(regionBoxCalls, callsBeforeScroll, 'reconcileScrollBox must not need an extra CDP regionBox round-trip');

    // Click inside visible bottom half (y=150 in element space, visible is 112..225) must map to element-local y=150.
    const clickRes = await stream.regionLease.resolveInput({ kind: 'click', x: 50, y: 150, sequence: 1 }, 'scope-1');
    assert.ok(clickRes);
    assert.equal(resolvedInputAction.x, 50);
    assert.equal(resolvedInputAction.y, 150);
    // Click in clipped-off top half (y=20 in element space, clipped at viewport top y=0 -> elem y=112) must be refused.
    await assert.rejects(() => stream.regionLease.resolveInput({ kind: 'click', x: 50, y: 20, sequence: 1 }, 'scope-1'), /region_input/);

    // 2) Sibling layout delta while video sits half outside the bottom of the viewport must reconcile in place.
    h.setGeometry({ box: [40, 488, 400, 225], clip: null, pageOrigin: { pageX: 0, pageY: 400, scale: 1, scroll_gen: 2 } });
    const reconciled = stream.regionLease.reconcileBoxes(
      [{ id: 'n1', box: [40, 488, 400, 225], clip: [40, 488, 400, 225], distorted: false, page_origin: { pageX: 0, pageY: 400, scale: 1, scroll_gen: 2 } }],
      { width: 800, height: 600 },
    );
    assert.equal(reconciled, true, 'reconcileBoxes must keep video alive across layout delta while half outside bottom');

    // 3) Scroll back up into full view: still alive, zero retirements.
    h.setGeometry({ box: [40, 100, 400, 225], clip: null, pageOrigin: { pageX: 0, pageY: 0, scale: 1, scroll_gen: 3 } });
    h.regions.prepareScroll(h.stream, null);
    h.regions.reconcileScroll(h.stream, [{ id: 'n1', box: [40, 100, 400, 225], clip: [40, 100, 400, 225], distorted: false, page_origin: { pageX: 0, pageY: 0, scale: 1, scroll_gen: 3 } }], Date.now(), null);
    assert.equal(stream.regionLease.isAlive(), true);
    assert.equal(stream.regionLease.isSteady(), true);
    assert.equal(h.host.displays.get(result.subscription_id), stream);
  } finally {
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 3241 C2: screencast <video> inside scrolling box updates partial crop in place, skips exact capture while clipped, and restores zero-copy crop on scroll back up', async () => {
  const { ScreencastRegionCapture } = await import('./kernel-browser-screencast-region.mjs');
  const h = makeRegionHarness({
    viewport: { width: 800, height: 600 },
    box: [20, 40, 400, 224],
    clip: [20, 40, 400, 120], // clipped inside an overflow-y:auto scrolling box (only top 120px visible)
  });
  h.regions.record(h.stream, {
    reset: true,
    nodes: [
      { id: 'doc', parent: null, kind: 'document' },
      { id: 'n1', parent: 'doc', kind: 'tile', tag: 'video' },
    ],
  });
  // Force RegionScreencast path (models cross-origin video refused by DirectVideoCapture).
  const prevDirect = process.env.CHARIOX_BROWSER_DIRECT_VIDEO;
  process.env.CHARIOX_BROWSER_DIRECT_VIDEO = '0';
  let screenshotCalls = 0;
  h.host.screenshot = async () => { screenshotCalls++; throw Error('unexpected screenshot while clipped'); };
  try {
    const result = await subscribeScreencastRegion(
      h.host,
      {
        op: 'display_subscribe', tab_id: 'tab-1', generation: 1, bitrate: 4_000_000,
        codecs: ['chariox-relay-binary-v96'],
        target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'n1' },
      },
      'scope-1',
      undefined,
      { Screencast: ScreencastRegionCapture },
    );
    const stream = h.host.displays.get(result.subscription_id);
    assert.ok(stream);
    assert.equal(result.css_width, 400, 'full-element width negotiated even when opened clipped inside scrolling box');
    assert.equal(result.css_height, 224);
    assert.deepEqual(result.region_offset, { x: 0, y: 0 });

    // Initial clipped frame must carry partial crop strictly inside visible [20..420, 40..160].
    const f1 = stream.regionSource.crop({ data_base64: 'AA==', width: 800, height: 600 });
    assert.deepEqual(f1.crop, { x: 20, y: 40, width: 400, height: 120, dstX: 0, dstY: 0, frameWidth: 400, frameHeight: 224 });
    // Exact PNG capture must hold off with busy:true while partially clipped.
    await assert.rejects(() => stream.regionSource.exactCapture(), err => err?.busy === true);
    assert.equal(screenshotCalls, 0);

    // Scroll down inside the scrolling box so top 80px is clipped off (box y=-40, visible clip y=40..184).
    h.setGeometry({ box: [20, -40, 400, 224], clip: [20, 40, 400, 144], pageOrigin: { pageX: 0, pageY: 0, scale: 1, scroll_gen: 1 } });
    h.regions.prepareScroll(h.stream, null);
    h.regions.reconcileScroll(h.stream, [{ id: 'n1', box: [20, -40, 400, 224], clip: [20, 40, 400, 144], distorted: false, page_origin: { pageX: 0, pageY: 0, scale: 1, scroll_gen: 1 } }], Date.now(), null);
    assert.equal(stream.regionLease.isAlive(), true);
    const f2 = stream.regionSource.crop({ data_base64: 'AA==', width: 800, height: 600 });
    assert.deepEqual(f2.crop, { x: 20, y: 40, width: 400, height: 144, dstX: 0, dstY: 80, frameWidth: 400, frameHeight: 224 });

    // Scroll back up to fully visible: switches back to zero-copy unpadded crop!
    h.setGeometry({ box: [20, 40, 400, 224], clip: [20, 40, 400, 224], pageOrigin: { pageX: 0, pageY: 0, scale: 1, scroll_gen: 2 } });
    h.regions.prepareScroll(h.stream, null);
    h.regions.reconcileScroll(h.stream, [{ id: 'n1', box: [20, 40, 400, 224], clip: [20, 40, 400, 224], distorted: false, page_origin: { pageX: 0, pageY: 0, scale: 1, scroll_gen: 2 } }], Date.now(), null);
    assert.equal(stream.regionLease.isAlive(), true);
    const f3 = stream.regionSource.crop({ data_base64: 'AA==', width: 800, height: 600 });
    assert.deepEqual(f3.crop, { x: 20, y: 40, width: 400, height: 224 });
  } finally {
    if (prevDirect === undefined) delete process.env.CHARIOX_BROWSER_DIRECT_VIDEO;
    else process.env.CHARIOX_BROWSER_DIRECT_VIDEO = prevDirect;
    for (const s of [...h.host.displays.values()]) await s.close();
  }
});

test('Row 3241 C2: ScreencastRegionCapture.moveCrop fences pre-scroll cached and in-flight frames from post-scroll crop coordinates', async () => {
  const { ScreencastRegionCapture } = await import('./kernel-browser-screencast-region.mjs');
  const listeners = new Set();
  const sharedSource = {
    closed: false,
    fenced: false,
    serial: 0,
    latest: null,
    now: () => 2000,
    subscribe(fn) { listeners.add(fn); return () => listeners.delete(fn); },
    sample(after = -1) { return this.latest && this.latest.serial > after ? this.latest : null; },
    emit(frame) {
      this.serial = frame.serial;
      this.latest = frame;
      for (const fn of listeners) fn(frame);
    },
  };
  const cap = new ScreencastRegionCapture({
    shared: { ready: Promise.resolve(), source: sharedSource, release: () => {} },
    tab: { tab_id: 'tab-1' },
    scale: 1,
    policy: {},
    rect: { left: 20, top: 200, width: 400, height: 224, cropWidth: 400, cropHeight: 224, dstX: 0, dstY: 0, clipped: false },
    allowed: () => true,
  });
  await cap.start();
  const delivered = [];
  cap.subscribe(f => delivered.push(f));
  try {
    // 1) Pre-scroll frame at t=1000 (serial 1) is delivered with pre-scroll crop y=200.
    sharedSource.emit({ serial: 1, capturedAt: 1000, data_base64: 'PRE1', width: 800, height: 600 });
    assert.equal(delivered.length, 1);
    assert.equal(delivered[0].crop.y, 200);
    assert.equal(cap.sample(0)?.data_base64, 'PRE1');

    // 2) Scroll moves crop synchronously to y=80 at movedAt=2000 before Chrome emits a post-scroll frame.
    cap.moveCrop({ left: 20, top: 80, clipped: false }, 2000);
    // Cached pre-scroll frame (serial 1) must NEVER be returned with the new post-scroll crop y=80.
    assert.equal(cap.sample(-1), null, 'cached pre-scroll frame must be fenced after moveCrop');
    // In-flight pre-scroll CDP frame (serial 2, capturedAt=1990 < 2000) must ALSO be dropped.
    sharedSource.emit({ serial: 2, capturedAt: 1990, data_base64: 'PRE2', width: 800, height: 600 });
    assert.equal(delivered.length, 1, 'in-flight pre-scroll frame must not be emitted at post-scroll crop');
    assert.equal(cap.sample(-1), null, 'sample() must fence in-flight pre-scroll frame');

    // 3) First post-scroll frame (serial 3, capturedAt=2005 >= 2000) IS delivered with post-scroll crop y=80.
    sharedSource.emit({ serial: 3, capturedAt: 2005, data_base64: 'POST', width: 800, height: 600 });
    assert.equal(delivered.length, 2);
    assert.equal(delivered[1].data_base64, 'POST');
    assert.equal(delivered[1].crop.y, 80);
    assert.equal(cap.sample(2)?.data_base64, 'POST');
  } finally {
    await cap.close();
  }
});

test('Row 3241 C2: prepareScroll marks a second viewer lease on the same tab moved so publishCurrent revalidates immediately', async () => {
  const h = makeRegionHarness({
    viewport: { width: 800, height: 600 },
    box: [20, 100, 400, 224],
  });
  const streamB = {
    ...h.stream,
    id: 'm2',
    scope: 'scope-2',
    chain: Promise.resolve(),
    introduced: new Map([['doc', 1], ['n1', 1]]),
    identity: new Map(),
    attrSequence: new Map(),
  };
  h.regions.mirror.service.streams.set('m2', streamB);
  const origRequire = h.regions.mirror.service.require;
  h.regions.mirror.service.require = (id, scope, generation) => {
    if (id === 'm2' && scope === 'scope-2' && generation === h.host.generation) return streamB;
    return origRequire(id, scope, generation);
  };
  h.regions.record(h.stream, { reset: true, nodes: [{ id: 'doc', parent: null, kind: 'document' }, { id: 'n1', parent: 'doc', kind: 'tile', tag: 'video' }] });
  h.regions.record(streamB, { reset: true, nodes: [{ id: 'doc', parent: null, kind: 'document' }, { id: 'n1', parent: 'doc', kind: 'tile', tag: 'video' }] });

  let regionBoxCalls = 0;
  const origRegionBox = h.regions.mirror.regionBox;
  h.regions.mirror.regionBox = async (...args) => { regionBoxCalls++; return origRegionBox(...args); };

  const leaseB = await h.regions.resolve({ mirror_subscription_id: 'm2', generation: 1, document_id: 'doc-1', sequence: 1, region_id: 'n1' }, 'scope-2');
  let endLeaseCalls = 0;
  const displayB = { subscription_id: 'disp-b', observed_by: 'scope-2', tab_id: 'tab-1', sequence: 1, hasShownFrame: true, parked: false, endLease() { endLeaseCalls++; } };
  leaseB.attachDisplay(displayB);
  try {
    const before = regionBoxCalls;
    assert.equal(await leaseB.publishCurrent(), true);
    assert.equal(regionBoxCalls, before, 'steady viewer B uses cache before any scroll');

    // 1) Viewer A (with no video leases of its own -> watch.length === 0) prepares a scroll:
    //    unpinned sibling viewer B must have its direct lease ended AND be marked moved before scrollTo.
    const watch = h.regions.prepareScroll(h.stream, null);
    assert.equal(watch.length, 0, 'viewer A has no active video lease');
    assert.equal(endLeaseCalls, 1, 'prepareScroll must endDirectLease on unpinned sibling viewer B before scrollTo');
    assert.equal(leaseB.isSteady(), false, 'prepareScroll by viewer A must mark viewer B lease moved');

    // 2) Race: viewer B validates mid-scroll (while scrollTo is still in flight), re-establishing steady state at pre-scroll box.
    assert.equal(await leaseB.publishCurrent(), true);
    assert.equal(regionBoxCalls, before + 1, 'viewer B revalidates immediately via regionBox');
    assert.equal(leaseB.isSteady(), true, 'viewer B is steady again at pre-scroll coordinates before scrollTo lands');

    // 3) Post-scrollTo: reconcileScroll runs unconditionally (even when viewer A had watch.length === 0 -> boxes=null),
    //    marking viewer B moved + ending its direct lease again so viewer B cannot keep pre-scroll coordinates.
    h.regions.reconcileScroll(h.stream, null, Date.now(), null);
    assert.equal(endLeaseCalls, 2, 'post-scroll reconcileScroll must endDirectLease on unpinned sibling viewer B again');
    assert.equal(leaseB.isSteady(), false, 'post-scroll reconcileScroll must mark sibling viewer B moved again even when watch.length === 0');
    assert.equal(await leaseB.publishCurrent(), true);
    assert.equal(regionBoxCalls, before + 2, 'viewer B must revalidate again after scrollTo lands');
  } finally {
    await leaseB.close();
  }
});

test('Row 3241 C2: real Mirror2 scroll_to invokes reconcileScroll after scrollTo lands even when scrolling viewer has watch.length === 0 and sibling validated mid-scroll', async () => {
  const { Mirror2 } = await import('./kernel-browser-mirror2.mjs');
  const tab = { tab_id: 'tab-1', target_id: 'tgt-1', document_id: 'doc-1' };
  const connection = { isOpen: () => true, send: async m => m === 'Page.getFrameTree' ? { frameTree: { frame: { id: 'f1', loaderId: tab.document_id } } } : {} };
  const protection = { unknown: false, values: [], targets: [] };
  const makeStream = (id, scope) => ({
    id, tab_id: tab.tab_id, scope, wire: 2, document_id: tab.document_id, generation: 1,
    issued: 1, resetAt: 1, policy: protection, chain: Promise.resolve(),
    frames: new Map(), frameSlots: new Map(), introduced: new Map([['doc', 1], ['n1', 1]]),
    identity: new Map(), attrSequence: new Map(), ownScrolls: new Map(), movedAt: 0,
    world: { connection, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'f1', loaderId: tab.document_id } },
  });
  const streamA = makeStream('mA', 'ownerA');
  const streamB = makeStream('mB', 'ownerB');
  const host = {
    generation: 1, protection,
    tabs: new Map([[tab.tab_id, tab]]), scales: new Map([[tab.tab_id, 2]]), displays: new Map(),
    timing: () => {}, pageSize: () => ({ width: 800, height: 600 }), removeDisplay: async id => { host.displays.delete(id); },
    browser: { connection, documentIdsByTarget: new Map([['tgt-1', tab.document_id]]) },
  };
  const service = {
    host,
    streams: new Map([['mA', streamA], ['mB', streamB]]),
    require(id, scope, gen) {
      const s = this.streams.get(id);
      if (!s || s.scope !== scope || gen !== host.generation) throw Error('foreign');
      return s;
    },
    wake() {},
  };
  const mirror = new Mirror2(service);
  mirror.frames = { loaderId: async () => tab.document_id };
  let regionBoxCalls = 0;
  mirror.regionBoxes = async () => [{ id: 'n1', box: [20, 100, 400, 224], clip: [20, 100, 400, 224], distorted: false, page_origin: { pageX: 0, pageY: 0, scale: 1, scroll_gen: 0 } }];
  mirror.regionBox = async () => {
    regionBoxCalls++;
    return { box: { id: 'n1', box: [20, 100, 400, 224], clip: [20, 100, 400, 224], distorted: false, page_origin: { pageX: 0, pageY: 0, scale: 1, scroll_gen: 0 } } };
  };
  mirror.regions.record(streamA, { reset: true, nodes: [{ id: 'doc', parent: null, kind: 'document' }] });
  mirror.regions.record(streamB, { reset: true, nodes: [{ id: 'doc', parent: null, kind: 'document' }, { id: 'n1', parent: 'doc', kind: 'tile', tag: 'video' }] });

  const leaseB = await mirror.regions.resolve({ mirror_subscription_id: 'mB', generation: 1, document_id: 'doc-1', sequence: 1, region_id: 'n1' }, 'ownerB');
  let endLeaseCalls = 0;
  leaseB.attachDisplay({ subscription_id: 'disp-b', observed_by: 'ownerB', tab_id: 'tab-1', sequence: 1, hasShownFrame: true, parked: false, endLease() { endLeaseCalls++; } });

  // During viewer A's scrollTo RPC (watch.length === 0), viewer B validates at pre-scroll coordinates, resetting isSteady() = true.
  let sawMidScrollEndLease = 0;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.scrollTo(')) {
      sawMidScrollEndLease = endLeaseCalls;
      assert.equal(leaseB.isSteady(), false, 'prepareScroll must mark viewer B moved before scrollTo');
      assert.equal(await leaseB.publishCurrent(), true, 'viewer B validates mid-scroll');
      assert.equal(leaseB.isSteady(), true, 'mid-scroll validation re-establishes steady state');
      return [0, 300];
    }
    return {};
  };

  try {
    const resolved = await mirror.resolveInput(streamA, tab, { subscription_id: 'mA', sequence: 1, action: { kind: 'scroll_to', node_id: null, x: 0, y: 300 } }, 'ownerA');
    await resolved.perform();
    assert.equal(sawMidScrollEndLease, 1, 'unpinned sibling viewer B direct lease must end before scrollTo');
    assert.equal(endLeaseCalls, 2, 'post-scrollTo reconcileScroll must end sibling direct lease again even when watch.length === 0');
    assert.equal(leaseB.isSteady(), false, 'sibling viewer B must be marked moved again after scrollTo lands');
    const beforePost = regionBoxCalls;
    assert.equal(await leaseB.publishCurrent(), true);
    assert.equal(regionBoxCalls, beforePost + 1, 'viewer B must revalidate after scrollTo lands');
  } finally {
    await leaseB.close();
  }
});

test('Row 3241 C3: real observer distorted() checks full effect chain before returning size or local mask, and rejects rotated non-square video & ancestor masks', () => {
  const styles = new Map();
  const baseStyle = {
    display: 'block', visibility: 'visible', opacity: '1', transform: 'none', filter: 'none',
    backdropFilter: 'none', rotate: 'none', scale: 'none', translate: 'none', perspective: 'none',
    mixBlendMode: 'normal', clipPath: 'none', maskImage: 'none', webkitMaskImage: 'none', pointerEvents: 'auto',
    backgroundColor: 'transparent', content: 'none', paddingLeft: '0px', paddingTop: '0px',
    paddingRight: '0px', paddingBottom: '0px', fontFamily: 'sans-serif', fontWeight: '400',
    fontStyle: 'normal', fontStretch: '100%', borderTopLeftRadius: '0px', borderTopRightRadius: '0px',
    borderBottomLeftRadius: '0px', borderBottomRightRadius: '0px',
  };
  const o = makeObserverVm({ width: 800, height: 600, videoRect: { x: 40, y: 40, width: 225, height: 400 } });
  // Non-square layout size 400x225 whose bounding rect is 225x400 (as after transform: rotate(90deg)).
  o.video.offsetWidth = 400;
  o.video.offsetHeight = 225;
  o.win.DOMMatrixReadOnly = class DOMMatrixReadOnly {
    constructor(t) {
      const m = /^matrix\(([^)]+)\)$/.exec(String(t));
      const nums = m ? m[1].split(',').map(Number) : [1, 0, 0, 1, 0, 0];
      this.is2D = true;
      [this.a, this.b, this.c, this.d, this.e, this.f] = nums;
    }
  };
  o.win.getComputedStyle = el => {
    const merged = { ...baseStyle, ...(styles.get(el) || {}) };
    merged.getPropertyValue = p => merged[p] ?? merged[p.replace(/^-/, '').replace(/-([a-z])/g, (_, c) => c.toUpperCase())] ?? '';
    return merged;
  };

  const readDistorted = () => o.obs.measureRegion(o.videoId).box.distorted;

  // 1) Rotated non-square video: bounding rect differs from layout size AND transform is rotate(90deg) -> MUST return 'transform', not 'size'.
  styles.set(o.video, { transform: 'matrix(0, 1, -1, 0, 0, 0)' });
  assert.equal(readDistorted(), 'transform');

  // 2) Pure size scaling (no transform/filter/opacity/blend/mask anywhere) -> returns 'size'.
  styles.clear();
  assert.equal(readDistorted(), 'size');

  // 3) Video-local mask inside an ancestor with filter/opacity -> unsafe ancestor cause beats local 'mask'.
  o.video._rect = { x: 40, y: 40, left: 40, top: 40, right: 440, bottom: 265, width: 400, height: 225 };
  styles.set(o.video, { maskImage: 'linear-gradient(black, transparent)' });
  styles.set(o.scroller, { opacity: '0.5' });
  assert.equal(readDistorted(), 'opacity_ancestor');
  styles.set(o.scroller, { filter: 'blur(2px)' });
  assert.equal(readDistorted(), 'filter_ancestor');

  // 4) Ancestor mask (even alongside local mask) -> returns 'mask_ancestor' (kept on composited path, NOT direct).
  styles.set(o.scroller, { maskImage: 'linear-gradient(black, transparent)' });
  assert.equal(readDistorted(), 'mask_ancestor');

  // 5) Video-local mask with clean ancestors -> returns 'mask' (safe for direct overlay + syncOverlayMask).
  styles.delete(o.scroller);
  assert.equal(readDistorted(), 'mask');

  o.obs.dispose();
});
