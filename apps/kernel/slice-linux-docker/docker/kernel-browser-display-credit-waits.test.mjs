// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify displayPushCredit and DisplayStream.waitUnparked honor AbortSignal and cancel
// timers/waiters immediately when refining settles or a source subscription fires synchronously.
import test from "node:test";
import assert from "node:assert/strict";
import { DisplayStream } from "./kernel-browser-display.mjs";
import { displayCredit, displayPushCredit } from "./kernel-browser-display-credit.mjs";
import { encodePng } from "./kernel-browser-pixels.mjs";

function makeParkedStream() {
  return new DisplayStream({
    subscription_id: "sub-parked",
    tab_id: "tab-1",
    observed_by: "owner",
    codec: "avc1.420033",
    bitrate: 2_000_000,
    device_scale_factor: 1,
    css_width: 800,
    css_height: 600,
    tab_display: true,
  }, { encoder: { close: async () => {} } });
}

test("Row 1449: DisplayStream.waitUnparked and parked displayPushCredit wake immediately on AbortSignal", async () => {
  const stream = makeParkedStream();
  stream.park(true);
  try {
    // 1. Direct waitUnparked wakes immediately when signal aborts.
    const ac1 = new AbortController();
    setTimeout(() => ac1.abort(), 5);
    const t0 = performance.now();
    await stream.waitUnparked(5_000, ac1.signal);
    assert.ok(performance.now() - t0 < 250, "waitUnparked must wake immediately on signal abort");

    // 2. displayPushCredit on a parked stream wakes immediately when signal aborts.
    const ac2 = new AbortController();
    setTimeout(() => ac2.abort(), 5);
    const t1 = performance.now();
    const reply = await displayPushCredit(
      { generation: 1 },
      stream,
      { push: { reset: false } },
      ac2.signal,
      { budgetMs: 5_000 },
    );
    assert.ok(performance.now() - t1 < 250, "parked displayPushCredit must wake immediately on signal abort");
    assert.equal(reply.frame_sent, false);
  } finally {
    await stream.close();
  }
});

test("Row 1449: displayPushCredit cancels producer.waitReady timer/waiter when refiner.active settles early", async () => {
  let resolveRefine;
  const refinePromise = new Promise((resolve) => { resolveRefine = resolve; });
  const readyWaiters = new Set();
  let abortedWaitReady = false;
  let calls = 0;

  const stream = {
    tab_id: "tab-1",
    parked: false,
    codec: "avc1.420033",
    producer: {
      waitReady(ms, signal) {
        return new Promise((resolve) => {
          const wake = () => {
            clearTimeout(timer);
            signal?.removeEventListener("abort", onAbort);
            readyWaiters.delete(wake);
            resolve();
          };
          const onAbort = () => { abortedWaitReady = true; wake(); };
          const timer = setTimeout(wake, ms);
          readyWaiters.add(wake);
          signal?.addEventListener("abort", onAbort, { once: true });
        });
      },
    },
    refiner: {
      quietNativeMs: 5000,
      active: refinePromise,
    },
    regionSource: {
      tab: { tab_id: "tab-1", target_id: "t1", document_id: "doc-1" },
      changedAt: 0,
      valid: () => true,
      sample: () => null,
      closed: false,
      allowed: () => true,
      policy: { unknown: false, values: [], targets: [] },
    },
    regionLease: { isAlive: () => true },
    regionWindow: { isCurrent: () => true },
    resetForDelivery() {},
    acceptsCredit: () => true,
  };

  const host = {
    generation: 1,
    protection: stream.regionSource.policy,
    compositors: new Map(),
    inputEpochs: new Map(),
    inputChangedAt: new Map(),
    compositorFor: async () => stream.regionSource,
    timing: () => {},
  };

  // Second displayCredit call after refine resolves returns a frame so the loop exits cleanly.
  const origSample = stream.regionSource.sample;
  stream.regionSource.sample = () => {
    calls++;
    return origSample();
  };

  const ac = new AbortController();
  const pushPromise = displayPushCredit(
    host,
    stream,
    { generation: 1, after_sequence: 0, push: { reset: false } },
    ac.signal,
    { budgetMs: 5_000 },
  );

  await new Promise((r) => setImmediate(r));
  await new Promise((r) => setImmediate(r));
  assert.equal(readyWaiters.size, 1, "waitReady waiter armed");

  // Resolve refiner.active early -> must immediately abort/clear waitReady instead of leaking a 5s timer.
  stream.refiner.active = null;
  resolveRefine();
  await new Promise((r) => setImmediate(r));
  await new Promise((r) => setImmediate(r));
  assert.equal(abortedWaitReady, true, "refining settlement must cancel producer.waitReady timer/waiter");

  ac.abort();
  await pushPromise;
  assert.equal(readyWaiters.size, 0);
});

