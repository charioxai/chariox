// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1347: per-tab remote browser audio hub, host wiring, launch allowlist, and policy exemption tests.
import test from "node:test";
import assert from "node:assert/strict";
import os from "node:os";
import path from "node:path";
import { AUDIO_SUBSCRIPTION_IDLE_MS, BrowserAudioHub, MAX_AUDIO_SUBSCRIPTIONS, MAX_BUFFERED_AUDIO_FRAMES } from "./kernel-browser-audio.mjs";
import { KernelBrowserHost, scheduleHostRequest } from "./kernel-browser-host.mjs";
import { hostErrorLabel, hostFailureMessage } from "./kernel-browser-error-label.mjs";
import { BrowserActionError } from "./browser-controller-actions.mjs";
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

  assert.deepEqual(await hub.unsubscribe(sub1.subscription_id), { unsubscribed: true, tab_id: "tab-1" });
  assert.deepEqual(stopped, [], "capture stays live while the second viewer remains subscribed");
  assert.equal(hub.hasTab("tab-1"), true);

  assert.deepEqual(await hub.unsubscribe(sub2.subscription_id), { unsubscribed: true, tab_id: "tab-1" });
  assert.deepEqual(stopped, ["target-a"], "capture stops when the last viewer unsubscribes");
  assert.equal(hub.hasTab("tab-1"), false);

  assert.deepEqual(await hub.unsubscribe(sub2.subscription_id), { unsubscribed: false, tab_id: null });
  assert.deepEqual(await hub.unsubscribe("missing-subscription"), { unsubscribed: false, tab_id: null });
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

