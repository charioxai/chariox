// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import { BrowserDisplayPresenter } from './presenter.mjs';

let instanceCount = 0;

async function createPaddedWorkerHarness() {
  const savedProto = Object.getPrototypeOf(globalThis);
  const saved = {
    WorkerGlobalScope: globalThis.WorkerGlobalScope,
    self: globalThis.self,
    OffscreenCanvas: globalThis.OffscreenCanvas,
    VideoFrame: globalThis.VideoFrame,
    VideoDecoder: globalThis.VideoDecoder,
    EncodedVideoChunk: globalThis.EncodedVideoChunk,
  };
  const posted = [];
  const written = [];
  const canvases = [];
  let createdFrames = 0;
  let closedFrames = 0;
  let activeDecoder = null;

  class FakeWorkerGlobalScope {}
  Object.setPrototypeOf(globalThis, FakeWorkerGlobalScope.prototype);
  globalThis.WorkerGlobalScope = FakeWorkerGlobalScope;

  class FakeOffscreenCanvas {
    constructor(width, height) {
      this.width = width;
      this.height = height;
      this.clears = [];
      this.draws = [];
      canvases.push(this);
    }
    getContext(kind) {
      assert.equal(kind, '2d');
      return {
        canvas: this,
        clearRect: (x, y, w, h) => this.clears.push([x, y, w, h]),
        drawImage: (img, x, y, w, h) => this.draws.push({ img, x, y, w, h }),
      };
    }
  }
  class FakeVideoFrame {
    constructor(src, opts = {}) {
      createdFrames += 1;
      this.src = src;
      this.displayWidth = src.width ?? src.displayWidth;
      this.displayHeight = src.height ?? src.displayHeight;
      this.timestamp = opts.timestamp ?? src.timestamp ?? 0;
      this.closed = false;
    }
    clone() {
      const copy = new FakeVideoFrame({ width: this.displayWidth, height: this.displayHeight }, { timestamp: this.timestamp });
      copy.tag = this.tag;
      return copy;
    }
    close() {
      if (!this.closed) {
        this.closed = true;
        closedFrames += 1;
      }
    }
  }
  class FakeEncodedVideoChunk {
    constructor(init) { Object.assign(this, init); }
  }
  class FakeVideoDecoder {
    constructor({ output, error }) {
      this.output = output;
      this.error = error;
      this.state = 'unconfigured';
      activeDecoder = this;
    }
    configure(cfg) { this.cfg = cfg; this.state = 'configured'; }
    decode(chunk) {
      const frame = new FakeVideoFrame({ width: this.cfg.codedWidth, height: this.cfg.codedHeight }, { timestamp: chunk.timestamp });
      frame.tag = `decoded-${chunk.timestamp}`;
      this.output(frame);
    }
    close() { this.state = 'closed'; }
  }

  const writer = {
    ready: Promise.resolve(),
    async write(frame) {
      written.push({
        width: frame.displayWidth,
        height: frame.displayHeight,
        timestamp: frame.timestamp,
        src: frame.src,
        closedAtWrite: frame.closed,
      });
    },
  };
  const writable = { getWriter: () => writer };

  const selfMock = {
    onmessage: null,
    postMessage: msg => posted.push(msg),
  };
  globalThis.self = selfMock;
  globalThis.OffscreenCanvas = FakeOffscreenCanvas;
  globalThis.VideoFrame = FakeVideoFrame;
  globalThis.VideoDecoder = FakeVideoDecoder;
  globalThis.EncodedVideoChunk = FakeEncodedVideoChunk;

  await import(`./decoder-worker.mjs?pad=${++instanceCount}`);
  selfMock.onmessage({ data: { op: 'sink', writable } });

  return {
    send: data => selfMock.onmessage({ data }),
    posted,
    written,
    canvases,
    getCounts: () => ({ createdFrames, closedFrames }),
    getDecoder: () => activeDecoder,
    cleanup() {
      Object.setPrototypeOf(globalThis, savedProto);
      for (const [k, v] of Object.entries(saved)) {
        if (v === undefined) delete globalThis[k];
        else globalThis[k] = v;
      }
    },
  };
}

