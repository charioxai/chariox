// Row 1218: direct zero-copy VideoFrame(<video>) + WebCodecs H.264 capture and MP-11 fencing.
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { DirectVideoCapture, DirectVideoEncoder, watchDirectVideoReady } from './kernel-browser-direct-video.mjs';
import { BrowserEncoder } from './kernel-browser-webcodecs.mjs';

function makeVideoElement(overrides = {}) {
  const listeners = new Map();
  let nextCb = 1;
  const cbs = new Map();
  const el = {
    localName: 'video',
    isConnected: true,
    mediaKeys: null,
    readyState: 4,
    videoWidth: 1280,
    videoHeight: 720,
    addEventListener(type, fn) { (listeners.get(type) ?? listeners.set(type, new Set()).get(type)).add(fn); },
    removeEventListener(type, fn) { listeners.get(type)?.delete(fn); },
    emitEvent(type) { for (const fn of [...(listeners.get(type) ?? [])]) fn(); },
    listenerCount(type) { return listeners.get(type)?.size ?? 0; },
    requestVideoFrameCallback(fn) { const id = nextCb++; cbs.set(id, fn); return id; },
    cancelVideoFrameCallback(id) { cbs.delete(id); },
    fireVideoFrame() {
      const entries = [...cbs.entries()];
      cbs.clear();
      for (const [, fn] of entries) fn();
    },
    pendingCallbacks() { return cbs.size; },
    ...overrides,
  };
  return el;
}

function makeHarness({ videoOverrides = {}, objectFit = '', throwVideoFrame = false, encoderBehavior = null } = {}) {
  const el = makeVideoElement(videoOverrides);
  const bindings = new Map();
  const cdpCalls = [];
  const listeners = new Set();
  const configured = [];
  let encoderCount = 0, closedEncoders = 0;
  let lastEncoder = null;
  let currentScope = null;
  const scope = {
    setTimeout,
    clearTimeout,
    atob,
    btoa,
    Uint8Array,
    performance: { now: () => 1000 },
    Date: { now: () => 1_700_000_000_000 },
    getComputedStyle: () => ({ objectFit }),
    requestAnimationFrame: () => 1,
    cancelAnimationFrame: () => {},
    VideoFrame: class {
      constructor(source, { timestamp }) {
        if (throwVideoFrame) throw new DOMException('Tainted', 'SecurityError');
        this.source = source;
        this.timestamp = timestamp;
      }
      close() {}
    },
    VideoEncoder: class {
      constructor(opts) {
        encoderCount++;
        this.opts = opts;
        this.state = 'unconfigured';
        this.encodeQueueSize = 0;
        lastEncoder = this;
      }
      configure(cfg) {
        this.cfg = cfg;
        this.state = 'configured';
        configured.push(cfg);
      }
      encode(frame, opts) {
        if (encoderBehavior) {
          encoderBehavior(this, frame, opts);
          return;
        }
        const key = Boolean(opts?.keyFrame);
        queueMicrotask(() => {
          if (this.state !== 'configured') return;
          this.opts.output({
            type: key ? 'key' : 'delta',
            byteLength: key ? 4 : 2,
            copyTo(dst) { dst.set(key ? [1, 2, 3, 4] : [5, 6]); },
          });
        });
      }
      close() {
        this.state = 'closed';
        closedEncoders++;
      }
    },
    __world: {
      mediaNode: id => (id === 'n7' ? el : null),
    },
  };
  scope.globalThis = scope;
  currentScope = scope;
  const context = vm.createContext(scope);
  const connection = {
    subscribe(fn) { listeners.add(fn); return () => listeners.delete(fn); },
    emitCdp(message) { for (const fn of [...listeners]) fn(message); },
    async send(method, params, sessionId) {
      cdpCalls.push({ method, params, sessionId });
      if (method === 'Runtime.addBinding') {
        bindings.set(params.name, payload => {
          connection.emitCdp({
            sessionId,
            method: 'Runtime.bindingCalled',
            params: { name: params.name, payload, executionContextId: params.executionContextId },
          });
        });
        scope[params.name] = bindings.get(params.name);
        return {};
      }
      if (method === 'Runtime.removeBinding') {
        bindings.delete(params.name);
        delete scope[params.name];
        return {};
      }
      if (method === 'Runtime.evaluate') {
        const value = vm.runInContext(params.expression, context);
        return { result: { value } };
      }
      return {};
    },
  };
  return {
    el, scope: currentScope, connection, cdpCalls, configured,
    get encoderCount() { return encoderCount; },
    get closedEncoders() { return closedEncoders; },
    get lastEncoder() { return lastEncoder; },
  };
}

test('row 1218: DirectVideoCapture encodes initial keyframe and rVFC deltas via Runtime.addBinding and cleans up on close', async () => {
  const h = makeHarness();
  const policy = { unknown: false, values: [], targets: [] };
  const registered = new Set();
  const frames = [];
  const cap = new DirectVideoCapture({
    connection: h.connection,
    sessionId: 'sess-1',
    executionContextId: 42,
    uniqueContextId: 'uniq-42',
    worldRef: '__world',
    tab: { tab_id: 'tab-1', document_id: 'doc-1' },
    regionId: 'n7',
    width: 818,
    height: 460,
    bitrate: 8_000_000,
    policy,
    allowed: p => p === policy,
    now: () => 1_700_000_000_000,
    onRegister: s => registered.add(s),
    onUnregister: s => registered.delete(s),
  });
  cap.subscribe(f => frames.push(f));
  assert.equal(await cap.start(), true);
  assert.equal(registered.has(cap), true);
  // Uses uniqueContextId in Runtime.evaluate for cross-site document safety.
  const evalCall = h.cdpCalls.find(c => c.method === 'Runtime.evaluate');
  assert.equal(evalCall.params.uniqueContextId, 'uniq-42');
  assert.equal(evalCall.params.contextId, undefined);
  await new Promise(r => setImmediate(r));
  assert.equal(frames.length, 1);
  assert.equal(frames[0].crop.preencoded, true);
  assert.equal(frames[0].crop.key, true);
  assert.equal(frames[0].width, 818);
  assert.equal(frames[0].height, 460);
  assert.equal(frames[0].captured_ms, 1_700_000_000_000);

  // Trigger a new video frame via rVFC -> emits a delta frame without Page.startScreencast.
  h.el.fireVideoFrame();
  await new Promise(r => setImmediate(r));
  assert.equal(frames.length, 2);
  assert.equal(frames[1].crop.key, false);
  assert.equal(h.cdpCalls.some(c => c.method === 'Page.startScreencast'), false);

  // Quality switch (480p -> 720p, same 16:9 aspect) triggers a fresh keyframe without failing.
  h.el.videoWidth = 854; h.el.videoHeight = 480;
  h.el.emitEvent('resize');
  await new Promise(r => setImmediate(r));
  assert.equal(frames.length, 3);
  assert.equal(frames[2].crop.key, true);

  await cap.close();
  assert.equal(registered.has(cap), false);
  assert.equal(h.el.pendingCallbacks(), 0);
  assert.equal(h.el.listenerCount('playing'), 0);
  assert.equal(h.el.listenerCount('resize'), 0);
  assert.equal(h.closedEncoders, 1);
  assert.equal(h.cdpCalls.some(c => c.method === 'Runtime.removeBinding'), true);
});