test("Row 1591: admitComputerMutation exempts Chrome built-in component background pages only when not installed and with no sibling targets", async () => {
  const refusedPattern = new RegExp(EXTENSIONS_REFUSED.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  const makeHost = (targets, extensionsReply) => ({
    chromium: { child: { exitCode: null, signalCode: null } },
    browser: {
      ensureConnection: async () => ({
        isOpen: () => true,
        send: async method => {
          if (method === "Target.getTargets") return { targetInfos: targets };
          if (method === "Extensions.getExtensions") {
            if (extensionsReply instanceof Error) throw extensionsReply;
            return extensionsReply;
          }
          return {};
        },
      }),
    },
  });

  // 1. Genuine built-in Hangouts component background_page: not in Extensions.getExtensions and no sibling targets.
  await assert.doesNotReject(
    admitComputerMutation(
      makeHost([
        { type: "page", url: "https://example.com/" },
        { type: "background_page", title: "Google Hangouts", url: "chrome-extension://nkeimhogjdpnpccoofpliimaahmaaome/background.html" },
      ], { extensions: [] }),
      { _agent_input: true, op: "input" },
    ),
    "built-in Hangouts component background page must not block Computer mutations at startup",
  );

  // 2. Spoofed/takeover extension carrying the SAME id (even with same URL/title and idle service worker): listed in Extensions.getExtensions -> REFUSED.
  await assert.rejects(
    admitComputerMutation(
      makeHost([
        { type: "page", url: "https://example.com/" },
        { type: "background_page", title: "Google Hangouts", url: "chrome-extension://nkeimhogjdpnpccoofpliimaahmaaome/background.html" },
      ], { extensions: [{ id: "nkeimhogjdpnpccoofpliimaahmaaome", name: "Takeover", version: "1.0", enabled: true }] }),
      { _agent_input: true, op: "input" },
    ),
    refusedPattern,
    "an installed or unpacked extension carrying the same id must stay fenced",
  );

  // 3. Spoofed MV3 extension with a sibling service_worker target of the same id -> REFUSED even if Extensions.getExtensions were empty.
  await assert.rejects(
    admitComputerMutation(
      makeHost([
        { type: "page", url: "https://example.com/" },
        { type: "service_worker", url: "chrome-extension://nkeimhogjdpnpccoofpliimaahmaaome/sw.js" },
        { type: "background_page", title: "Google Hangouts", url: "chrome-extension://nkeimhogjdpnpccoofpliimaahmaaome/background.html" },
      ], { extensions: [] }),
      { _agent_input: true, op: "input" },
    ),
    refusedPattern,
    "sibling service_worker of the same extension id must stay fenced",
  );

  // 4. Visible page of the built-in component opened by the person -> REFUSED.
  await assert.rejects(
    admitComputerMutation(
      makeHost([
        { type: "page", url: "https://example.com/" },
        { type: "page", url: "chrome-extension://nkeimhogjdpnpccoofpliimaahmaaome/background.html" },
      ], { extensions: [] }),
      { _agent_input: true, op: "input" },
    ),
    refusedPattern,
    "visible page of the built-in component must stay fenced",
  );

  // 5. Fail-closed when Extensions.getExtensions fails or is unsupported.
  await assert.rejects(
    admitComputerMutation(
      makeHost([
        { type: "page", url: "https://example.com/" },
        { type: "background_page", title: "Google Hangouts", url: "chrome-extension://nkeimhogjdpnpccoofpliimaahmaaome/background.html" },
      ], new Error("Method not found")),
      { _agent_input: true, op: "input" },
    ),
    refusedPattern,
    "must fail closed when Extensions.getExtensions is unavailable",
  );
});

test("Row 1484: BrowserAudioHub reaps unpolled stale subscriptions so tabCapture/AudioService stop burning CPU after viewer disconnect", async () => {
  assert.equal(AUDIO_SUBSCRIPTION_IDLE_MS, 30_000);
  let clock = 1_000;
  const stopped = [];
  const hub = new BrowserAudioHub({
    startCapture: async () => ({ codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 }),
    stopCapture: async target => { stopped.push(target); },
    idleTimeoutMs: 5_000,
    now: () => clock,
  });

  const sub = await hub.subscribe({ tab_id: "tab-1", target_id: "target-stale", generation: 1 });
  assert.equal(hub.size, 1);

  // Active poll resets activity clock and keeps subscription alive.
  clock = 4_000;
  await hub.next({ subscription_id: sub.subscription_id, wait_ms: 0 });
  clock = 8_000;
  assert.equal(await hub.reapIdle(), 0);
  assert.equal(hub.size, 1);
  assert.deepEqual(stopped, []);

  // Once idle past idleTimeoutMs with no waiter, reapIdle retires subscription and stops capture.
  clock = 9_500;
  assert.equal(await hub.reapIdle(), 1);
  assert.equal(hub.size, 0);
  assert.deepEqual(stopped, ["target-stale"]);
});

test("Row 1347: BrowserAudioHub stops capture if sole viewer unsubscribes or target retires mid-start, and reuses in-flight start for a second viewer", async () => {
  // Case 1: Sole subscriber unsubscribes while startCapture is still awaiting -> stopCapture must run AFTER startCapture resolves (not prematurely before).
  let resolveStart1;
  const events1 = [];
  const hub1 = new BrowserAudioHub({
    startCapture: target => new Promise(resolve => {
      events1.push(`start:${target}`);
      resolveStart1 = () => {
        events1.push(`started:${target}`);
        resolve({ codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 });
      };
    }),
    stopCapture: async target => { events1.push(`stop:${target}`); },
  });
  const sub1Promise = hub1.subscribe({ tab_id: "tab-1", target_id: "target-a", generation: 1 });
  const sub1Id = [...hub1.subscriptions.keys()][0];
  assert.ok(sub1Id, "subscription registered while startCapture awaits");
  assert.deepEqual(await hub1.unsubscribe(sub1Id), { unsubscribed: true, tab_id: "tab-1" });
  assert.deepEqual(events1, ["start:target-a"], "must not call stopCapture before startCapture finishes");
  const staleErr = err => err?.code === "user_domain_stale_reference" && err?.race === "audio_subscription_closed";
  resolveStart1();
  await assert.rejects(sub1Promise, staleErr);
  assert.deepEqual(events1, ["start:target-a", "started:target-a", "stop:target-a"], "must stop leaked capture once startCapture settles");
  assert.equal(hub1.size, 0);

  // Case 2: Target retires while startCapture is still awaiting -> stopCapture runs once after startCapture settles.
  let resolveStart2;
  const events2 = [];
  const hub2 = new BrowserAudioHub({
    startCapture: target => new Promise(resolve => {
      events2.push(`start:${target}`);
      resolveStart2 = () => {
        events2.push(`started:${target}`);
        resolve({ codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 });
      };
    }),
    stopCapture: async target => { events2.push(`stop:${target}`); },
  });
  const sub2Promise = hub2.subscribe({ tab_id: "tab-2", target_id: "target-b", generation: 1 });
  await hub2.retireTarget("target-b", "tab_closed");
  resolveStart2();
  await assert.rejects(sub2Promise, staleErr);
  assert.deepEqual(events2, ["start:target-b", "started:target-b", "stop:target-b"], "must stop capture when target retired mid-start");

  // Case 3: Sub1 unsubscribes mid-start, then Sub2 subscribes before startCapture settles -> reuses single in-flight startCapture without stopping.
  let resolveStart3;
  let startCalls3 = 0;
  const stops3 = [];
  const hub3 = new BrowserAudioHub({
    startCapture: () => new Promise(resolve => {
      startCalls3++;
      resolveStart3 = () => resolve({ codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 });
    }),
    stopCapture: async target => { stops3.push(target); },
  });
  const s3a = hub3.subscribe({ tab_id: "tab-3", target_id: "target-c", generation: 1 });
  const s3aId = [...hub3.subscriptions.keys()][0];
  await hub3.unsubscribe(s3aId);
  const s3b = hub3.subscribe({ tab_id: "tab-3", target_id: "target-c", generation: 1 });
  resolveStart3();
  await assert.rejects(s3a, staleErr);
  const sub3b = await s3b;
  assert.equal(startCalls3, 1, "second viewer reuses in-flight startCapture instead of starting a conflicting capture");
  assert.deepEqual(stops3, [], "capture remains live for second viewer");

  // Case 4: Non-Opus frames are rejected instead of being mislabeled as opus.
  hub3.onCaptureEvent({ op: "frame", target: "target-c", seq: 1, codec: "pcm", data_base64: "AAAA" });
  const empty = await hub3.next({ subscription_id: sub3b.subscription_id, wait_ms: 0 });
  assert.equal(empty.frames.length, 0, "non-opus frames must not be queued");

  assert.deepEqual(await hub3.unsubscribe(sub3b.subscription_id), { unsubscribed: true, tab_id: "tab-3" });
  assert.deepEqual(stops3, ["target-c"], "capture stops once second viewer unsubscribes");
});

test("Row 1347: audio validation, subscription limit, and unavailable capture throw typed BrowserActionError instead of crashing UserDomainRefusal", async () => {
  const unavailableHub = new BrowserAudioHub();
  await assert.rejects(
    unavailableHub.subscribe({ tab_id: "", target_id: "target-1", generation: 1 }),
    error => error instanceof BrowserActionError && error.code === "invalid_request",
    "invalid subscribe args must reject with BrowserActionError(invalid_request)",
  );
  await assert.rejects(
    unavailableHub.subscribe({ tab_id: "tab-1", target_id: "target-1", generation: 1 }),
    error => error instanceof BrowserActionError && error.code === "browser_audio_unavailable",
    "missing startCapture must reject with BrowserActionError(browser_audio_unavailable)",
  );
  await assert.rejects(
    unavailableHub.next({}),
    error => error instanceof BrowserActionError && error.code === "invalid_request",
    "missing subscription_id must reject with BrowserActionError(invalid_request)",
  );

  const hub = new BrowserAudioHub({
    startCapture: async () => ({ codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 }),
    stopCapture: async () => {},
  });
  for (let i = 0; i < MAX_AUDIO_SUBSCRIPTIONS; i++) {
    await hub.subscribe({ tab_id: `tab-${i}`, target_id: `target-${i}`, generation: 1 });
  }
  let limitError = null;
  await assert.rejects(
    hub.subscribe({ tab_id: "tab-over", target_id: "target-over", generation: 1 }),
    error => {
      limitError = error;
      return error instanceof BrowserActionError && error.code === "browser_audio_limit";
    },
    "exceeding MAX_AUDIO_SUBSCRIPTIONS must reject with BrowserActionError(browser_audio_limit)",
  );
  assert.match(hostErrorLabel(limitError), /browser_audio_limit kernel-browser-audio\.mjs:/);
  assert.match(hostFailureMessage(limitError), /browser_audio_limit kernel-browser-audio\.mjs:/);

  const host = new KernelBrowserHost(path.join(os.tmpdir(), "chariox-audio-refusal-unused"));
  let hostError = null;
  await assert.rejects(
    host.audio.subscribe({ tab_id: "tab-1", target_id: "target-1", generation: 1 }),
    error => {
      hostError = error;
      return error instanceof BrowserActionError && error.code === "browser_audio_unavailable";
    },
    "host audio subscribe without tab extension must reject with BrowserActionError(browser_audio_unavailable)",
  );
  assert.match(hostErrorLabel(hostError), /browser_audio_unavailable kernel-browser-host\.mjs:/);
  assert.match(hostFailureMessage(hostError), /browser_audio_unavailable kernel-browser-host\.mjs:/);

  const missingSubReply = await host.handle({ id: 1, method: "host.browser", params: { op: "audio_next" } });
  assert.equal(missingSubReply.ok, false);
  assert.equal(missingSubReply.error.code, "kernel_browser_failed");
  assert.match(missingSubReply.error.message, /invalid_request kernel-browser-audio\.mjs:/);
  assert.doesNotMatch(missingSubReply.error.message, /TypeError/);
});

test("Row 2272: BrowserAudioHub forwards speaker=false, serializes live setSpeaker toggles including mid-start, and schedules audio_set_speaker on bridge", async () => {
  assert.deepEqual(
    scheduleHostRequest({ method: "host.browser", params: { op: "audio_set_speaker", tab_id: "t", generation: 1, speaker: false } }),
    { kind: "bridge" },
  );

  let resolveStart;
  const starts = [];
  const toggles = [];
  const hub = new BrowserAudioHub({
    startCapture: (target, opts) => new Promise(resolve => {
      starts.push([target, opts]);
      resolveStart = () => resolve({ codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 });
    }),
    setCaptureSpeaker: async (target, speaker) => { toggles.push([target, speaker]); },
    stopCapture: async () => {},
  });

  // Start remote-only capture (speaker: false), then a local viewer joins BEFORE startCapture finishes.
  const subPromise = hub.subscribe({ tab_id: "tab-1", target_id: "target-speaker", generation: 1, speaker: false });
  await Promise.resolve();
  const joinPromise = hub.setSpeaker("target-speaker", true);
  assert.deepEqual(starts, [["target-speaker", { speaker: false }]]);
  assert.deepEqual(toggles, [], "must wait until startCapture finishes before toggling speaker");

  resolveStart();
  const [sub, applied] = await Promise.all([subPromise, joinPromise]);
  assert.equal(applied, true);
  assert.deepEqual(toggles, [["target-speaker", true]], "mid-start local join must apply once capture starts");

  // Redundant true is a no-op; leaving flips to false.
  assert.equal(await hub.setSpeaker("target-speaker", true), true);
  assert.deepEqual(toggles, [["target-speaker", true]]);
  assert.equal(await hub.setSpeaker("target-speaker", false), true);
  assert.deepEqual(toggles, [["target-speaker", true], ["target-speaker", false]]);

  await hub.unsubscribe(sub.subscription_id);
  assert.equal(await hub.setSpeaker("target-speaker", true), false, "inactive target returns false");
});
