// Row 1347: per-tab remote browser audio hub, host wiring, launch allowlist, and policy exemption tests.
import test from "node:test";
import assert from "node:assert/strict";
import { BrowserAudioHub, MAX_AUDIO_SUBSCRIPTIONS, MAX_BUFFERED_AUDIO_FRAMES } from "./kernel-browser-audio.mjs";
import { scheduleHostRequest } from "./kernel-browser-host.mjs";
import { launchArguments } from "./kernel-browser-process.mjs";
import { admitComputerMutation, EXTENSIONS_REFUSED } from "./kernel-browser-policy.mjs";
import { TAB_AUDIO_OFFSCREEN_PATH, TAB_GROUPS_EXTENSION_ID } from "./kernel-browser-tab-groups.mjs";

test("Row 1347: BrowserAudioHub ref-counts capture per target, fans out frames, and stops capture when last viewer leaves", async () => {
  const started = [];
  const stopped = [];
  const hub = new BrowserAudioHub({
    startCapture: async target => {
      started.push(target);
      return { codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 };
    },
    stopCapture: async target => { stopped.push(target); },
  });

  const sub1 = await hub.subscribe({ tab_id: "tab-1", target_id: "target-a", generation: 2 });
  const sub2 = await hub.subscribe({ tab_id: "tab-1", target_id: "target-a", generation: 2 });
  assert.deepEqual(started, ["target-a"], "two viewers on the same tab share one capture");
  assert.equal(sub1.codec, "opus");
  assert.equal(sub1.sample_rate_hz, 48_000);
  assert.equal(hub.hasTab("tab-1"), true);

  const wait1 = hub.next({ subscription_id: sub1.subscription_id, wait_ms: 2_000 });
  const wait2 = hub.next({ subscription_id: sub2.subscription_id, wait_ms: 2_000 });
  hub.onCaptureEvent({
    op: "frame",
    target: "target-a",
    seq: 1,
    timestamp_us: 20_000,
    duration_us: 20_000,
    codec: "opus",
    sample_rate_hz: 48_000,
    channels: 2,
    data_base64: "T3B1cw==",
  });

  const [r1, r2] = await Promise.all([wait1, wait2]);
  assert.equal(r1.frames.length, 1);
  assert.equal(r2.frames.length, 1);
  assert.equal(r1.frames[0].data_base64, "T3B1cw==");
  assert.equal(r2.frames[0].data_base64, "T3B1cw==");
  assert.equal(r1.ended, false);

  assert.equal(await hub.unsubscribe(sub1.subscription_id), true);
  assert.deepEqual(stopped, [], "capture stays live while the second viewer remains subscribed");
  assert.equal(hub.hasTab("tab-1"), true);

  assert.equal(await hub.unsubscribe(sub2.subscription_id), true);
  assert.deepEqual(stopped, ["target-a"], "capture stops when the last viewer unsubscribes");
  assert.equal(hub.hasTab("tab-1"), false);
});

test("Row 1347: BrowserAudioHub bounds per-viewer queue, drops oldest frames on lag, and wakes waiters on tab retirement", async () => {
  const stopped = [];
  const hub = new BrowserAudioHub({
    startCapture: async () => ({ codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 }),
    stopCapture: async target => { stopped.push(target); },
  });

  const sub = await hub.subscribe({ tab_id: "tab-2", target_id: "target-b", generation: 1 });
  for (let seq = 1; seq <= MAX_BUFFERED_AUDIO_FRAMES + 5; seq++) {
    hub.onCaptureEvent({
      op: "frame",
      target: "target-b",
      seq,
      timestamp_us: seq * 20_000,
      duration_us: 20_000,
      codec: "opus",
      sample_rate_hz: 48_000,
      channels: 2,
      data_base64: Buffer.from(`f${seq}`).toString("base64"),
    });
  }

  const batch = await hub.next({ subscription_id: sub.subscription_id, wait_ms: 0 });
  assert.equal(batch.dropped, 5, "overflow drops oldest 5 frames instead of growing memory");
  assert.equal(batch.frames[0].seq, 6);

  // Drain remaining frames then park and verify tab retirement wakes waiter cleanly with ended=true.
  while ((await hub.next({ subscription_id: sub.subscription_id, wait_ms: 0 })).frames.length > 0) {}
  const parked = hub.next({ subscription_id: sub.subscription_id, wait_ms: 5_000 });
  await hub.retireTarget("target-b", "tab_closed");
  const end = await parked;
  assert.equal(end.ended, true);
  assert.equal(end.reason, "tab_closed");
  assert.deepEqual(stopped, ["target-b"]);
});

test("Row 1347: launchArguments allowlists only the pinned component extension id and audio ops run on the bridge lane", () => {
  const args = launchArguments("/tmp/profile", true);
  assert.ok(
    args.includes(`--allowlisted-extension-id=${TAB_GROUPS_EXTENSION_ID}`),
    "Chromium must allowlist only the pinned kernel tab-groups extension id for tabCapture",
  );
  for (const op of ["audio_subscribe", "audio_next", "audio_unsubscribe"]) {
    assert.deepEqual(
      scheduleHostRequest({ method: "host.browser", params: { op } }),
      { kind: "bridge" },
      `${op} must not block browser input or display barriers`,
    );
  }
});