test('row 1218: DirectVideoCapture refuses unsupported tags, DRM, tainted video, unready video, and aspect mismatch', async () => {
  const cases = [
    { name: 'canvas', opts: { videoOverrides: { localName: 'canvas' } } },
    { name: 'eme_drm', opts: { videoOverrides: { mediaKeys: {} } } },
    { name: 'tainted', opts: { throwVideoFrame: true } },
    { name: 'not_ready', opts: { videoOverrides: { readyState: 1 } } },
    { name: 'aspect_mismatch', opts: { videoOverrides: { videoWidth: 640, videoHeight: 480 } } },
    { name: 'native_controls', opts: { videoOverrides: { controls: true } } },
    { name: 'showing_text_track', opts: { videoOverrides: { textTracks: [{ mode: 'showing' }] } } },
  ];
  for (const tc of cases) {
    const h = makeHarness(tc.opts);
    const policy = { unknown: false, values: [], targets: [] };
    const registered = new Set();
    const cap = new DirectVideoCapture({
      connection: h.connection,
      sessionId: 'sess-1',
      executionContextId: 10,
      worldRef: '__world',
      tab: { tab_id: 'tab-1', document_id: 'doc-1' },
      regionId: 'n7',
      width: 818,
      height: 460,
      bitrate: 8_000_000,
      policy,
      allowed: p => p === policy,
      onRegister: s => registered.add(s),
      onUnregister: s => registered.delete(s),
    });
    assert.equal(await cap.start(), false, `${tc.name} must fall back cleanly`);
    assert.equal(registered.size, 0, `${tc.name} must unregister on refusal`);
    assert.equal(h.encoderCount, 0, `${tc.name} must not open a VideoEncoder`);
  }
});

test('row 1218: DirectVideoCapture hardware encoder error falls back cleanly to prefer-software with a keyframe', async () => {
  const h = makeHarness({
    encoderBehavior(enc, _frame, opts) {
      if (enc.cfg.hardwareAcceleration === 'prefer-hardware') {
        queueMicrotask(() => enc.opts.error(Error('vt error')));
      } else {
        const key = Boolean(opts?.keyFrame);
        queueMicrotask(() => enc.opts.output({
          type: key ? 'key' : 'delta',
          byteLength: 3,
          copyTo(dst) { dst.set([7, 8, 9]); },
        }));
      }
    },
  });
  const policy = { unknown: false, values: [], targets: [] };
  const frames = [];
  const cap = new DirectVideoCapture({
    connection: h.connection,
    sessionId: 'sess-1',
    executionContextId: 11,
    worldRef: '__world',
    tab: { tab_id: 'tab-1', document_id: 'doc-1' },
    regionId: 'n7',
    width: 818,
    height: 460,
    bitrate: 8_000_000,
    policy,
    allowed: p => p === policy,
    now: () => 1_700_000_000_000,
  });
  cap.subscribe(f => frames.push(f));
  assert.equal(await cap.start(), true);
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));
  assert.equal(frames.length, 1);
  assert.equal(frames[0].crop.key, true);
  assert.equal(frames[0].crop.acceleration, 'prefer-software');
  assert.equal(cap.hardwareFallback, true);
  assert.deepEqual(h.configured.map(c => c.hardwareAcceleration), ['prefer-hardware', 'prefer-software']);
  await cap.close();
});

test('row 1218: MP-11 policy fence, navigation, and executionContextDestroyed permanently stop DirectVideoCapture', async () => {
  for (const trigger of ['policy', 'navigation', 'context_destroyed', 'protection_event']) {
    const h = makeHarness();
    const policy = { unknown: false, values: [], targets: [] };
    const frames = [];
    const cap = new DirectVideoCapture({
      connection: h.connection,
      sessionId: 'sess-1',
      executionContextId: 55,
      uniqueContextId: 'uniq-55',
      worldRef: '__world',
      tab: { tab_id: 'tab-1', document_id: 'doc-1' },
      regionId: 'n7',
      width: 818,
      height: 460,
      bitrate: 8_000_000,
      policy,
      allowed: p => p === policy,
      now: () => 1_700_000_000_000,
    });
    cap.subscribe(f => frames.push(f));
    assert.equal(await cap.start(), true);
    await new Promise(r => setImmediate(r));
    assert.equal(frames.length, 1);

    if (trigger === 'policy') cap.fence('policy', true);
    else if (trigger === 'navigation') h.connection.emitCdp({ sessionId: 'sess-1', method: 'Page.frameNavigated', params: { frame: { id: 'main' } } });
    else if (trigger === 'context_destroyed') h.connection.emitCdp({ sessionId: 'sess-1', method: 'Runtime.executionContextDestroyed', params: { executionContextUniqueId: 'uniq-55' } });
    else h.connection.emitCdp({ sessionId: 'sess-1', method: 'DOM.documentUpdated', params: {} });

    assert.equal(cap.valid(), false, `${trigger} must invalidate capture immediately`);
    assert.equal(cap.sample(), null, `${trigger} must clear latest sample`);
    h.el.fireVideoFrame();
    await new Promise(r => setImmediate(r));
    assert.equal(frames.length, 1, `${trigger} must block all further frames`);
    await cap.close();
  }
});

test('row 1218: serial_skipped drops orphan deltas in both DirectVideoCapture and DirectVideoEncoder until keyframe recovers', async () => {
  const h = makeHarness();
  const policy = { unknown: false, values: [], targets: [] };
  const frames = [];
  const cap = new DirectVideoCapture({
    connection: h.connection,
    sessionId: 'sess-1',
    executionContextId: 12,
    worldRef: '__world',
    tab: { tab_id: 'tab-1', document_id: 'doc-1' },
    regionId: 'n7',
    width: 818,
    height: 460,
    bitrate: 8_000_000,
    policy,
    allowed: p => p === policy,
    now: () => 1_700_000_000_000,
  });
  const enc = new DirectVideoEncoder(cap, { bitrate: 8_000_000 });
  cap.subscribe(f => frames.push(f));
  assert.equal(await cap.start(), true);
  await new Promise(r => setImmediate(r));
  assert.equal(frames.length, 1);

  const firstOut = await enc.encode(frames[0].data_base64, 8_000_000, true, 'avc1.420033', [], { crop: frames[0].crop });
  assert.equal(firstOut.key, true);

  // Produce a delta frame, then simulate MotionEncoder dropping a pending delta via serial_skipped.
  h.el.fireVideoFrame();
  await new Promise(r => setImmediate(r));
  assert.equal(frames.length, 2);
  const orphanDelta = frames[1];

  cap.rejected('serial_skipped');
  assert.equal(cap.awaitingKey, true);
  // DirectVideoEncoder must refuse to emit an already-buffered orphan delta while awaitingKey is set.
  await assert.rejects(
    enc.encode(orphanDelta.data_base64, 8_000_000, false, 'avc1.420033', [], { crop: orphanDelta.crop }),
    err => err.busy === true,
  );
  // Next rVFC produces the requested keyframe (forceKey=true) and clears awaitingKey.
  h.el.fireVideoFrame();
  await new Promise(r => setImmediate(r));
  assert.equal(frames.length, 3);
  assert.equal(frames[2].crop.key, true);
  assert.equal(cap.awaitingKey, false);
  const recovered = await enc.encode(frames[2].data_base64, 8_000_000, true, 'avc1.420033', [], { crop: frames[2].crop });
  assert.equal(recovered.key, true);

  // Significant bitrate change (>= 15%) reconfigures encoder in place without tearing it down.
  const encCountBefore = h.encoderCount;
  await enc.encode(frames[2].data_base64, 4_000_000, false, 'avc1.420033', [], { crop: frames[2].crop });
  assert.equal(h.encoderCount, encCountBefore);
  assert.equal(h.configured.at(-1).bitrate, Math.max(200_000, Math.floor(4_000_000 * 0.45)));

  await enc.close();
});