test("Row 1449: displayPushCredit unsubscribes synchronous regionScreencast subscribe callbacks and respects abort", async () => {
  let unsubscribed = 0;
  let subscribeCalls = 0;
  const ac = new AbortController();
  const stream = {
    tab_id: "tab-1",
    parked: false,
    codec: "avc1.420033",
    producer: null,
    regionScreencast: true,
    regionSource: {
      tab: { tab_id: "tab-1", target_id: "t1", document_id: "doc-1" },
      changedAt: 0,
      valid: () => true,
      sample: () => null,
      closed: false,
      allowed: () => true,
      policy: { unknown: false, values: [], targets: [] },
      subscribe(fn) {
        subscribeCalls++;
        // Invoke callback synchronously during subscribe(); returned unsub must still be called.
        fn();
        ac.abort();
        return () => { unsubscribed++; };
      },
    },
    regionLease: { isAlive: () => true },
    regionWindow: { isCurrent: () => true },
    resetForDelivery() {},
    acceptsCredit: () => true,
  };
  const host = {
    generation: 1,
    protection: stream.regionSource.policy,
    compositors: new Map(),
    inputEpochs: new Map(),
    inputChangedAt: new Map(),
    compositorFor: async () => stream.regionSource,
    timing: () => {},
  };

  await displayPushCredit(
    host,
    stream,
    { generation: 1, after_sequence: 0, push: { reset: false } },
    ac.signal,
    { budgetMs: 500 },
  );
  assert.equal(subscribeCalls, 1);
  assert.equal(unsubscribed, 1, "synchronous subscribe callback must still invoke returned unsubscribe");
});