test('decoder-worker pads cropped VideoFrame onto worker OffscreenCanvas into writer while keeping unpadded lastSinkFrame', async () => {
  const h = await createPaddedWorkerHarness();
  try {
  const bytes = new Uint8Array([1, 2, 3, 4]);

  // 1x cropped frame: 960x516 at offset (0, 24) inside a 960x540 slot.
  h.send({
    id: 1, channel: 8, codec: 'avc1.420033', key: true, sequence: 1,
    width: 960, height: 516, cssWidth: 960, cssHeight: 516,
    sink: true, noReturn: true, bytes,
    pad: { slotWidth: 960, slotHeight: 540, x: 0, y: 24, cssWidth: 960, cssHeight: 516 },
  });
  await new Promise(r => setTimeout(r, 20));

  assert.equal(h.written.length, 1, 'padded frame written to MediaStreamTrackGenerator');
  assert.equal(h.written[0].width, 960);
  assert.equal(h.written[0].height, 540);
  assert.equal(h.written[0].closedAtWrite, false);
  assert.equal(h.canvases.length, 1);
  assert.deepEqual(h.canvases[0].clears, [[0, 0, 960, 540]]);
  assert.equal(h.canvases[0].draws.length, 1);
  assert.deepEqual(
    [h.canvases[0].draws[0].x, h.canvases[0].draws[0].y, h.canvases[0].draws[0].w, h.canvases[0].draws[0].h],
    [0, 24, 960, 516],
  );
  assert.equal(h.posted.length, 1);
  assert.equal(h.posted[0].timestamp, h.written[0].timestamp, 'padded frame preserves exact microsecond timestamp for rVFC/beforeAck');

  // op:'last' returns the unpadded 960x516 decoded frame for partial tile syncLast().
  h.send({ op: 'last', id: 99 });
  const lastReply = h.posted.find(m => m.id === 99);
  assert.ok(lastReply?.frame, 'lastSinkFrame preserved');
  assert.equal(lastReply.frame.displayWidth, 960);
  assert.equal(lastReply.frame.displayHeight, 516);
  lastReply.frame.close();

  // DPR=2 cropped frame: 1920x1032 decoded (css 960x516) at offset (0, 24) -> padded 1920x1080 at (0, 48).
  h.send({
    id: 2, channel: 8, codec: 'avc1.420033', key: true, sequence: 2,
    width: 1920, height: 1032, cssWidth: 960, cssHeight: 516,
    sink: true, noReturn: true, bytes,
    pad: { slotWidth: 960, slotHeight: 540, x: 0, y: 24, cssWidth: 960, cssHeight: 516 },
  });
  await new Promise(r => setTimeout(r, 20));

  assert.equal(h.written.length, 2);
  assert.equal(h.written[1].width, 1920);
  assert.equal(h.written[1].height, 1080);
  const dpr2Canvas = h.canvases.at(-1);
  assert.deepEqual(
    [dpr2Canvas.draws[0].x, dpr2Canvas.draws[0].y, dpr2Canvas.draws[0].w, dpr2Canvas.draws[0].h],
    [0, 48, 1920, 1032],
  );

  // DPR=2 wide slot (>2048 CSS px): 3000x1000 CSS at DPR=2 clipped to 1920x1000 at x=600 -> 6000x2000 (12M <= 16M px) at (1200, 0).
  h.send({
    id: 3, channel: 8, codec: 'avc1.420033', key: true, sequence: 3,
    width: 3840, height: 2000, cssWidth: 1920, cssHeight: 1000,
    sink: true, noReturn: true, bytes,
    pad: { slotWidth: 3000, slotHeight: 1000, x: 600, y: 0, cssWidth: 1920, cssHeight: 1000 },
  });
  await new Promise(r => setTimeout(r, 20));

  assert.equal(h.written.length, 3);
  assert.equal(h.written[2].width, 6000, 'wide DPR-2 slot preserves full 6000px padded width without 4096 clamping');
  assert.equal(h.written[2].height, 2000);
  const wideCanvas = h.canvases.at(-1);
  assert.deepEqual(
    [wideCanvas.draws[0].x, wideCanvas.draws[0].y, wideCanvas.draws[0].w, wideCanvas.draws[0].h],
    [1200, 0, 3840, 2000],
  );

  // Switch off sink -> closes retained lastSinkFrame; all temporary frames must be closed (zero leaks).
  h.send({ op: 'canvas', canvas: null });
  const counts = h.getCounts();
  assert.equal(counts.closedFrames, counts.createdFrames, 'every decoded and temporary padded VideoFrame must be closed');
  } finally {
    h.cleanup();
  }
});