test('row 1218: BrowserEncoder reconfigures bitrate in place without tearing down VideoEncoder and uses Uint8Array.fromBase64 when available', async () => {
  const calls = [];
  const connection = {
    async send(method, params) {
      calls.push({ method, params });
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'frame', loaderId: 'doc1' } } };
      if (method === 'Page.createIsolatedWorld') return { executionContextId: calls.length };
      if (method === 'Runtime.callFunctionOn' && params.awaitPromise) return { result: { value: { data_base64: 'AA==', key: true } } };
      return {};
    },
  };
  const enc = new BrowserEncoder({ async resolvePageTarget() { return { connection, sessionId: 'session' }; } }, 'target', null);
  await enc.encode('AA==', 4_000_000);
  const install = calls.find(c => c.method === 'Runtime.evaluate').params.expression;
  let constructors = 0, closes = 0, fromBase64Calls = 0;
  const configured = [];
  const bitmap = { width: 8, height: 8, close() {} };
  const FakeUint8Array = class extends Uint8Array {
    static fromBase64(b64) { fromBase64Calls++; return new Uint8Array(Buffer.from(b64, 'base64')); }
  };
  const scope = {
    setTimeout, clearTimeout, atob, btoa, Blob, Uint8Array: FakeUint8Array, performance,
    createImageBitmap: async () => bitmap,
    VideoFrame: class { close() {} },
    VideoEncoder: class {
      static async isConfigSupported() { return { supported: true }; }
      constructor(o) { constructors++; this.o = o; }
      configure(cfg) { configured.push(cfg); }
      encode(_f, o) { queueMicrotask(() => this.o.output({ type: o?.keyFrame ? 'key' : 'delta', byteLength: 2, copyTo(dst) { dst.set([1, 2]); } })); }
      close() { closes++; }
    },
  };
  vm.runInNewContext(install, scope);
  await scope.charioxDisplayCodec.encode({ image: 'AA==', bitrate: 4_000_000, codec: 'avc1.420033', reset: false, preferSoftware: true });
  await scope.charioxDisplayCodec.encode({ image: 'AA==', bitrate: 2_000_000, codec: 'avc1.420033', reset: false, preferSoftware: true });
  assert.equal(constructors, 1, 'bitrate change must reconfigure VideoEncoder in place without recreating it');
  assert.equal(closes, 0, 'bitrate change must not close the active VideoEncoder');
  assert.equal(configured.length, 2);
  assert.equal(fromBase64Calls, 2, 'Uint8Array.fromBase64 must be preferred over per-byte atob loop');
  scope.charioxDisplayCodec.close();
  await enc.close();
});

test('row 1218: BrowserEncoder caches isolated world across frames on subscribable connections and invalidates on navigation', async () => {
  let frameTreeCalls = 0, createWorldCalls = 0, loader = 'doc1';
  const listeners = new Set();
  const connection = {
    subscribe(fn) { listeners.add(fn); return () => listeners.delete(fn); },
    emit(msg) { for (const fn of [...listeners]) fn(msg); },
    async send(method, params) {
      if (method === 'Page.getFrameTree') { frameTreeCalls++; return { frameTree: { frame: { id: 'f', loaderId: loader } } }; }
      if (method === 'Page.createIsolatedWorld') { createWorldCalls++; return { executionContextId: createWorldCalls }; }
      if (method === 'Runtime.callFunctionOn' && params.awaitPromise) return { result: { value: { data_base64: 'AQ==', key: true } } };
      return {};
    },
  };
  const enc = new BrowserEncoder({ async resolvePageTarget() { return { connection, sessionId: 'sess-cache' }; } }, 't', null, { preferSoftware: true });
  try {
    await enc.encode('AA==', 4_000_000, true, 'avc1.420033');
    await enc.encode('AA==', 4_000_000, false, 'avc1.420033');
    await enc.encode('AA==', 4_000_000, false, 'avc1.420033');
    assert.equal(frameTreeCalls, 1, 'subscribable connection must reuse cached context without per-frame Page.getFrameTree');
    assert.equal(createWorldCalls, 1);
    loader = 'doc2';
    connection.emit({ sessionId: 'sess-cache', method: 'Page.frameNavigated', params: { frame: { id: 'f' } } });
    await enc.encode('AA==', 4_000_000, false, 'avc1.420033');
    assert.equal(frameTreeCalls, 2, 'main-frame navigation must invalidate cached context');
    assert.equal(createWorldCalls, 2);
  } finally {
    await enc.close();
    assert.equal(listeners.size, 0, 'close must unsubscribe connection listener');
  }
});

test('row 1218: enabling native controls or showing a text track mid-playback immediately fences DirectVideoCapture', async () => {
  for (const mode of ['controls_attr', 'text_track_showing']) {
    let observerCb = null;
    const trackListeners = new Set();
    const tracks = [{ mode: 'hidden' }];
    tracks.addEventListener = (type, fn) => { if (type === 'change') trackListeners.add(fn); };
    tracks.removeEventListener = (type, fn) => { if (type === 'change') trackListeners.delete(fn); };
    const h = makeHarness({ videoOverrides: { controls: false, textTracks: tracks } });
    h.scope.MutationObserver = class {
      constructor(cb) { observerCb = cb; }
      observe() {}
      disconnect() { observerCb = null; }
    };
    const policy = { unknown: false, values: [], targets: [] };
    const cap = new DirectVideoCapture({
      connection: h.connection,
      sessionId: 'sess-overlay',
      executionContextId: 77,
      worldRef: '__world',
      tab: { tab_id: 'tab-1', document_id: 'doc-1' },
      regionId: 'n7',
      width: 818,
      height: 460,
      bitrate: 8_000_000,
      policy,
      allowed: p => p === policy,
      now: () => 1_700_000_000_000,
    });
    assert.equal(await cap.start(), true);
    assert.equal(cap.valid(), true);
    if (mode === 'controls_attr') {
      h.el.controls = true;
      observerCb?.();
    } else {
      tracks[0].mode = 'showing';
      for (const fn of [...trackListeners]) fn();
    }
    assert.equal(cap.valid(), false, `${mode} enabled mid-play must immediately fence direct capture so screencast takes over`);
    assert.equal(trackListeners.size, 0, `${mode} fence must clean up textTracks listener`);
    await cap.close();
  }
});

test('row 1218 fix 4: DirectVideoCapture handles 774x460 fullscreen 16:9 video via OffscreenCanvas object-fit instead of refusing aspect_mismatch', async () => {
  const h = makeHarness({ videoOverrides: { videoWidth: 1280, videoHeight: 720 } });
  const drawCalls = [];
  const fillCalls = [];
  h.scope.OffscreenCanvas = class {
    constructor(w, h2) { this.width = w; this.height = h2; }
    getContext() {
      return {
        fillStyle: '',
        fillRect: (...a) => fillCalls.push({ style: this.fillStyle, args: a }),
        drawImage: (src, ...a) => drawCalls.push({ src, args: a }),
      };
    }
  };
  h.scope.getComputedStyle = () => ({ objectFit: 'contain', backgroundColor: 'rgb(0, 0, 0)' });
  const policy = { unknown: false, values: [], targets: [] };
  const cap = new DirectVideoCapture({
    connection: h.connection,
    sessionId: 'sess-fs',
    executionContextId: 88,
    worldRef: '__world',
    tab: { tab_id: 'tab-1', document_id: 'doc-1' },
    regionId: 'n7',
    width: 774,
    height: 460,
    bitrate: 8_000_000,
    policy,
    allowed: p => p === policy,
    now: () => 1_700_000_000_000,
  });
  const frames = [];
  cap.subscribe(f => frames.push(f));
  assert.equal(await cap.start(), true, '774x460 fullscreen 16:9 video must stay on DirectVideoCapture instead of falling back to Page.startScreencast');
  await new Promise(r => setImmediate(r));
  assert.equal(frames.length, 1);
  assert.equal(frames[0].crop.key, true);
  assert.equal(drawCalls.length, 1, 'aspect mismatch must draw letterboxed frame via OffscreenCanvas');
  // 16:9 fit inside 774x460 -> width=774, height=435.375, centered vertically at dy=12.3125
  const [dx, dy, dw, dh] = drawCalls[0].args;
  assert.equal(Math.round(dx), 0);
  assert.equal(Math.round(dw), 774);
  assert.equal(Math.round(dh), 435);
  assert.ok(Math.abs(dy - (460 - dh) / 2) < 0.01);
  h.el.fireVideoFrame();
  await new Promise(r => setImmediate(r));
  assert.equal(frames.length, 2);
  assert.equal(frames[1].crop.key, false);
  await cap.close();
});