test("resting non-native display delivers exact still once without re-running frame decode or capture, and wakes on scroll/press/change", async () => {
  const pngA = encodePng(2, 2, Buffer.from([10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255]));
  const pngB = encodePng(2, 2, Buffer.from([40, 50, 60, 255, 40, 50, 60, 255, 40, 50, 60, 255, 40, 50, 60, 255]));
  const pngC = encodePng(2, 2, Buffer.from([70, 80, 90, 255, 70, 80, 90, 255, 70, 80, 90, 255, 70, 80, 90, 255]));
  let currentPng = pngA;
  let exactCaptures = 0;
  let pngDecodes = 0;
  let cropRevision = 0;
  let serial = 1;
  const policy = { unknown: false, values: [], targets: [] };
  const tab = { tab_id: "tab-1", target_id: "t1", document_id: "doc-1" };
  const regionSource = {
    tab,
    connection: {},
    sessionId: "s1",
    policy,
    regionRevision: 0,
    closed: false,
    changedAt: -1000,
    preencoded: false,
    valid: () => true,
    allowed: (p) => p === policy,
    subscribe: () => () => {},
    sample: () => ({ serial, tab_id: tab.tab_id, document_id: tab.document_id, width: 2, height: 2, motion: true }),
    exactCapture: async () => {
      exactCaptures++;
      return { data_base64: currentPng, width: 2, height: 2, document_id: tab.document_id, crop_revision: cropRevision };
    },
  };
  const stream = new DisplayStream({
    subscription_id: "sub-rest",
    tab_id: tab.tab_id,
    observed_by: "owner",
    codec: "avc1.420033",
    bitrate: 2_000_000,
    device_scale_factor: 1,
    css_width: 2,
    css_height: 2,
  }, {
    encoder: { encode: async () => ({ key: true, data_base64: "vid" }), close: async () => {} },
    timing: (stage) => { if (stage === "png_decode") pngDecodes++; },
  });
  Object.assign(stream, {
    document_id: tab.document_id,
    previous: { width: 2, height: 2, signature: "video-1", pixels: null },
    exact: false,
    sequence: 1,
    compositorSerial: 1,
    compositorRegionRevision: 0,
    regionSource,
    regionLease: { isAlive: () => true },
    regionCurrent: async () => true,
    regionWindow: { isCurrent: () => true },
    regionCropRevision: () => cropRevision,
    producer: {
      source: regionSource,
      frames: [],
      holdsVideo: false,
      feedback() {},
      take: () => null,
      retireUnsent() {},
      invalidate() {},
      close: async () => {},
    },
  });
  const host = {
    generation: 1,
    protection: policy,
    compositors: new Map(),
    inputEpochs: new Map([[tab.tab_id, 0]]),
    inputChangedAt: new Map([[tab.tab_id, -1000]]),
    compositorFor: async () => regionSource,
    timing: Object.assign(() => {}, { event: () => {} }),
  };
  try {
    // 1. Trigger initial exact capture once quietMs has elapsed (changedAt = 0, performance.now() > 300).
    const r0 = await displayCredit(host, stream, { generation: 1, after_sequence: 1 });
    assert.equal(r0.frame_sent, false);
    assert.ok(stream.refiner?.active, "initial quiet credit starts exact capture");
    await stream.refiner.active;
    const r1 = await displayCredit(host, stream, { generation: 1, after_sequence: 1 });
    assert.equal(r1.frame_sent, true, "settled exact still is delivered");
    assert.equal(stream.exact, true);
    assert.equal(exactCaptures, 1);
    const decodesAfterSettle = pngDecodes;

    // 2. Repeated resting credits must not re-capture or re-enter stream.frame()/png_decode.
    for (let i = 0; i < 10; i++) {
      const r = await displayCredit(host, stream, { generation: 1, after_sequence: stream.sequence });
      assert.equal(r.frame_sent, false);
    }
    assert.equal(exactCaptures, 1, "resting display must not re-run exactCapture");
    assert.equal(pngDecodes, decodesAfterSettle, "resting display must not re-enter stream.frame()/png_decode");

    // 3. In-place scroll (cropRevision increment) wakes one fresh exact capture and delivers sharp frame.
    cropRevision = 1;
    currentPng = pngB;
    const rs0 = await displayCredit(host, stream, { generation: 1, after_sequence: stream.sequence });
    assert.equal(rs0.frame_sent, false);
    assert.ok(stream.refiner.active, "cropRevision change wakes exact capture");
    await stream.refiner.active;
    const rs1 = await displayCredit(host, stream, { generation: 1, after_sequence: stream.sequence });
    assert.equal(rs1.frame_sent, true, "scroll-updated sharp frame is delivered");
    assert.equal(exactCaptures, 2);

    // 4. Press/input (epoch change) with new visual frame wakes one fresh exact capture.
    host.inputEpochs.set(tab.tab_id, 1);
    serial = 2;
    currentPng = pngC;
    const rp0 = await displayCredit(host, stream, { generation: 1, after_sequence: stream.sequence });
    assert.equal(rp0.frame_sent, false);
    assert.ok(stream.refiner.active, "input epoch + serial change wakes exact capture");
    await stream.refiner.active;
    const rp1 = await displayCredit(host, stream, { generation: 1, after_sequence: stream.sequence });
    assert.equal(rp1.frame_sent, true, "post-input sharp frame is delivered");
    assert.equal(exactCaptures, 3);
  } finally {
    await stream.close();
  }
});
function makeRestingProducerFixture({ exact = true, repair = null, refinerActive = null, pushedAt = 0, nowMs = 5_000 } = {}) {
  let clock = nowMs;
  const waits = [];
  let wakeFn = null;
  const stream = {
    tab_id: "tab-1",
    parked: false,
    silent: false,
    codec: "avc1.420033",
    exact,
    repair,
    pushedAt,
    producer: {
      waitReady(ms, signal) {
        waits.push(ms);
        return new Promise((resolve) => {
          const done = () => {
            signal?.removeEventListener("abort", done);
            wakeFn = null;
            resolve();
          };
          wakeFn = () => { done(); };
          signal?.addEventListener("abort", done, { once: true });
          // Simulate virtual clock advancing by ms when nothing wakes early.
          setImmediate(() => {
            if (!wakeFn) return;
            clock += ms;
            done();
          });
        });
      },
    },
    refiner: { quietNativeMs: 50, active: refinerActive },
    regionSource: {
      tab: { tab_id: "tab-1", target_id: "t1", document_id: "doc-1" },
      changedAt: 0,
      valid: () => true,
      sample: () => null,
      closed: false,
      allowed: () => true,
      policy: { unknown: false, values: [], targets: [] },
    },
    regionLease: { isAlive: () => true },
    regionWindow: { isCurrent: () => true },
    resetForDelivery() {},
    acceptsCredit: () => true,
  };
  const host = {
    generation: 1,
    protection: stream.regionSource.policy,
    compositors: new Map(),
    inputEpochs: new Map(),
    inputChangedAt: new Map(),
    compositorFor: async () => stream.regionSource,
    timing: () => {},
  };
  return { stream, host, waits, now: () => clock, wakeEarly: () => wakeFn?.() };
}

