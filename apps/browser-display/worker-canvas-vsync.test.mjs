// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3030: bounded 1-refresh vsync guard for worker-owned OffscreenCanvas.
// Covers sparse immediate draw, 120 Hz screen cadence (no 60 Hz assumption), queue-buildup wakeup,
// front reveal wakeup, hidden/locked tab immediate draw + VideoSink visibility propagation,
// stopped rAF fallback, resize/format-change/reset immediate wake, and target-change clean reply.
import test from 'node:test';
import assert from 'node:assert/strict';
import { VideoSink } from './video-sink.mjs';

let instanceCount = 0;

async function loadWorkerHarness({ hasRaf = true } = {}) {
  const saved = {
    WorkerGlobalScope: globalThis.WorkerGlobalScope,
    self: globalThis.self,
    VideoDecoder: globalThis.VideoDecoder,
    EncodedVideoChunk: globalThis.EncodedVideoChunk,
    OffscreenCanvas: globalThis.OffscreenCanvas,
  };
  const posted = [];
  const rafQueue = [];
  const draws = [];
  const sinkWrites = [];
  let closedFrames = 0;

  class FakeWorkerGlobalScope {}
  Object.setPrototypeOf(globalThis, FakeWorkerGlobalScope.prototype);
  globalThis.WorkerGlobalScope = FakeWorkerGlobalScope;

  const selfMock = {
    onmessage: null,
    postMessage(msg) { posted.push(msg); },
    ...(hasRaf ? { requestAnimationFrame(cb) { rafQueue.push(cb); return rafQueue.length; } } : {}),
  };
  globalThis.self = selfMock;

  class FakeVideoFrame {
    constructor(width, height, timestamp) {
      this.displayWidth = width;
      this.displayHeight = height;
      this.timestamp = timestamp;
      this.closed = false;
    }
    clone() { return new FakeVideoFrame(this.displayWidth, this.displayHeight, this.timestamp); }
    close() { if (!this.closed) { this.closed = true; closedFrames++; } }
  }

  class FakeVideoDecoder {
    constructor({ output }) { this.output = output; this.state = 'unconfigured'; }
    configure(cfg) { this.cfg = cfg; this.state = 'configured'; }
    decode(chunk) {
      this.output(new FakeVideoFrame(this.cfg.codedWidth, this.cfg.codedHeight, chunk.timestamp));
    }
    close() { this.state = 'closed'; }
  }
  class FakeEncodedVideoChunk {
    constructor(init) { Object.assign(this, init); }
  }

  globalThis.VideoDecoder = FakeVideoDecoder;
  globalThis.EncodedVideoChunk = FakeEncodedVideoChunk;
  globalThis.OffscreenCanvas = class {
    constructor(w, h) { this.width = w; this.height = h; }
    getContext() { return null; }
  };

  await import(`./decoder-worker.mjs?vsync-test=${++instanceCount}`);

  const makeCanvas = (label = 'c1') => ({
    width: 1,
    height: 1,
    getContext() {
      return {
        drawImage(_frame, _x, _y, w, h) {
          draws.push({ label, w, h, at: performance.now() });
        },
      };
    },
  });
  const makeWritable = () => ({
    getWriter() {
      return {
        ready: Promise.resolve(),
        async write(frame) { sinkWrites.push({ w: frame.displayWidth, h: frame.displayHeight, ts: frame.timestamp }); },
      };
    },
  });

  const canvas = makeCanvas('c1');
  selfMock.onmessage({ data: { op: 'canvas', canvas, options: { alpha: false } } });

  const sendFrame = (id, { width = 1280, height = 720, codec = 'avc1.420033', key = id === 1, noReturn = true } = {}) => {
    selfMock.onmessage({
      data: {
        id,
        channel: 8,
        codec,
        key,
        sequence: id,
        width,
        height,
        cssWidth: width,
        cssHeight: height,
        bytes: new Uint8Array([1, 2, 3, 4]),
        sink: true,
        noReturn,
      },
    });
  };
  const flushMicrotasks = async (n = 8) => {
    for (let i = 0; i < n; i++) await Promise.resolve();
  };
  const tickRaf = async () => {
    const cbs = rafQueue.splice(0);
    for (const cb of cbs) cb(performance.now());
    await flushMicrotasks();
  };
  const enterSustainedAndHold = async () => {
    for (let i = 1; i <= 6; i++) {
      sendFrame(i);
      await flushMicrotasks();
      if (i < 6) await tickRaf();
    }
    assert.equal(draws.length, 6);
    assert.equal(rafQueue.length, 1, 'sustained motion arms one vsync wait after the 6th draw');
    sendFrame(7);
    await flushMicrotasks();
    assert.equal(draws.length, 6, '7th frame waits for the armed screen refresh');
  };
  const cleanup = () => {
    selfMock.onmessage?.({ data: { op: 'hidden', hidden: true } });
    Object.setPrototypeOf(globalThis, Object.prototype);
    for (const [k, v] of Object.entries(saved)) {
      if (v === undefined) delete globalThis[k];
      else globalThis[k] = v;
    }
  };
  return { selfMock, posted, rafQueue, draws, sinkWrites, makeCanvas, makeWritable, sendFrame, flushMicrotasks, tickRaf, enterSustainedAndHold, cleanup, getClosedFrames: () => closedFrames };
}