test('row 1218 fix 4: liveRateControl prevents CreditBudget IDR drops and setBitrate retunes in-place without awaitingKey stall', async () => {
  const { MotionEncoder } = await import('./kernel-browser-motion.mjs');
  let clock = 1000;
  const h = makeHarness();
  const policy = { unknown: false, values: [], targets: [] };
  const cap = new DirectVideoCapture({
    connection: h.connection,
    sessionId: 'sess-rate',
    executionContextId: 89,
    worldRef: '__world',
    tab: { tab_id: 'tab-1', document_id: 'doc-1' },
    regionId: 'n7',
    width: 818,
    height: 460,
    bitrate: 8_000_000,
    policy,
    allowed: p => p === policy,
    now: () => 1_700_000_000_000,
  });
  const enc = new DirectVideoEncoder(cap, { bitrate: 8_000_000, now: () => clock });
  assert.equal(enc.liveRateControl, true, 'DirectVideoEncoder must advertise liveRateControl');
  const motion = new MotionEncoder(cap, enc, { bitrate: 8_000_000, codec: 'avc1.420033', now: () => clock });
  assert.equal(await cap.start(), true);
  await new Promise(r => setTimeout(r, 10));
  const f1 = motion.take();
  assert.equal(f1?.encoded?.key, true);

  // Simulate congestion (-20% bitrate) followed by 5s clean ramp (+10%): must NOT force motion.key or drop deltas.
  clock += 600; motion.feedback(8);
  clock += 600; motion.feedback(8);
  assert.equal(motion.key, false, 'CreditBudget congestion cut must not force IDR on liveRateControl WebCodecs encoder');
  assert.equal(cap.awaitingKey, false, 'in-place bitrate retune must not drop deltas via awaitingKey');

  h.el.fireVideoFrame();
  await new Promise(r => setTimeout(r, 10));
  const f2 = motion.take();
  assert.ok(f2 && f2.encoded.key === false, 'delta frame immediately after rate cut must deliver without busy/awaitingKey stall');

  // Small +10% recovery step (< 25% deadband) must NOT invoke setBitrate at all.
  const setBitrateBefore = h.cdpCalls.filter(c => c.method === 'Runtime.evaluate' && c.params.expression.includes('setBitrate')).length;
  clock += 5100; motion.feedback(0);
  clock += 5100; motion.feedback(0);
  h.el.fireVideoFrame();
  await new Promise(r => setTimeout(r, 10));
  const f3 = motion.take();
  assert.ok(f3, 'delta frame after +10% CreditBudget recovery must deliver smoothly');
  const setBitrateAfter = h.cdpCalls.filter(c => c.method === 'Runtime.evaluate' && c.params.expression.includes('setBitrate')).length;
  assert.equal(setBitrateAfter, setBitrateBefore, 'small CreditBudget ramp (<25%) must not churn VideoEncoder.configure');

  await motion.close();
  await cap.close();
});

test('row 1218 fix 4: DirectVideoCapture preserves CSS object-position (0% 0%, 100% 50%, px lengths) and pixel-crops non-centered cover correctly', async () => {
  // Synthetic 200x100 source: left half red [255,0,0], right half blue [0,0,255].
  const srcW = 200, srcH = 100;
  const samplePixel = (objFit, objPos, boxW, boxH, cssW = boxW, cssH = boxH) => {
    const buf = new Uint8ClampedArray(boxW * boxH * 4);
    let drawArgs = null;
    const h = makeHarness({
      videoOverrides: {
        videoWidth: srcW,
        videoHeight: srcH,
        getBoundingClientRect: () => ({ width: cssW, height: cssH, left: 0, top: 0 }),
      },
    });
    h.scope.OffscreenCanvas = class {
      constructor(w, h2) { this.width = w; this.height = h2; }
      getContext() {
        return {
          fillStyle: '#000',
          fillRect: () => buf.fill(0),
          drawImage: (_src, dx, dy, dw, dh) => {
            drawArgs = [dx, dy, dw, dh];
            // Rasterize left-half red / right-half blue source into destination pixel buffer.
            for (let y = 0; y < boxH; y++) {
              const sy = (y - dy) / dh;
              if (sy < 0 || sy >= 1) continue;
              for (let x = 0; x < boxW; x++) {
                const sx = (x - dx) / dw;
                if (sx < 0 || sx >= 1) continue;
                const i = (y * boxW + x) * 4;
                if (sx < 0.5) { buf[i] = 255; buf[i + 1] = 0; buf[i + 2] = 0; buf[i + 3] = 255; }
                else { buf[i] = 0; buf[i + 1] = 0; buf[i + 2] = 255; buf[i + 3] = 255; }
              }
            }
          },
        };
      }
    };
    h.scope.getComputedStyle = () => ({ objectFit: objFit, objectPosition: objPos, backgroundColor: 'rgb(0, 0, 0)' });
    return { h, buf, getDrawArgs: () => drawArgs };
  };

  // Case 1: object-fit: cover; object-position: 0% 0% in 100x100 square -> MUST show only left (red) half, NOT centered red+blue!
  {
    const { h, buf, getDrawArgs } = samplePixel('cover', '0% 0%', 100, 100);
    const policy = { unknown: false, values: [], targets: [] };
    const cap = new DirectVideoCapture({
      connection: h.connection, sessionId: 'sess-pos-left', executionContextId: 90, worldRef: '__world',
      tab: { tab_id: 'tab-1', document_id: 'doc-1' }, regionId: 'n7', width: 100, height: 100,
      bitrate: 4_000_000, policy, allowed: p => p === policy, now: () => 1_700_000_000_000,
    });
    assert.equal(await cap.start(), true);
    await new Promise(r => setImmediate(r));
    assert.deepEqual(getDrawArgs(), [0, 0, 200, 100], '0% 0% cover must anchor left edge at dx=0');
    // Pixel at x=75, y=50 must be RED (from left half of video), not BLUE (which centered crop would paint).
    const px = (50 * 100 + 75) * 4;
    assert.deepEqual([buf[px], buf[px + 1], buf[px + 2]], [255, 0, 0], '0% 0% cover crop must render left-aligned red pixels at x=75');
    await cap.close();
  }

  // Case 2: object-fit: cover; object-position: 100% 50% in 100x100 square -> MUST show only right (blue) half.
  {
    const { h, buf, getDrawArgs } = samplePixel('cover', '100% 50%', 100, 100);
    const policy = { unknown: false, values: [], targets: [] };
    const cap = new DirectVideoCapture({
      connection: h.connection, sessionId: 'sess-pos-right', executionContextId: 91, worldRef: '__world',
      tab: { tab_id: 'tab-1', document_id: 'doc-1' }, regionId: 'n7', width: 100, height: 100,
      bitrate: 4_000_000, policy, allowed: p => p === policy, now: () => 1_700_000_000_000,
    });
    assert.equal(await cap.start(), true);
    await new Promise(r => setImmediate(r));
    assert.deepEqual(getDrawArgs(), [-100, 0, 200, 100], '100% 50% cover must anchor right edge at dx=-100');
    const px = (50 * 100 + 25) * 4;
    assert.deepEqual([buf[px], buf[px + 1], buf[px + 2]], [0, 0, 255], '100% 50% cover crop must render right-aligned blue pixels at x=25');
    await cap.close();
  }

  // Case 3: CSS px object-position scales by device pixel ratio (10px at DPR 2 = 20 device px).
  {
    const { h, getDrawArgs } = samplePixel('fill', '10px 0px', 200, 100, 100, 50);
    const policy = { unknown: false, values: [], targets: [] };
    const cap = new DirectVideoCapture({
      connection: h.connection, sessionId: 'sess-pos-px', executionContextId: 92, worldRef: '__world',
      tab: { tab_id: 'tab-1', document_id: 'doc-1' }, regionId: 'n7', width: 200, height: 100,
      bitrate: 4_000_000, policy, allowed: p => p === policy, now: () => 1_700_000_000_000,
    });
    assert.equal(await cap.start(), true);
    await new Promise(r => setImmediate(r));
    assert.deepEqual(getDrawArgs(), [20, 0, 200, 100], 'px object-position must scale by DPR and apply even under object-fit: fill');
    await cap.close();
  }
});

