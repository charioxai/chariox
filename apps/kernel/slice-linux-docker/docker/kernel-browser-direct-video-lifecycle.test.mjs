// Row 1449: DirectVideoCapture encoder identity, parked hwWatchdog, and oversized chunk keyframe recovery.
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { DirectVideoCapture } from './kernel-browser-direct-video.mjs';

function makeHarness({ encoderBehavior } = {}) {
  const listeners = new Map();
  const cbs = new Map();
  let nextCb = 1;
  const el = {
    localName: 'video',
    isConnected: true,
    mediaKeys: null,
    readyState: 4,
    videoWidth: 1280,
    videoHeight: 720,
    addEventListener(type, fn) { (listeners.get(type) ?? listeners.set(type, new Set()).get(type)).add(fn); },
    removeEventListener(type, fn) { listeners.get(type)?.delete(fn); },
    requestVideoFrameCallback(fn) { const id = nextCb++; cbs.set(id, fn); return id; },
    cancelVideoFrameCallback(id) { cbs.delete(id); },
    fireVideoFrame() {
      const entries = [...cbs.entries()];
      cbs.clear();
      for (const [, fn] of entries) fn();
    },
  };

  const timers = new Map();
  let nextTimer = 1;
  const encoders = [];
  const encodeCalls = [];
  const cdpListeners = new Set();
  const scope = {
    setTimeout(fn, ms) {
      const id = nextTimer++;
      timers.set(id, { fn, ms });
      return id;
    },
    clearTimeout(id) { timers.delete(id); },
    atob,
    btoa,
    Uint8Array,
    performance: { now: () => 1000 },
    Date: { now: () => 1_700_000_000_000 },
    getComputedStyle: () => ({ objectFit: '' }),
    requestAnimationFrame: () => 1,
    cancelAnimationFrame: () => {},
    VideoFrame: class {
      constructor(source, { timestamp }) { this.source = source; this.timestamp = timestamp; }
      close() {}
    },
    VideoEncoder: class {
      constructor(opts) {
        this.opts = opts;
        this.state = 'unconfigured';
        this.encodeQueueSize = 0;
        encoders.push(this);
      }
      configure(cfg) { this.cfg = cfg; this.state = 'configured'; }
      encode(frame, opts) {
        encodeCalls.push({ enc: this, keyFrame: Boolean(opts?.keyFrame) });
        encoderBehavior(this, frame, opts);
      }
      close() { this.state = 'closed'; }
    },
    __world: { mediaNode: id => (id === 'n7' ? el : null) },
  };
  scope.globalThis = scope;
  const context = vm.createContext(scope);
  const connection = {
    subscribe(fn) { cdpListeners.add(fn); return () => cdpListeners.delete(fn); },
    emitCdp(message) { for (const fn of [...cdpListeners]) fn(message); },
    async send(method, params, sessionId) {
      if (method === 'Runtime.addBinding') {
        scope[params.name] = payload => connection.emitCdp({
          sessionId,
          method: 'Runtime.bindingCalled',
          params: { name: params.name, payload, executionContextId: params.executionContextId },
        });
        return {};
      }
      if (method === 'Runtime.removeBinding') {
        delete scope[params.name];
        return {};
      }
      if (method === 'Runtime.evaluate') {
        return { result: { value: vm.runInContext(params.expression, context) } };
      }
      return {};
    },
  };
  const policy = { unknown: false, values: [], targets: [] };
  const cap = new DirectVideoCapture({
    connection,
    sessionId: 'sess-1',
    executionContextId: 42,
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
  return { el, cap, encoders, encodeCalls, timers };
}

test('Row 1449: stale hardware VideoEncoder callbacks after software fallback do not kill or poison the replacement encoder', async () => {
  const frames = [];
  const h = makeHarness({
    encoderBehavior(enc, _frame, opts) {
      if (enc.cfg.hardwareAcceleration === 'prefer-software') {
        const key = Boolean(opts?.keyFrame);
        queueMicrotask(() => enc.opts.output({
          type: key ? 'key' : 'delta',
          byteLength: 3,
          copyTo(dst) { dst.set([1, 2, 3]); },
        }));
      }
    },
  });
  h.cap.subscribe(f => frames.push(f));
  try {
    assert.equal(await h.cap.start(), true);
    assert.equal(h.encoders.length, 1);
    const hwEnc = h.encoders[0];

    // Trigger hwWatchdog -> switches to replacement software encoder.
    assert.equal(h.timers.size, 1);
    const [{ fn: fireWatchdog }] = h.timers.values();
    h.timers.clear();
    fireWatchdog();
    assert.equal(h.encoders.length, 2);
    await new Promise(r => setImmediate(r));
    assert.equal(frames.length, 1);
    assert.equal(h.cap.fenced, false);

    // Late error and output from the already-replaced hardware encoder must be ignored.
    hwEnc.opts.output({
      type: 'delta',
      byteLength: 2,
      copyTo(dst) { dst.set([9, 9]); },
    });
    hwEnc.opts.error(new Error('late hw error'));
    assert.equal(h.cap.fenced, false, 'stale hw encoder error must not fence replacement sw encoder');
    assert.equal(frames.length, 1, 'stale hw encoder chunk must not be emitted as replacement sw chunk');

    // Replacement software encoder keeps encoding subsequent frames.
    h.el.fireVideoFrame();
    await new Promise(r => setImmediate(r));
    assert.equal(frames.length, 2);
  } finally {
    await h.cap.close();
  }
});

test('Row 1449: parking a cold hardware encoder cancels hwWatchdog so it does not downgrade to software while paused', async () => {
  const h = makeHarness({
    encoderBehavior() {
      // Simulate cold hardware encoder before first chunk arrives.
    },
  });
  try {
    assert.equal(await h.cap.start(), true);
    assert.equal(h.encoders.length, 1);
    assert.equal(h.timers.size, 1, 'cold hardware encoder arms hwWatchdog');

    h.cap.pause();
    await new Promise(r => setImmediate(r));
    assert.equal(h.timers.size, 0, 'pause/stopLoops must cancel hwWatchdog');
    assert.equal(h.encoders.length, 1, 'parking must not downgrade hardware encoder to software');
    assert.equal(h.cap.hardwareFallback, false);

    // Resuming re-arms hwWatchdog cleanly.
    h.cap.resume();
    await new Promise(r => setImmediate(r));
    assert.equal(h.timers.size, 1, 'resume re-arms hwWatchdog for cold hardware encoder');
  } finally {
    await h.cap.close();
  }
});

test('Row 1449: dropping an oversized encoded chunk forces the next frame to be a keyframe', async () => {
  let chunkIndex = 0;
  const frames = [];
  const h = makeHarness({
    encoderBehavior(enc, _frame, opts) {
      const idx = chunkIndex++;
      const key = Boolean(opts?.keyFrame);
      queueMicrotask(() => {
        if (idx === 1) {
          // Oversized delta chunk (> 3 MiB) gets dropped in output().
          enc.opts.output({ type: 'delta', byteLength: 3 * 1024 * 1024 + 1, copyTo() {} });
          return;
        }
        enc.opts.output({
          type: key ? 'key' : 'delta',
          byteLength: 4,
          copyTo(dst) { dst.set([1, 2, 3, 4]); },
        });
      });
    },
  });
  h.cap.subscribe(f => frames.push(f));
  try {
    assert.equal(await h.cap.start(), true);
    await new Promise(r => setImmediate(r));
    assert.equal(frames.length, 1);
    assert.equal(frames[0].crop.key, true);

    // Frame 1 emits oversized chunk and is dropped.
    h.el.fireVideoFrame();
    await new Promise(r => setImmediate(r));
    assert.equal(frames.length, 1);

    // Frame 2 must request a fresh keyframe to avoid broken delta references.
    h.el.fireVideoFrame();
    await new Promise(r => setImmediate(r));
    assert.equal(h.encodeCalls.at(-1).keyFrame, true, 'next frame after oversized drop must force keyframe');
    assert.equal(frames.length, 2);
    assert.equal(frames[1].crop.key, true);
  } finally {
    await h.cap.close();
  }
});
