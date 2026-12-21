// Row 1449: verify MotionEncoder protected-drop nativeExact staleness guard, NativeRefiner
// post-capture staleness check before PixelWorker decode, and shared close() teardown promises.
import test from "node:test";
import assert from "node:assert/strict";
import { MotionEncoder } from "./kernel-browser-motion.mjs";
import { NativeRefiner } from "./kernel-browser-refiner.mjs";

test("Row 1449: MotionEncoder drops stale protected_drop nativeExact frame if invalidated or closed mid-await", async () => {
  for (const mode of ["invalidate", "valid_false", "close"]) {
    let listener;
    let valid = true;
    let resolveExact;
    const source = {
      subscribe(fn) { listener = fn; return () => { listener = null; }; },
      sample() { return null; },
    };
    const encoder = {
      nativeSession: "native-1",
      async encode() { return { dropped: true }; },
    };
    const motion = new MotionEncoder(source, encoder, {
      bitrate: 2_000_000,
      codec: "h264",
      valid: () => valid,
    });

    try {
      listener({
        serial: 1,
        document_id: "doc-1",
        width: 4,
        height: 4,
        raw: {
          width: 4,
          height: 4,
          nativeExact() {
            return new Promise((resolve) => {
              resolveExact = () => resolve({ native_exact: true, width: 4, height: 4, data_base64: "AAAA" });
            });
          },
        },
      });
      await new Promise((r) => setImmediate(r));
      assert.ok(resolveExact, `${mode}: nativeExact must be in flight`);

      if (mode === "invalidate") motion.invalidate(false);
      else if (mode === "valid_false") valid = false;
      else void motion.close();

      resolveExact();
      await new Promise((r) => setImmediate(r));
      await new Promise((r) => setImmediate(r));
      assert.equal(motion.frames.length, 0, `${mode}: stale/revoked nativeExact frame must not be pushed after ${mode}`);
    } finally {
      await motion.close();
    }
  }
});

test("Row 1449: MotionEncoder concurrent close() callers both wait for active encode to finish", async () => {
  let listener;
  let resolveEncode;
  const source = {
    subscribe(fn) { listener = fn; return () => { listener = null; }; },
    sample() { return null; },
  };
  const encoder = {
    async encode() {
      return new Promise((resolve) => { resolveEncode = () => resolve({ key: true, data_base64: "AA==" }); });
    },
  };
  const motion = new MotionEncoder(source, encoder, { bitrate: 2_000_000, codec: "h264" });
  listener({ serial: 1, document_id: "doc-1", width: 4, height: 4, data_base64: "AA==" });
  await new Promise((r) => setImmediate(r));
  assert.ok(resolveEncode);

  let c1Done = false, c2Done = false;
  const p1 = motion.close().then(() => { c1Done = true; });
  const p2 = motion.close().then(() => { c2Done = true; });
  await new Promise((r) => setImmediate(r));
  assert.equal(c1Done, false, "first close() waits for active encode");
  assert.equal(c2Done, false, "second concurrent close() must also wait for active encode");

  resolveEncode();
  await Promise.all([p1, p2]);
  assert.equal(c1Done, true);
  assert.equal(c2Done, true);
});

test("Row 1449: NativeRefiner skips PixelWorker decode when invalidated mid-capture and shares close() promise", async () => {
  let resolveCapture;
  let decodeCalls = 0;
  let resolvePixelsClose;
  const pixels = {
    async run(op) {
      if (op === "decode") decodeCalls++;
      return { width: 4, height: 4, pixels: Buffer.alloc(64) };
    },
    close() {
      return new Promise((resolve) => { resolvePixelsClose = resolve; });
    },
  };
  const refiner = new NativeRefiner(
    () => new Promise((resolve) => { resolveCapture = () => resolve({ data_base64: "AA==", device_scale_factor: 1 }); }),
    { pixels, quietMs: 0, quietNativeMs: 0 },
  );

  const binding = { source: "s", document: "d1", policy: "p", epoch: 1, serial: 1, scale: 1 };
  refiner.request(binding, 0, () => true);
  assert.ok(resolveCapture);
  refiner.invalidate();
  resolveCapture();
  await new Promise((r) => setImmediate(r));
  await new Promise((r) => setImmediate(r));
  assert.equal(decodeCalls, 0, "stale capture after invalidate() must not run PixelWorker decode");

  let c1Done = false, c2Done = false;
  const p1 = refiner.close().then(() => { c1Done = true; });
  const p2 = refiner.close().then(() => { c2Done = true; });
  await new Promise((r) => setImmediate(r));
  assert.equal(c1Done, false);
  assert.equal(c2Done, false, "concurrent close() must await pixels.close()");
  resolvePixelsClose();
  await Promise.all([p1, p2]);
  assert.equal(c1Done, true);
  assert.equal(c2Done, true);
});