test('row 1218 fix 5: subframe Page.frameNavigated, same-document navigatedWithinDocument, and unrelated input type mutations do not fence DirectVideoCapture or RegionScreencast, while top-level navigation still does', async () => {
  const { RegionScreencast } = await import('./kernel-browser-screencast-region.mjs');
  const h = makeHarness();
  const policy = { unknown: false, values: [], targets: [] };
  const frames = [];
  const cap = new DirectVideoCapture({
    connection: h.connection,
    sessionId: 'sess-fix5',
    executionContextId: 95,
    uniqueContextId: 'uniq-95',
    worldRef: '__world',
    tab: { tab_id: 'tab-1', document_id: 'doc-1' },
    regionId: 'n7',
    width: 818,
    height: 460,
    bitrate: 4_000_000,
    policy,
    allowed: p => p === policy,
    now: () => 1_700_000_000_000,
  });
  cap.subscribe(f => frames.push(f));
  assert.equal(await cap.start(), true);
  await new Promise(r => setImmediate(r));
  assert.equal(frames.length, 1);

  const scListeners = new Set();
  const scConn = {
    subscribe: fn => { scListeners.add(fn); return () => scListeners.delete(fn); },
    send: async () => ({}),
  };
  const sc = new RegionScreencast({
    connection: scConn,
    sessionId: 'sess-fix5',
    tab: { tab_id: 'tab-1', document_id: 'doc-1' },
    width: 774,
    height: 460,
    policy,
    allowed: p => p === policy,
    now: () => 1_700_000_000_000,
  });
  await sc.start();
  const scGenBefore = sc.generation;

  const benignEvents = [
    { sessionId: 'sess-fix5', method: 'Page.navigatedWithinDocument', params: { frameId: 'main', url: 'https://youtube.com/watch?v=x&t=5', navigationType: 'historyApi' } },
    { sessionId: 'sess-fix5', method: 'Page.navigatedWithinDocument', params: { frameId: 'main', url: 'https://youtube.com/watch?v=x#t=10', navigationType: 'fragment' } },
    { sessionId: 'sess-fix5', method: 'Page.frameNavigated', params: { frame: { id: 'ad-iframe', parentId: 'main', loaderId: 'ad-1', url: 'https://accounts.google.com/ServiceLogin' } } },
    { sessionId: 'sess-fix5', method: 'DOM.attributeModified', params: { nodeId: 42, name: 'type', value: 'search' } },
  ];
  for (const ev of benignEvents) {
    h.connection.emitCdp(ev);
    for (const l of scListeners) l(ev);
  }

  assert.equal(cap.valid(), true, 'subframe navigation, same-document URL update, and unrelated input type mutation must not fence DirectVideoCapture');
  assert.equal(sc.generation, scGenBefore, 'subframe navigation, same-document URL update, and unrelated input type mutation must not fence RegionScreencast');
  h.el.fireVideoFrame();
  await new Promise(r => setImmediate(r));
  assert.equal(frames.length, 2, 'DirectVideoCapture must keep delivering frames after benign subframe/SPA events');

  // Real top-level cross-document navigation MUST still permanently fence both.
  const realNav = { sessionId: 'sess-fix5', method: 'Page.frameNavigated', params: { frame: { id: 'main', loaderId: 'doc-2', url: 'https://youtube.com/other' } } };
  h.connection.emitCdp(realNav);
  for (const l of scListeners) l(realNav);
  assert.equal(cap.valid(), false, 'top-level Page.frameNavigated must permanently fence DirectVideoCapture');
  assert.equal(sc.valid(), false, 'top-level Page.frameNavigated must permanently fence RegionScreencast');

  await cap.close();
  await sc.close();
});

test('row 1218 fix 5: DirectVideoCapture declines padded or bordered <video> so composited capture preserves its content box', async () => {
  for (const style of [
    { objectFit: 'fill', paddingTop: '20px', paddingRight: '20px', paddingBottom: '20px', paddingLeft: '20px' },
    { objectFit: 'contain', borderLeftWidth: '4px' },
  ]) {
    const h = makeHarness({ videoOverrides: { videoWidth: 320, videoHeight: 180 } });
    h.scope.getComputedStyle = () => style;
    const policy = { unknown: false, values: [], targets: [] };
    const cap = new DirectVideoCapture({
      connection: h.connection, sessionId: 'sess-inset', executionContextId: 96, worldRef: '__world',
      tab: { tab_id: 'tab-1', document_id: 'doc-1' }, regionId: 'n7', width: 360, height: 220,
      bitrate: 4_000_000, policy, allowed: p => p === policy, now: () => 1_700_000_000_000,
    });
    assert.equal(await cap.start(), false, 'video with nonzero padding/border must decline DirectVideoCapture');
    await cap.close();
  }

  // Also test dynamic padding added mid-playback fences immediately.
  let currentStyle = { objectFit: 'fill', paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px', paddingLeft: '0px', borderTopWidth: '0px', borderRightWidth: '0px', borderBottomWidth: '0px', borderLeftWidth: '0px' };
  const h = makeHarness({ videoOverrides: { videoWidth: 320, videoHeight: 180 } });
  h.scope.getComputedStyle = () => currentStyle;
  const policy = { unknown: false, values: [], targets: [] };
  const cap = new DirectVideoCapture({
    connection: h.connection, sessionId: 'sess-inset-dyn', executionContextId: 97, worldRef: '__world',
    tab: { tab_id: 'tab-1', document_id: 'doc-1' }, regionId: 'n7', width: 320, height: 180,
    bitrate: 4_000_000, policy, allowed: p => p === policy, now: () => 1_700_000_000_000,
  });
  assert.equal(await cap.start(), true);
  currentStyle = { ...currentStyle, paddingLeft: '20px' };
  h.el.fireVideoFrame();
  await new Promise(r => setImmediate(r));
  assert.equal(cap.valid(), false, 'adding padding mid-playback must immediately fence DirectVideoCapture');
  await cap.close();
});

test('row 1218 fix 6: cold hardware encoder startup latency (2000ms) stays on prefer-hardware instead of falsely tripping software fallback', async () => {
  const timers = [];
  const h = makeHarness({ videoOverrides: { videoWidth: 640, videoHeight: 360 }, delayFirstHwChunk: true });
  h.scope.setTimeout = (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms, cleared: false }); return id; };
  h.scope.clearTimeout = id => { const t = timers.find(x => x.id === id); if (t) t.cleared = true; };
  // Make VideoEncoder hold its first hardware chunk so the hwWatchdog timer is scheduled.
  let hwEncInstance = null;
  h.scope.VideoEncoder = class {
    constructor(init) { this.init = init; this.state = 'unconfigured'; this.encodeQueueSize = 0; }
    configure(cfg) { this.cfg = cfg; this.state = 'configured'; h.configured.push(cfg); if (cfg.hardwareAcceleration === 'prefer-hardware') hwEncInstance = this; }
    encode(_vf, opts) { if (this.cfg.hardwareAcceleration !== 'prefer-hardware') this.init.output({ type: opts?.keyFrame ? 'key' : 'delta', byteLength: 4, copyTo(dst) { dst.set([1, 2, 3, 4]); } }); }
    close() { this.state = 'closed'; }
  };
  const policy = { unknown: false, values: [], targets: [] };
  const cap = new DirectVideoCapture({
    connection: h.connection, sessionId: 'sess-hw-cold', executionContextId: 98, worldRef: '__world',
    tab: { tab_id: 'tab-1', document_id: 'doc-1' }, regionId: 'n7', width: 640, height: 360,
    bitrate: 4_000_000, policy, allowed: p => p === policy, now: () => 1_700_000_000_000,
  });
  const frames = [];
  cap.subscribe(f => frames.push(f));
  assert.equal(await cap.start(), true);
  assert.equal(timers.length, 1, 'hardware watchdog must be armed after first encode');
  assert.ok(timers[0].ms >= 4000, `cold hardware startup watchdog must allow >= 4000ms for VideoToolbox init (got ${timers[0].ms}ms)`);
  // First hardware chunk arrives at ~2000ms (before the 4000ms watchdog) and clears the timer cleanly.
  hwEncInstance.init.output({ type: 'key', byteLength: 4, copyTo(dst) { dst.set([9, 8, 7, 6]); } });
  await new Promise(r => setImmediate(r));
  assert.equal(timers[0].cleared, true, 'first hardware chunk must clear hardware watchdog');
  assert.equal(frames.length, 1);
  assert.equal(frames[0].crop.acceleration, 'prefer-hardware', 'cold-start hardware chunk must stay prefer-hardware');
  assert.deepEqual(h.configured.map(c => c.hardwareAcceleration), ['prefer-hardware']);
  await cap.close();
});