test("Row 1347: admitComputerMutation exempts only the kernel's pinned audio offscreen document while keeping other extensions fenced", async () => {
  const makeHost = targets => ({
    chromium: { child: { exitCode: null, signalCode: null } },
    browser: {
      ensureConnection: async () => ({
        isOpen: () => true,
        send: async method => method === "Target.getTargets" ? { targetInfos: targets } : {},
      }),
    },
  });

  const withPinnedOffscreen = makeHost([
    { type: "page", url: "https://example.com/" },
    { type: "background_page", url: `chrome-extension://${TAB_GROUPS_EXTENSION_ID}${TAB_AUDIO_OFFSCREEN_PATH}` },
  ]);
  await assert.doesNotReject(
    admitComputerMutation(withPinnedOffscreen, { _agent_input: true, op: "input" }),
    "kernel's own pinned audio offscreen document must not block computer input",
  );

  const withForeignExtensionBg = makeHost([
    { type: "page", url: "https://example.com/" },
    { type: "background_page", url: "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/offscreen.html" },
  ]);
  await assert.rejects(
    admitComputerMutation(withForeignExtensionBg, { _agent_input: true, op: "input" }),
    new RegExp(EXTENSIONS_REFUSED.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")),
    "foreign extension background_page must stay fenced",
  );
});

test("Row 1347: BrowserAudioHub stops capture when retireTarget races an in-flight startCapture and skips stopCapture on start failure", async () => {
  const events = [];
  let resolveStart;
  const hub = new BrowserAudioHub({
    startCapture: target => new Promise(resolve => {
      events.push(`start:${target}`);
      resolveStart = () => {
        events.push(`started:${target}`);
        resolve({ codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 });
      };
    }),
    stopCapture: async target => { events.push(`stop:${target}`); },
  });

  const pending = hub.subscribe({ tab_id: "tab-race", target_id: "target-race", generation: 1 });
  // Wait a microtask so startCapture has started.
  await Promise.resolve();
  await hub.retireTarget("target-race", "tab_closed");
  resolveStart();

  await assert.rejects(pending, error => error?.code === "user_domain_stale_reference");
  const startedIdx = events.indexOf("started:target-race");
  const stopAfterStartIdx = events.indexOf("stop:target-race", startedIdx + 1);
  assert.ok(startedIdx >= 0 && stopAfterStartIdx > startedIdx, `expected stopCapture after startCapture resolved, got ${JSON.stringify(events)}`);

  // Two concurrent subscribers when startCapture fails must never call stopCapture.
  const failedStops = [];
  let rejectStart;
  const failHub = new BrowserAudioHub({
    startCapture: () => new Promise((_resolve, reject) => { rejectStart = reject; }),
    stopCapture: async target => { failedStops.push(target); },
  });
  const s1 = failHub.subscribe({ tab_id: "tab-f", target_id: "target-f", generation: 1 });
  const s2 = failHub.subscribe({ tab_id: "tab-f", target_id: "target-f", generation: 1 });
  await Promise.resolve();
  rejectStart(new Error("capture_denied"));
  await assert.rejects(s1, /capture_denied/);
  await assert.rejects(s2, /capture_denied/);
  assert.deepEqual(failedStops, [], "failed startCapture must not invoke stopCapture");
});

test("Row 1347: ended audio subscriptions do not exhaust MAX_AUDIO_SUBSCRIPTIONS and non-opus frames are dropped", async () => {
  const hub = new BrowserAudioHub({
    startCapture: async () => ({ codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 }),
    stopCapture: async () => {},
  });

  for (let i = 0; i < MAX_AUDIO_SUBSCRIPTIONS; i++) {
    await hub.subscribe({ tab_id: `tab-${i}`, target_id: `target-${i}`, generation: 1 });
    await hub.retireTarget(`target-${i}`, "tab_closed");
  }

  // Retired tabs without a final next() poll must not block new subscriptions.
  const fresh = await hub.subscribe({ tab_id: "tab-fresh", target_id: "target-fresh", generation: 1 });
  assert.equal(hub.hasTab("tab-fresh"), true);

  // Unknown codecs must be rejected rather than silently relabeled as opus.
  hub.onCaptureEvent({
    op: "frame",
    target: "target-fresh",
    seq: 1,
    timestamp_us: 20_000,
    duration_us: 20_000,
    codec: "pcm",
    sample_rate_hz: 48_000,
    channels: 2,
    data_base64: "AAAA",
  });
  const batch = await hub.next({ subscription_id: fresh.subscription_id, wait_ms: 0 });
  assert.deepEqual(batch.frames, []);

  // Structured audio refusal codes (never TypeError from unknown UserDomainRefusal reasons).
  await assert.rejects(
    hub.subscribe({ tab_id: "", target_id: "t", generation: 1 }),
    error => !(error instanceof TypeError) && error?.code === "invalid_request",
  );
  await assert.rejects(
    new BrowserAudioHub({}).subscribe({ tab_id: "t", target_id: "t", generation: 1 }),
    error => !(error instanceof TypeError) && error?.code === "browser_audio_unavailable",
  );
  for (let i = 1; i < MAX_AUDIO_SUBSCRIPTIONS; i++) {
    await hub.subscribe({ tab_id: `active-${i}`, target_id: `active-target-${i}`, generation: 1 });
  }
  await assert.rejects(
    hub.subscribe({ tab_id: "over", target_id: "over-target", generation: 1 }),
    error => !(error instanceof TypeError) && error?.code === "browser_audio_limit",
  );
});
