// Row 1449: verify displayPushCredit and DisplayStream.waitUnparked honor AbortSignal and cancel
// timers/waiters immediately when refining settles or a source subscription fires synchronously.
import test from "node:test";
import assert from "node:assert/strict";
import { DisplayStream } from "./kernel-browser-display.mjs";
import { displayPushCredit } from "./kernel-browser-display-credit.mjs";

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