test('Mac direct video accepts the first hardware keyframe after a five-second cold start', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const h = makeHarness({
    encoderBehavior(encoder) {
      if (encoder.cfg.hardwareAcceleration !== 'prefer-hardware') return;
      setTimeout(() => encoder.opts.output({
        type: 'key', byteLength: 1, copyTo(dst) { dst[0] = 1; },
      }), 5500);
    },
  });
  const cap = new DirectVideoCapture({
    connection: h.connection, sessionId: 'mac', executionContextId: 7, worldRef: '__world',
    tab: { tab_id: 'tab', document_id: 'doc' }, regionId: 'n7', width: 818, height: 460,
    bitrate: 4_000_000, allowed: () => true, now: () => 1_700_000_000_000,
    platform: 'darwin',
  });
  t.after(() => cap.close());
  const frames = [];
  cap.subscribe(frame => frames.push(frame));
  assert.equal(await cap.start(), true);
  t.mock.timers.tick(5500);
  assert.deepEqual(h.configured.map(c => c.hardwareAcceleration), ['prefer-hardware']);
  assert.equal(frames.length, 1);
  assert.equal(frames[0].crop.key, true);
  assert.equal(frames[0].crop.acceleration, 'prefer-hardware');
});

for (const platform of ['darwin', 'linux']) test(`${platform} capture delivers presented frames even when Chrome coalesces video callbacks`, async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let total = 1, dropped = 0;
  const h = makeHarness({ videoOverrides: {
    paused: false,
    getVideoPlaybackQuality: () => ({totalVideoFrames: total, droppedVideoFrames: dropped}),
  } });
  const cap = new DirectVideoCapture({
    connection: h.connection, sessionId: 'mac', executionContextId: 7, worldRef: '__world',
    tab: { tab_id: 'tab', document_id: 'doc' }, regionId: 'n7', width: 818, height: 460,
    bitrate: 4_000_000, allowed: () => true, now: () => 1_700_000_000_000, platform,
  });
  t.after(() => cap.close());
  const frames = [];
  cap.subscribe(frame => frames.push(frame));
  assert.equal(await cap.start(), true);
  const advance = async () => {
    t.mock.timers.tick(16);
    await new Promise(resolve => setImmediate(resolve));
  };
  await advance();
  assert.equal(frames.length, 1);
  total++;
  await advance();
  assert.equal(frames.length, 2);
  h.el.fireVideoFrame();
  total++; dropped++;
  await advance();
  assert.equal(frames.length, 2, 'neither late notifications nor dropped frames are new pictures');
  h.el.paused = true;
  await advance();
  h.el.paused = false;
  h.el.emitEvent('playing');
  total++;
  await advance();
  assert.equal(frames.length, 3);
  await cap.close();
  total++;
  await advance();
  assert.equal(frames.length, 3);
});

test('Mac sends Baseline keyframes without a decoder reorder delay', async t => {
  // VideoToolbox quality and realtime parameter sets, 818 x 460. A client
  // with only three outstanding decodes cannot wait for an entire GOP.
  const baseline = '2742001fab40681df1173501010102';
  const lowDelay = '2742001fab40681df1173501010107844235';
  const realtime = '2742001f898a180681df11735010101078402119';
  for (const [platform, sps, expected] of [
    ['darwin', baseline, lowDelay],
    ['darwin', realtime, realtime],
    ['darwin', '2742001f', '2742001f'],
    ['darwin', '2764001fac', '2764001fac'],
    ['linux', baseline, baseline],
  ]) {
    const packet = hex => Buffer.from('00000109f000000001' + hex + '0000000128ce3c8000000125b8', 'hex');
    const data = packet(sps);
    const h = makeHarness({ encoderBehavior(encoder) {
      encoder.opts.output({type: 'key', byteLength: data.length, copyTo(dst) { dst.set(data); }});
    } });
    const cap = new DirectVideoCapture({
      connection: h.connection, sessionId: 'hw', executionContextId: 7, worldRef: '__world',
      tab: { tab_id: 'tab', document_id: 'doc' }, regionId: 'n7', width: 818, height: 460,
      bitrate: 4_000_000, allowed: () => true, now: () => 1_700_000_000_000, platform,
    });
    t.after(() => cap.close());
    assert.equal(await cap.start(), true);
    assert.deepEqual(Buffer.from(cap.sample().data_base64, 'base64'), packet(expected));
    assert.equal(h.configured[0].latencyMode, platform === 'darwin' ? 'quality' : 'realtime');
    await cap.close();
  }
});

test('row 1218: subscribeScreencastRegion closes DirectVideoCapture when cancelled during candidate.start()', async () => {
  const { subscribeScreencastRegion, ScreencastRegionCapture } = await import('./kernel-browser-screencast-region.mjs');
  const controller = new AbortController();
  let stopped = false, removedBinding = false, unsubscribed = false, leaseClosed = false;
  const directConn = {
    subscribe: () => () => { unsubscribed = true; },
    async send(method, params) {
      if (method === 'Runtime.evaluate' && params.expression.includes('installDirectVideoController')) {
        controller.abort();
        return { result: { value: { ok: true, tag: 'video', acceleration: 'prefer-hardware' } } };
      }
      if (method === 'Runtime.evaluate' && params.expression.includes('.stop()')) { stopped = true; return {}; }
      if (method === 'Runtime.removeBinding') { removedBinding = true; return {}; }
      return {};
    },
  };
  const policy = { unknown: false, values: [], targets: [] };
  const host = {
    generation: 2,
    protection: policy,
    scales: new Map([['t', 2]]),
    timing: () => {},
    displayTarget: async () => ({ tab_id: 't', document_id: 'doc', target_id: 'target-1' }),
    screencastFor: async () => { throw Error('cancelled direct video must not open screencast'); },
    mirror: {
      v2: {
        regions: {
          resolve: async () => ({
            tab_id: 't',
            document_id: 'doc',
            binding_id: 'b1',
            sequence: 1,
            device_scale_factor: 2,
            rect: { x: 16, y: 68, width: 818, height: 460 },
            element_offset: { x: 0, y: 0 },
            isCurrent: async () => true,
            close: async () => { leaseClosed = true; },
            directElement: () => ({
              connection: directConn,
              sessionId: 's-dv-cancel',
              executionContextId: 103,
              worldRef: '__world',
              regionId: 'n1',
            }),
          }),
        },
      },
    },
  };
  const command = {
    tab_id: 't',
    generation: 2,
    bitrate: 4_000_000,
    codecs: ['avc1.420033'],
    target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc', sequence: 1, region_id: 'n1' },
  };
  await assert.rejects(
    () => subscribeScreencastRegion(host, command, 'terminal:a', controller.signal, { Screencast: ScreencastRegionCapture }),
    /cancel|abort/i,
  );
  assert.equal(host.directVideoRegions?.size ?? 0, 0, 'cancelled DirectVideoCapture must unregister from host.directVideoRegions');
  assert.equal(stopped, true, 'cancelled DirectVideoCapture must stop the in-page encoder');
  assert.equal(removedBinding, true, 'cancelled DirectVideoCapture must remove its CDP binding');
  assert.equal(unsubscribed, true, 'cancelled DirectVideoCapture must unsubscribe its CDP listener');
  assert.equal(leaseClosed, true, 'cancelled subscription must close its region lease');
});