test('Row 3030: sparse worker-canvas updates draw immediately without waiting for rAF', async () => {
  const h = await loadWorkerHarness();
  try {
    h.sendFrame(1);
    await h.flushMicrotasks();
    assert.equal(h.draws.length, 1);
    assert.equal(h.rafQueue.length, 0, 'sparse single update must not arm vsync wait');
    assert.equal(h.posted.length, 1);
    assert.equal(h.posted[0].id, 1);
  } finally { h.cleanup(); }
});

test('Row 3030: sustained motion follows native 120 Hz rAF cadence (no 60 Hz assumption) and wakes immediately on queue buildup', async () => {
  const h = await loadWorkerHarness();
  try {
    await h.enterSustainedAndHold();
    // Simulate a 120 Hz display (8.33 ms refresh): ticking rAF immediately releases frame 7.
    await h.tickRaf();
    assert.equal(h.draws.length, 7, '120 Hz rAF immediately commits waiting frame');
    assert.equal(h.rafQueue.length, 1, 'one next-refresh wait armed after commit');
    // Queue buildup (frame 8 waiting, frame 9 arrives behind it): wakes immediately without waiting for a second refresh.
    h.sendFrame(8);
    await h.flushMicrotasks();
    assert.equal(h.draws.length, 7);
    h.sendFrame(9);
    await h.flushMicrotasks();
    assert.equal(h.draws.length, 9, 'second queued frame wakes vsync immediately so nothing is held back twice');
    assert.equal(h.posted.filter(m => m.id === 8 || m.id === 9).length, 2);
  } finally { h.cleanup(); }
});

test('Row 3030: arming front reveal wakes any pending vsync immediately', async () => {
  const h = await loadWorkerHarness();
  try {
    await h.enterSustainedAndHold();
    h.selfMock.onmessage({ data: { op: 'front', on: true } });
    await h.flushMicrotasks();
    assert.equal(h.draws.length, 7, 'arming front reveal wakes waiting frame immediately');
    assert.equal(h.posted.some(m => m.id === 7 && !m.error), true);
  } finally { h.cleanup(); }
});

test('Row 3030: hidden tab ends open wait immediately and draws without waiting while hidden', async () => {
  const h = await loadWorkerHarness();
  try {
    await h.enterSustainedAndHold();
    h.selfMock.onmessage({ data: { op: 'hidden', hidden: true } });
    await h.flushMicrotasks();
    assert.equal(h.draws.length, 7, 'hiding tab immediately wakes waiting frame');
    assert.equal(h.posted.some(m => m.id === 7 && !m.error), true);
    h.rafQueue.length = 0;
    h.sendFrame(8);
    await h.flushMicrotasks();
    assert.equal(h.draws.length, 8, 'frames while tab is hidden draw immediately');
    assert.equal(h.rafQueue.length, 0, 'hidden tab must not arm vsync wait');
  } finally { h.cleanup(); }
});

test('Row 3030: VideoSink forwards initial and changed document.hidden state to WorkerVideoDecoder', () => {
  const listeners = new Map();
  const hiddenCalls = [];
  const doc = {
    hidden: true,
    defaultView: { getComputedStyle: () => ({ position: 'relative' }) },
    createElement: () => ({
      style: {}, dataset: {},
      setAttribute() {},
      remove() {},
      transferControlToOffscreen: () => ({}),
    }),
    addEventListener(type, fn) { listeners.set(type, fn); },
    removeEventListener(type) { listeners.delete(type); },
  };
  const parent = { style: {}, insertBefore() {} };
  const canvas = { width: 100, height: 100, style: {}, dataset: {}, ownerDocument: doc, parentElement: parent };
  const sink = new VideoSink(canvas, () => {}, { direct: true, paced: false, offscreen: true });
  const decoder = {
    setCanvas() {},
    setFront() {},
    setHidden(value) { hiddenCalls.push(value); },
  };
  try {
    sink.setup(decoder);
    assert.deepEqual(hiddenCalls, [true], 'setup must propagate initial document.hidden');
    doc.hidden = false;
    listeners.get('visibilitychange')?.();
    assert.deepEqual(hiddenCalls, [true, false], 'unhiding must propagate hidden=false');
    doc.hidden = true;
    listeners.get('visibilitychange')?.();
    assert.deepEqual(hiddenCalls, [true, false, true], 'hiding must propagate hidden=true');
  } finally {
    sink.close();
  }
});