test("resting settled displayPushCredit uses extended idle budget (750 ms) instead of 10 Hz (100 ms)", async () => {
  const { stream, host, waits, now } = makeRestingProducerFixture({ exact: true, pushedAt: 1_000, nowMs: 5_000 });
  const reply = await displayPushCredit(
    host,
    stream,
    { generation: 1, after_sequence: 1, push: { reset: false } },
    undefined,
    { now },
  );
  assert.equal(reply.frame_sent, false);
  assert.equal(waits.length, 1);
  assert.equal(waits[0], 750, "resting settled display must wait 750 ms instead of polling at 100 ms");
});

test("active, non-exact, recently pushed, refining, repairing, or reset displayPushCredit keeps 100 ms budget", async () => {
  for (const [label, opts, cmd] of [
    ["recently pushed (500 ms ago)", { exact: true, pushedAt: 4_500, nowMs: 5_000 }, { reset: false }],
    ["not exact", { exact: false, pushedAt: 1_000, nowMs: 5_000 }, { reset: false }],
    ["repair pending", { exact: true, repair: [{}], pushedAt: 1_000, nowMs: 5_000 }, { reset: false }],
    ["refining active", { exact: true, refinerActive: new Promise(() => {}), pushedAt: 1_000, nowMs: 5_000 }, { reset: false }],
    ["push reset", { exact: true, pushedAt: 1_000, nowMs: 5_000 }, { reset: true }],
  ]) {
    const { stream, host, waits, now } = makeRestingProducerFixture(opts);
    await displayPushCredit(host, stream, { generation: 1, after_sequence: 1, push: cmd }, undefined, { now });
    assert.equal(waits[0], 100, `${label} must keep 100 ms budget`);
  }
});

test("resting settled displayPushCredit wakes immediately when producer wakes without abort", async () => {
  let wakeProducer = null;
  let woke = false;
  let nowMs = 5_000;
  const now = () => nowMs;
  const stream = {
    tab_id: "tab-1",
    parked: false,
    silent: false,
    codec: "avc1.420033",
    exact: true,
    repair: null,
    pushedAt: 1_000,
    producer: {
      waitReady(ms, signal) {
        return new Promise((resolve) => {
          const timer = setTimeout(resolve, ms);
          wakeProducer = () => {
            woke = true;
            clearTimeout(timer);
            resolve();
          };
          signal?.addEventListener("abort", () => { clearTimeout(timer); resolve(); }, { once: true });
        });
      },
    },
    refiner: { quietNativeMs: 50, active: null },
    regionSource: {
      tab: { tab_id: "tab-1", target_id: "t1", document_id: "doc-1" },
      changedAt: 0,
      valid: () => true,
      sample: () => null,
      closed: false,
      allowed: () => true,
      policy: { unknown: false, values: [], targets: [] },
    },
    regionLease: { isAlive: () => true },
    regionWindow: { isCurrent: () => true },
    resetForDelivery() {},
    acceptsCredit: () => true,
  };
  const host = {
    generation: 1,
    protection: stream.regionSource.policy,
    compositors: new Map(),
    inputEpochs: new Map(),
    inputChangedAt: new Map(),
    compositorFor: async () => stream.regionSource,
    timing: () => {},
  };
  const t0 = performance.now();
  const pending = displayPushCredit(host, stream, { generation: 1, after_sequence: 1, push: { reset: false } }, undefined, { now });
  setTimeout(() => {
    nowMs = 6_000;
    wakeProducer?.();
  }, 15);
  await pending;
  assert.equal(woke, true);
  assert.ok(performance.now() - t0 < 200, "extended idle wait must wake immediately on producer wakeReady alone");
});