test('BrowserDisplayPresenter forwards worker pad metadata only for cropped sinkSlotSize bindings and updates on rebind', async () => {
  const prevWorker = globalThis.Worker;
  const decodeCalls = [];
  globalThis.Worker = class {};
  try {
    const fakeDecoder = {
      closed: false,
      setSink() {},
      setHidden() {},
      decode(frame, _bytes, _ch, _sink, _noReturn, pad) {
        decodeCalls.push({ seq: frame.sequence, pad });
        return Promise.resolve({ image: null, decodedAt: 1, writtenAt: 2, timestamp: frame.sequence * 1000 });
      },
      reset() {},
      close() { this.closed = true; },
    };
    const canvas = {
      width: 1,
      height: 1,
      isConnected: false,
      dataset: {},
      ownerDocument: { hidden: false, addEventListener() {}, removeEventListener() {} },
      getContext: () => ({ drawImage() {}, clearRect() {} }),
    };
    const binding = {
      subscription_id: 'sub-1',
      generation: 1,
      tab_id: 'tab-1',
      source_kind: 'region',
      binding_id: 'bind-1',
      document_id: 'doc-1',
      sequence: 1,
      device_scale_factor: 2,
      css_width: 960,
      css_height: 516,
      region_offset: { x: 0, y: 0 },
      resize_rebind: true,
    };
    const presenter = new BrowserDisplayPresenter(canvas, binding, () => {}, fakeDecoder, {
      direct: true,
      skipDraw: true,
      sinkFactory: () => ({ id: 'w1' }),
      sinkSlotSize: [960, 540],
    });

    // Frame 1: clipped 960x516 inside 960x540 -> pad must be forwarded.
    await presenter.present({
      subscription_id: 'sub-1', generation: 1, tab_id: 'tab-1', document_id: 'doc-1',
      sequence: 1, kind: 'video', codec: 'avc1.420033', key: true,
      device_scale_factor: 2, css_width: 960, css_height: 516, width: 1920, height: 1032,
      data: new Uint8Array([1, 2, 3]),
    });
    assert.deepEqual(decodeCalls[0], {
      seq: 1,
      pad: { slotWidth: 960, slotHeight: 540, x: 0, y: 0, cssWidth: 960, cssHeight: 516 },
    });

    // Frame 2: rebound to full unclipped 960x540 -> pad must be null (zero-copy direct write).
    await presenter.present({
      subscription_id: 'sub-1', generation: 1, tab_id: 'tab-1', document_id: 'doc-1',
      sequence: 2, binding_sequence: 2, kind: 'video', codec: 'avc1.420033', key: true,
      device_scale_factor: 2, css_width: 960, css_height: 540, width: 1920, height: 1080,
      region_offset: { x: 0, y: 0 },
      data: new Uint8Array([4, 5, 6]),
    });
    assert.deepEqual(decodeCalls[1], { seq: 2, pad: null });

    presenter.close();
  } finally {
    globalThis.Worker = prevWorker;
  }
});