test('Row 3030: stopped refresh signal disables waiting until rAF ticks again, and missing rAF never waits', async () => {
  // Part 1: no requestAnimationFrame at all -> never waits (no 15 ms / 60 Hz timer).
  const noRaf = await loadWorkerHarness({ hasRaf: false });
  try {
    for (let i = 1; i <= 8; i++) {
      noRaf.sendFrame(i);
      await noRaf.flushMicrotasks();
      assert.equal(noRaf.draws.length, i, `frame ${i} must draw immediately when rAF is absent`);
    }
  } finally { noRaf.cleanup(); }

  // Part 2: rAF stops firing -> watchdog wakes once, then subsequent frames draw with 0 ms wait until rAF resumes.
  const h = await loadWorkerHarness();
  try {
    await h.enterSustainedAndHold();
    // Do NOT tick rAF; let the watchdog expire (~22 ms).
    await new Promise(resolve => setTimeout(resolve, 35));
    await h.flushMicrotasks();
    assert.equal(h.draws.length, 7, 'watchdog must release waiting frame when rAF stops');
    h.sendFrame(8);
    await h.flushMicrotasks();
    assert.equal(h.draws.length, 8, 'after rAF stops, next frame draws immediately with 0 ms wait');
    // Resume rAF -> pacing re-arms cleanly on next sustained draw.
    await h.tickRaf();
    h.sendFrame(9);
    await h.flushMicrotasks();
    assert.equal(h.draws.length, 9);
    assert.ok(h.rafQueue.length >= 1, 'resuming rAF re-enables single-refresh guard');
  } finally { h.cleanup(); }
});

test('Row 3030: resize, format change, and reset end open wait immediately so the new frame is never blocked', async () => {
  const h = await loadWorkerHarness();
  try {
    // 1. Resize (width x height change) while frame 7 waits on rAF.
    await h.enterSustainedAndHold();
    h.sendFrame(8, { width: 926, height: 435, key: true });
    await h.flushMicrotasks();
    assert.equal(h.posted.some(m => m.id === 7 && m.error), true, 'retired waiting job 7 is answered with error');
    assert.equal(h.draws.length, 7, 'resized frame 8 draws immediately without waiting for old rAF');
    assert.equal(h.draws.at(-1).w, 926);
    assert.equal(h.posted.some(m => m.id === 8 && !m.error), true);
  } finally { h.cleanup(); }

  // 2. Codec format change while frame 7 waits on rAF.
  const h2 = await loadWorkerHarness();
  try {
    await h2.enterSustainedAndHold();
    h2.sendFrame(8, { codec: 'vp8', key: true });
    await h2.flushMicrotasks();
    assert.equal(h2.posted.some(m => m.id === 7 && m.error), true);
    assert.equal(h2.draws.length, 7, 'format-changed frame 8 draws immediately');
    assert.equal(h2.posted.some(m => m.id === 8 && !m.error), true);
  } finally { h2.cleanup(); }

  // 3. Explicit reset while frame 7 waits on rAF.
  const h3 = await loadWorkerHarness();
  try {
    await h3.enterSustainedAndHold();
    h3.selfMock.onmessage({ data: { op: 'reset', channel: 8 } });
    await h3.flushMicrotasks();
    assert.equal(h3.posted.some(m => m.id === 7 && m.error), true);
    h3.sendFrame(8, { key: true });
    await h3.flushMicrotasks();
    assert.equal(h3.draws.length, 7, 'post-reset frame draws immediately without waiting for old rAF');
  } finally { h3.cleanup(); }
});

test('Row 3030: target change (new canvas, null canvas, or sink) ends open wait immediately and answers the pending job', async () => {
  // 1. Target cleared (op: 'canvas', canvas: null) while frame 7 awaits vsync.
  const h1 = await loadWorkerHarness();
  try {
    await h1.enterSustainedAndHold();
    h1.selfMock.onmessage({ data: { op: 'canvas', canvas: null } });
    await h1.flushMicrotasks();
    assert.equal(h1.posted.some(m => m.id === 7), true, 'clearing canvas must still answer pending job 7');
  } finally { h1.cleanup(); }

  // 2. Target replaced with new OffscreenCanvas while frame 7 awaits vsync.
  const h2 = await loadWorkerHarness();
  try {
    await h2.enterSustainedAndHold();
    h2.selfMock.onmessage({ data: { op: 'canvas', canvas: h2.makeCanvas('c2'), options: { alpha: false } } });
    await h2.flushMicrotasks();
    assert.equal(h2.draws.length, 7, 'swapping canvas wakes frame 7 and draws onto new canvas');
    assert.equal(h2.draws.at(-1).label, 'c2');
    assert.equal(h2.posted.some(m => m.id === 7 && !m.error), true);
  } finally { h2.cleanup(); }

  // 3. Target switched to MediaStreamTrackGenerator sink while frame 7 awaits vsync.
  const h3 = await loadWorkerHarness();
  try {
    await h3.enterSustainedAndHold();
    h3.selfMock.onmessage({ data: { op: 'sink', writable: h3.makeWritable() } });
    await h3.flushMicrotasks();
    assert.equal(h3.sinkWrites.length, 1, 'switching to sink wakes frame 7 and writes to new sink');
    assert.equal(h3.posted.some(m => m.id === 7 && m.writtenAt !== undefined), true);
  } finally { h3.cleanup(); }
});