test('Mac delivery resumes on one independent frame after the motion queue fills', async t => {
  const { MotionEncoder } = await import('./kernel-browser-motion.mjs');
  const h = makeHarness();
  const cap = new DirectVideoCapture({
    platform: 'darwin', connection: h.connection, sessionId: 'session', executionContextId: 12,
    worldRef: '__world', tab: { tab_id: 'tab', document_id: 'doc' }, regionId: 'n7',
    width: 818, height: 460, bitrate: 8_000_000, allowed: () => true,
  });
  const encoder = new DirectVideoEncoder(cap);
  const motion = new MotionEncoder(cap, encoder, { bitrate: 8_000_000, codec: 'avc1.420033' });
  t.after(async () => { await motion.close(); await encoder.close(); });
  const tick = async () => {
    h.el.fireVideoFrame();
    await new Promise(resolve => setImmediate(resolve));
  };
  assert.equal(await cap.start(), true);
  await new Promise(resolve => setImmediate(resolve));
  for (let i = 1; i < motion.maxFrames(); i++) await tick();
  await tick(); // Pending delta.
  await tick(); // Replacing a delta breaks the chain.
  assert.equal(cap.awaitingKey, true);
  await tick(); // An independent frame supersedes the pending delta.
  assert.equal(cap.sample().crop.key, true);
  assert.equal(cap.awaitingKey, false, 'the replacement key should not trigger another request');
  while (motion.take()) await motion.active;
  await tick();
  assert.equal(motion.take().encoded.key, false);
});

test('Row 1301 P2: permanent fence during Runtime.evaluate startup stops the in-page encoder and leaves zero callbacks or listeners', async () => {
  const h = makeHarness();
  const registered = new Set();
  let releaseEval;
  const origSend = h.connection.send.bind(h.connection);
  const connection = {
    subscribe: fn => h.connection.subscribe(fn),
    async send(method, params, sessionId) {
      const reply = await origSend(method, params, sessionId);
      if (method === 'Runtime.evaluate' && params.expression.includes('installDirectVideoController')) {
        // Hold the evaluate reply until the caller triggers a permanent policy fence mid-startup.
        await new Promise(resolve => { releaseEval = resolve; });
      }
      return reply;
    },
  };
  const cap = new DirectVideoCapture({
    connection,
    sessionId: 'session',
    executionContextId: 12,
    worldRef: '__world',
    tab: { tab_id: 'tab', document_id: 'doc' },
    regionId: 'n7',
    width: 640,
    height: 360,
    bitrate: 4_000_000,
    allowed: () => true,
    onRegister: s => registered.add(s),
    onUnregister: s => registered.delete(s),
  });
  const starting = cap.start();
  // Wait for Runtime.evaluate to finish installing the controller in the VM before replying.
  for (let i = 0; i < 20 && !releaseEval; i++) await new Promise(r => setImmediate(r));
  assert.ok(releaseEval, 'install Runtime.evaluate must be in flight');
  // Policy fence fires while install reply is still outstanding!
  cap.fence('policy', true);
  releaseEval();
  assert.equal(await starting, false, 'start() must return false after permanent policy fence during startup');
  await cap.close();
  // Simulate another video frame — an orphaned encoder would still have callbacks/listeners alive.
  h.el.fireVideoFrame();
  assert.equal(registered.size, 0, 'source must be unregistered');
  assert.equal(h.closedEncoders, h.encoderCount, 'in-page VideoEncoder must be closed (never orphaned)');
  assert.ok(h.closedEncoders >= 1, 'at least one encoder was created and closed');
  assert.equal(h.el.pendingCallbacks(), 0, 'zero rVFC callbacks may remain after startup fence');
  assert.equal(h.el.listenerCount('playing'), 0, 'zero playing listeners may remain after startup fence');
});

test('Row 1301 P2: failed in-page configure or arm() unwinds listeners/encoders so later media events cannot restart encoding, and cleans binding residue', async () => {
  // Case A: configure throws synchronously during startup -> returns configure_failed -> restore configure -> fire playing/seeked/resize.
  const h = makeHarness();
  let failConfigure = true;
  const origVideoEncoder = h.scope.VideoEncoder;
  let encodeCalls = 0;
  h.scope.VideoEncoder = class extends origVideoEncoder {
    configure(cfg) {
      if (failConfigure) throw Error('configure_boom');
      return super.configure(cfg);
    }
    encode(frame, opts) {
      encodeCalls++;
      return super.encode(frame, opts);
    }
  };
  const cap = new DirectVideoCapture({
    connection: h.connection,
    sessionId: 'session',
    executionContextId: 12,
    worldRef: '__world',
    tab: { tab_id: 'tab', document_id: 'doc' },
    regionId: 'n7',
    width: 640,
    height: 360,
    bitrate: 4_000_000,
    allowed: () => true,
  });
  assert.equal(await cap.start(), false, 'configure failure must return false');
  await cap.close();
  const encodersAfterFail = h.encoderCount;
  failConfigure = false;
  h.el.emitEvent('playing');
  h.el.emitEvent('seeked');
  h.el.emitEvent('resize');
  assert.equal(h.encoderCount, encodersAfterFail, 'later media events must NOT open a new VideoEncoder after configure_failed');
  assert.equal(encodeCalls, 0, 'later media events must NOT trigger encode() after configure_failed');
  assert.equal(h.el.listenerCount('playing'), 0, 'playing listener must be detached on configure_failed');
  assert.equal(h.el.listenerCount('resize'), 0, 'resize listener must be detached on configure_failed');
  assert.equal(cap.bindingName in h.scope, false, 'binding property must be deleted from globalThis on cleanup');

  // Case B: requestVideoFrameCallback throws inside arm() after controller registration -> must unwind encoder and delete ctlKey.
  const h2 = makeHarness({
    videoOverrides: {
      requestVideoFrameCallback() { throw Error('rvfc_boom'); },
    },
  });
  const cap2 = new DirectVideoCapture({
    connection: h2.connection,
    sessionId: 'session',
    executionContextId: 12,
    worldRef: '__world',
    tab: { tab_id: 'tab', document_id: 'doc' },
    regionId: 'n7',
    width: 640,
    height: 360,
    bitrate: 4_000_000,
    allowed: () => true,
  });
  assert.equal(await cap2.start(), false, 'arm() throw must return false');
  await cap2.close();
  assert.equal(h2.closedEncoders, h2.encoderCount, 'encoder opened before arm() throw must be closed');
  assert.ok(h2.closedEncoders >= 1);
  assert.equal(cap2.ctlKey in h2.scope, false, 'controller global must be removed after arm() throw');
  assert.equal(h2.el.listenerCount('playing'), 0, 'playing listener must be detached after arm() throw');

  // Case C: throwing during listener registration (e.g. 'resize') unwinds earlier listeners so later events never encode.
  const h3 = makeHarness();
  const origAdd = h3.el.addEventListener;
  h3.el.addEventListener = (type, fn) => {
    if (type === 'resize') throw Error('resize_listener_boom');
    return origAdd(type, fn);
  };
  const cap3 = new DirectVideoCapture({
    connection: h3.connection,
    sessionId: 'session',
    executionContextId: 12,
    worldRef: '__world',
    tab: { tab_id: 'tab', document_id: 'doc' },
    regionId: 'n7',
    width: 640,
    height: 360,
    bitrate: 4_000_000,
    allowed: () => true,
  });
  assert.equal(await cap3.start(), false, 'listener registration throw must return false');
  await cap3.close();
  h3.el.emitEvent('playing');
  h3.el.emitEvent('seeked');
  assert.equal(h3.el.listenerCount('playing'), 0, 'earlier playing listener must be detached when resize listener registration throws');
  assert.equal(h3.el.listenerCount('canplay'), 0, 'earlier canplay listener must be detached when resize listener registration throws');
  assert.equal(h3.encoderCount, 0, 'no VideoEncoder may be opened by leaked listeners after listener registration throws');
});