test("parked stream with pending standbyDueAt or open standby keeps 100 ms budget and endStandby wakes producer", async () => {
  const { DisplayStream } = await import("./kernel-browser-display.mjs");
  for (const [label, patch] of [
    ["standbyDueAt scheduled", { standbyDueAt: 5_150, standbyOpen: false }],
    ["standbyOpen armed", { standbyDueAt: undefined, standbyOpen: true }],
  ]) {
    const waits = [];
    const stream = {
      parked: true,
      silent: true,
      ...patch,
      standbyDue: () => false,
      waitUnparked: async (ms) => { waits.push(ms); },
      regionLease: { isAlive: () => true },
      regionSource: { valid: () => true },
      regionWindow: { isCurrent: () => true },
      resetForDelivery() {},
    };
    const host = { generation: 1, timing: () => {} };
    await displayPushCredit(host, stream, { generation: 1, after_sequence: 1, push: { reset: false } });
    assert.deepEqual(waits, [100], `${label} must keep 100 ms budget instead of 750 ms`);
  }

  let wakes = 0;
  const ds = new DisplayStream({
    subscription_id: "sub-standby",
    tab_id: "tab-1",
    generation: 1,
    document_id: "doc-1",
    codec: "avc1.420033",
    bitrate: 2_000_000,
    device_scale_factor: 1,
    css_width: 400,
    css_height: 300,
    tab_display: true,
    dependencies: true,
  }, { timing: () => {}, encoder: { close: async () => {}, nativeRetireState() {} } });
  ds.viewParked = true;
  ds.standbyOpen = true;
  ds.producer = {
    holdsVideo: false,
    dropPending() {},
    invalidate() {},
    wakeReady() { wakes += 1; },
    close: async () => {},
  };
  ds.park(true, true);
  assert.equal(ds.standbyOpen, false);
  assert.ok(wakes >= 1, "park(true, true) ending standby while viewParked must wake producer waitReady");
  await ds.close();
});

test("MotionEncoder invalidate and source fence immediately wake a 750 ms resting waitReady", async () => {
  const { MotionEncoder } = await import("./kernel-browser-motion.mjs");
  const { DirectVideoCapture } = await import("./kernel-browser-direct-video.mjs");

  // 1. Invalidate when source can no longer produce (e.g. Vault protection change or rebind closing old source).
  let validFlag = true;
  const listeners = new Set();
  const fakeSource = {
    subscribe(fn) { listeners.add(fn); return () => listeners.delete(fn); },
    sample: () => null,
    valid: () => validFlag,
  };
  const me = new MotionEncoder(fakeSource, { encode: async () => ({ data_base64: "AA==", key: true }), discard() {} }, {
    bitrate: 2_000_000,
    codec: "avc1.420033",
    valid: () => validFlag,
  });
  const t1 = performance.now();
  const wait1 = me.waitReady(750);
  setTimeout(() => { validFlag = false; me.invalidate(true, "protection"); }, 15);
  await wait1;
  assert.ok(performance.now() - t1 < 200, "MotionEncoder.invalidate when source cannot produce must wake 750 ms waitReady immediately");
  await me.close();

  // 2. DirectVideoCapture permanent fence wakes MotionEncoder waitReady immediately.
  const dvc = new DirectVideoCapture({
    connection: { subscribe: () => () => {}, send: async () => ({}) },
    sessionId: "s1",
    executionContextId: 1,
    worldRef: "w",
    tab: { tab_id: "tab-1", document_id: "doc-1" },
    regionId: "r1",
    width: 320,
    height: 180,
    bitrate: 2_000_000,
    policy: { unknown: false },
    allowed: () => true,
  });
  const me2 = new MotionEncoder(dvc, { encode: async () => ({ data_base64: "AA==", key: true }), discard() {} }, {
    bitrate: 2_000_000,
    codec: "avc1.420033",
    valid: () => dvc.valid(),
  });
  const t2 = performance.now();
  const wait2 = me2.waitReady(750);
  setTimeout(() => dvc.fence("navigation", true), 15);
  await wait2;
  assert.ok(performance.now() - t2 < 200, "DirectVideoCapture permanent fence must wake 750 ms waitReady immediately");
  await me2.close();
  await dvc.close();
});

test("parked silent displayPushCredit uses extended idle budget (750 ms) when no explicit budget is passed", async () => {
  const waits = [];
  const stream = {
    parked: true,
    silent: true,
    standbyDue: () => false,
    waitUnparked(ms) { waits.push(ms); return Promise.resolve(); },
    resetForDelivery() {},
  };
  const reply = await displayPushCredit(
    { generation: 1 },
    stream,
    { generation: 1, after_sequence: 0, push: { reset: false } },
  );
  assert.equal(reply.frame_sent, false);
  assert.deepEqual(waits, [750]);
});