test('Row 1449: direct video encodes immediate seeked/loadeddata, walks Shadow DOM/zero-alpha backgrounds, and retires on addtrack showing captions', async () => {
  // 1. Paused seeked and loadeddata within 100 ms of lastEncodedAt must still encode (not freeze on pre-seek frame).
  let nowMs = 1000;
  let encodedFrames = 0;
  const h1 = makeHarness({
    videoOverrides: { paused: true },
    encoderBehavior(enc, _frame, opts) {
      encodedFrames++;
      const key = Boolean(opts?.keyFrame);
      queueMicrotask(() => {
        if (enc.state !== 'configured') return;
        enc.opts.output({ type: key ? 'key' : 'delta', byteLength: 4, copyTo: d => d.set([1, 2, 3, 4]) });
      });
    },
  });
  h1.scope.performance = { now: () => nowMs };
  const cap1 = new DirectVideoCapture({
    connection: h1.connection, sessionId: 'session', executionContextId: 12, worldRef: '__world',
    tab: { tab_id: 'tab', document_id: 'doc' }, regionId: 'n7', width: 640, height: 360, bitrate: 4_000_000, allowed: () => true,
  });
  assert.equal(await cap1.start(), true);
  assert.equal(encodedFrames, 1, 'initial keyframe encoded');
  nowMs = 1030; // only 30 ms later (< 100 ms)
  h1.el.emitEvent('seeked');
  assert.equal(encodedFrames, 2, 'seeked within 100ms of last encode must encode new frame immediately');
  nowMs = 1055; // only 25 ms later (< 100 ms)
  h1.el.emitEvent('loadeddata');
  assert.equal(encodedFrames, 3, 'loadeddata within 100ms of last encode must encode new frame immediately');
  await cap1.close();
  assert.equal(h1.el.listenerCount('seeked'), 0, 'seeked listener cleaned up');
  assert.equal(h1.el.listenerCount('loadeddata'), 0, 'loadeddata listener cleaned up');

  // 2. effectiveBg() walks Shadow DOM host + assignedSlot and skips zero-alpha colors (rgba(..., 0) / color(... / 0)).
  const fillStyles = [];
  const hostEl = { id: 'host', parentElement: null };
  const shadowRoot = { nodeType: 11, host: hostEl };
  const slotEl = { id: 'slot', parentElement: null, getRootNode: () => shadowRoot };
  const wrapperEl = { id: 'wrapper', parentElement: null, assignedSlot: slotEl };
  const styles = new Map([
    [hostEl, { backgroundColor: 'rgb(245, 246, 248)' }],
    [slotEl, { backgroundColor: 'color(srgb 1 1 1 / 0)' }],
    [wrapperEl, { backgroundColor: 'rgba(255, 255, 255, 0)' }],
  ]);
  const h2 = makeHarness({
    videoOverrides: {
      videoWidth: 1280, videoHeight: 400, // letterboxed in 640x360 so fitCanvas runs
      parentElement: wrapperEl,
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 640, height: 360 }),
    },
    objectFit: 'contain',
  });
  h2.scope.getComputedStyle = node => styles.get(node) ?? { objectFit: 'contain', objectPosition: '50% 50%', backgroundColor: 'rgba(0, 0, 0, 0)' };
  h2.scope.OffscreenCanvas = class {
    constructor(w, h) { this.width = w; this.height = h; }
    getContext() {
      const ctx = {
        fillStyle: '',
        fillRect() { fillStyles.push(ctx.fillStyle); },
        drawImage() {},
      };
      return ctx;
    }
  };
  const cap2 = new DirectVideoCapture({
    connection: h2.connection, sessionId: 'session', executionContextId: 12, worldRef: '__world',
    tab: { tab_id: 'tab', document_id: 'doc' }, regionId: 'n7', width: 640, height: 360, bitrate: 4_000_000, allowed: () => true,
  });
  assert.equal(await cap2.start(), true);
  assert.equal(fillStyles[0], 'rgb(245, 246, 248)', `expected Shadow host background, got ${JSON.stringify(fillStyles)}`);
  await cap2.close();

  // 3. Dynamically adding a showing textTrack ('addtrack') retires DirectVideoCapture and detaches listener on close.
  const trackListeners = new Map();
  const textTracks = Object.assign([], {
    addEventListener(type, fn) { (trackListeners.get(type) ?? trackListeners.set(type, new Set()).get(type)).add(fn); },
    removeEventListener(type, fn) { trackListeners.get(type)?.delete(fn); },
    emit(type) { for (const fn of [...(trackListeners.get(type) ?? [])]) fn(); },
  });
  const h3 = makeHarness({ videoOverrides: { textTracks } });
  const cap3 = new DirectVideoCapture({
    connection: h3.connection, sessionId: 'session', executionContextId: 12, worldRef: '__world',
    tab: { tab_id: 'tab', document_id: 'doc' }, regionId: 'n7', width: 640, height: 360, bitrate: 4_000_000, allowed: () => true,
  });
  assert.equal(await cap3.start(), true);
  assert.equal(cap3.fenced, false);
  textTracks.push({ mode: 'showing' });
  textTracks.emit('addtrack');
  assert.equal(cap3.fenced, true, 'dynamically added showing track must retire DirectVideoCapture');
  assert.equal(trackListeners.get('addtrack')?.size ?? 0, 0, 'addtrack listener must be detached on retire');
  await cap3.close();
});

test('Row 3241 C3: watchDirectVideoReady promotes as soon as same-origin video reaches readyState>=2 and leaves tainted cross-origin videos undisturbed', async () => {
  // 1. Unready same-origin video: DirectVideoCapture records video_not_ready; watchDirectVideoReady fires once readyState>=2.
  const h1 = makeHarness({ videoOverrides: { readyState: 0, videoWidth: 0, videoHeight: 0 } });
  const cap1 = new DirectVideoCapture({
    connection: h1.connection, sessionId: 'session', executionContextId: 12, worldRef: '__world',
    tab: { tab_id: 'tab', document_id: 'doc' }, regionId: 'n7', width: 640, height: 360, bitrate: 4_000_000, allowed: () => true,
  });
  assert.equal(await cap1.start(), false);
  assert.equal(cap1.lastStartReason, 'video_not_ready');
  await cap1.close();

  let readyCount = 0;
  const watcher1 = watchDirectVideoReady({
    connection: h1.connection, sessionId: 'session', executionContextId: 12, worldRef: '__world',
    regionId: 'n7', onReady: () => { readyCount++; },
  });
  await watcher1.start();
  assert.equal(readyCount, 0, 'must not promote while readyState < 2');
  h1.el.readyState = 2;
  h1.el.videoWidth = 1280;
  h1.el.videoHeight = 720;
  h1.el.emitEvent('loadeddata');
  assert.equal(readyCount, 1, 'must promote as soon as video becomes ready and readable');
  assert.equal(h1.el.listenerCount('loadeddata'), 0, 'listeners must detach after promotion');
  await watcher1.close();

  // 2. Unready cross-origin tainted video: VideoFrame throws SecurityError when loaded -> MUST stay refused, NEVER promote.
  const h2 = makeHarness({ videoOverrides: { readyState: 0, videoWidth: 0, videoHeight: 0 }, throwVideoFrame: true });
  let taintedReadyCount = 0;
  const watcher2 = watchDirectVideoReady({
    connection: h2.connection, sessionId: 'session', executionContextId: 12, worldRef: '__world',
    regionId: 'n7', onReady: () => { taintedReadyCount++; },
  });
  await watcher2.start();
  h2.el.readyState = 4;
  h2.el.videoWidth = 1280;
  h2.el.videoHeight = 720;
  h2.el.emitEvent('loadeddata');
  h2.el.emitEvent('canplay');
  h2.el.emitEvent('playing');
  assert.equal(taintedReadyCount, 0, 'tainted cross-origin video must stay refused and never trigger promotion');
  assert.equal(h2.el.listenerCount('loadeddata'), 0, 'listeners must detach once taint is observed');
  await watcher2.close();
});
