// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1347: real Chromium end-to-end verification of tabCapture -> WebCodecs Opus streaming,
// silence gating, and offscreen document teardown.
import test from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { spawn } from "node:child_process";
import os from "node:os";
import path from "node:path";
import { BrowserAudioHub } from "./kernel-browser-audio.mjs";
import { launchArguments } from "./kernel-browser-process.mjs";
import { ChromeTabGroups, TAB_AUDIO_OFFSCREEN_PATH, TAB_GROUPS_EXTENSION_ID, writeTabGroupsExtension } from "./kernel-browser-tab-groups.mjs";

const CHROME = process.env.CHARIOX_TEST_CHROMIUM || "/usr/bin/google-chrome";

function createWsCdp(wsUrl) {
  const ws = new WebSocket(wsUrl);
  let seq = 0;
  const pending = new Map();
  const listeners = new Set();
  const ready = new Promise((resolve, reject) => {
    ws.addEventListener("open", () => resolve());
    ws.addEventListener("error", err => reject(err));
  });
  ws.addEventListener("message", ev => {
    const msg = JSON.parse(ev.data);
    if (msg.id && pending.has(msg.id)) {
      const p = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) p.reject(new Error(msg.error.message || JSON.stringify(msg.error)));
      else p.resolve(msg.result);
    } else {
      for (const listener of [...listeners]) listener(msg);
    }
  });
  return {
    ready,
    isOpen: () => ws.readyState === WebSocket.OPEN,
    subscribe(fn) {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    send(method, params = {}, sessionId) {
      return new Promise((resolve, reject) => {
        const id = ++seq;
        pending.set(id, { resolve, reject });
        ws.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }));
      });
    },
    close() { ws.close(); },
  };
}

test("Row 1347: real Chrome streams live Opus frames from an audible tab, gates silence, and closes offscreen on unsubscribe", { timeout: 30_000 }, async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-browser-audio-e2e-"));
  const profile = path.join(root, "profile");
  const args = launchArguments(profile, true)
    .filter(arg => arg !== "--remote-debugging-pipe")
    .concat(["--remote-debugging-port=0", "--no-sandbox", "--disable-gpu"]);
  const proc = spawn(CHROME, args, { stdio: ["ignore", "pipe", "pipe"] });
  let stderr = "";
  let cdp = null;
  let tabGroups = null;
  try {
    const wsUrl = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`Chrome startup timeout: ${stderr}`)), 15_000);
      proc.stderr.on("data", chunk => {
        stderr += chunk.toString();
        const match = stderr.match(/DevTools listening on (ws:\/\/[^\s]+)/);
        if (match) { clearTimeout(timer); resolve(match[1]); }
      });
      proc.once("exit", code => { clearTimeout(timer); reject(new Error(`Chrome exited (${code}): ${stderr}`)); });
    });

    cdp = createWsCdp(wsUrl);
    await cdp.ready;

    const hub = new BrowserAudioHub({
      startCapture: target => tabGroups.startAudioCapture(target),
      stopCapture: target => tabGroups.stopAudioCapture(target),
    });
    tabGroups = new ChromeTabGroups(cdp, () => {}, event => hub.onCaptureEvent(event));
    await tabGroups.load(await writeTabGroupsExtension(root));

    const { targetInfos } = await cdp.send("Target.getTargets");
    const page = targetInfos.find(t => t.type === "page");
    assert.ok(page, "initial page target must exist");
    const { sessionId: pageSession } = await cdp.send("Target.attachToTarget", { targetId: page.targetId, flatten: true });

    // Start a real right-channel-only stereo 440 Hz tone (left channel silent, right channel audible)
    // to verify multi-channel silence detection and simultaneous host AudioContext loopback in Chrome.
    await cdp.send("Runtime.evaluate", {
      expression: `(() => {
        const ctx = new AudioContext();
        const osc = ctx.createOscillator();
        const gain = ctx.createGain();
        const merger = ctx.createChannelMerger(2);
        gain.gain.value = 0.4;
        osc.frequency.value = 440;
        osc.connect(gain);
        gain.connect(merger, 0, 1);
        merger.connect(ctx.destination);
        osc.start();
        window.__testStopAudio = () => { gain.gain.value = 0; osc.stop(); return ctx.close(); };
        return ctx.resume().then(() => ctx.state);
      })()`,
      userGesture: true,
      awaitPromise: true,
      returnByValue: true,
    }, pageSession);

    const sub = await hub.subscribe({ tab_id: "host-tab-1", target_id: page.targetId, generation: 1 });
    assert.equal(sub.codec, "opus");
    assert.equal(sub.sample_rate_hz, 48_000);
    assert.equal(sub.channels, 2);

    const received = [];
    const deadline = Date.now() + 5_000;
    while (received.length < 5 && Date.now() < deadline) {
      const batch = await hub.next({ subscription_id: sub.subscription_id, wait_ms: 1_000 });
      received.push(...batch.frames);
    }
    assert.ok(received.length >= 5, `expected >= 5 Opus frames, got ${received.length}`);
    const decodedSizes = received.map(f => Buffer.from(f.data_base64, "base64").byteLength);
    assert.ok(
      decodedSizes.some(size => size > 20),
      `expected real encoded Opus frames (> 20 bytes), got sizes ${JSON.stringify(decodedSizes)}`,
    );

    // Stop the oscillator and verify silence gating suppresses idle frames.
    await cdp.send("Runtime.evaluate", { expression: "window.__testStopAudio()", awaitPromise: true }, pageSession);
    await new Promise(resolve => setTimeout(resolve, 250));
    // Drain trailing fade-out frames.
    await hub.next({ subscription_id: sub.subscription_id, wait_ms: 0 });
    const idle = await hub.next({ subscription_id: sub.subscription_id, wait_ms: 300 });
    assert.equal(idle.frames.length, 0, "silence gating must send zero frames once audio stops");

    // Unsubscribe and confirm offscreen capture document is torn down.
    await hub.unsubscribe(sub.subscription_id);
    await new Promise(resolve => setTimeout(resolve, 150));
    const afterTargets = (await cdp.send("Target.getTargets")).targetInfos;
    assert.equal(
      afterTargets.some(t => t.url === `chrome-extension://${TAB_GROUPS_EXTENSION_ID}${TAB_AUDIO_OFFSCREEN_PATH}`),
      false,
      "offscreen audio capture document must close once the last viewer unsubscribes",
    );
  } finally {
    tabGroups?.close();
    cdp?.close();
    if (proc.exitCode === null && proc.signalCode === null) {
      const exited = new Promise(resolve => proc.once("exit", resolve));
      proc.kill("SIGKILL");
      await Promise.race([exited, new Promise(resolve => setTimeout(resolve, 2000))]);
    }
    await rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  }
});

test("Row 1347: offscreen encoder adapts to 44100 Hz and mono captured AudioData instead of failing with encoder_error", { timeout: 30_000 }, async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-browser-audio-44k-"));
  const profile = path.join(root, "profile");
  const args = launchArguments(profile, true)
    .filter(arg => arg !== "--remote-debugging-pipe")
    .concat(["--remote-debugging-port=0", "--no-sandbox", "--disable-gpu"]);
  const proc = spawn(CHROME, args, { stdio: ["ignore", "pipe", "pipe"] });
  let stderr = "";
  let cdp = null;
  let tabGroups = null;
  try {
    const wsUrl = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`Chrome startup timeout: ${stderr}`)), 15_000);
      proc.stderr.on("data", chunk => {
        stderr += chunk.toString();
        const match = stderr.match(/DevTools listening on (ws:\/\/[^\s]+)/);
        if (match) { clearTimeout(timer); resolve(match[1]); }
      });
      proc.once("exit", code => { clearTimeout(timer); reject(new Error(`Chrome exited (${code}): ${stderr}`)); });
    });

    cdp = createWsCdp(wsUrl);
    await cdp.ready;

    const endedEvents = [];
    const hub = new BrowserAudioHub({
      startCapture: target => tabGroups.startAudioCapture(target),
      stopCapture: target => tabGroups.stopAudioCapture(target),
    });
    tabGroups = new ChromeTabGroups(cdp, () => {}, event => {
      if (event?.op === "ended") endedEvents.push(event);
      hub.onCaptureEvent(event);
    });
    await tabGroups.load(await writeTabGroupsExtension(root));

    const { targetInfos } = await cdp.send("Target.getTargets");
    const page = targetInfos.find(t => t.type === "page");
    assert.ok(page, "initial page target must exist");

    // Create the real offscreen document by starting and stopping an initial capture, then feed
    // real 44100 Hz stereo (matching confined Linux / 44.1 kHz macOS hosts) and 44100 Hz mono
    // MediaStreams from WebAudio into the real offscreen.js AudioEncoder pipeline.
    const warmup = await hub.subscribe({ tab_id: "host-tab-warmup", target_id: page.targetId, generation: 1 });
    const offTargets = (await cdp.send("Target.getTargets")).targetInfos;
    const offscreen = offTargets.find(t => t.url === `chrome-extension://${TAB_GROUPS_EXTENSION_ID}${TAB_AUDIO_OFFSCREEN_PATH}`);
    assert.ok(offscreen, "offscreen audio capture document must exist");
    const { sessionId: offSession } = await cdp.send("Target.attachToTarget", { targetId: offscreen.targetId, flatten: true });
    await cdp.send("Runtime.evaluate", {
      expression: `(() => {
        const sources = [];
        window.__testAudioSources = sources;
        window.__testStreamMode = { sampleRate: 44100, channels: 2 };
        navigator.mediaDevices.getUserMedia = async () => {
          const { sampleRate, channels } = window.__testStreamMode;
          const ctx = new AudioContext({ sampleRate });
          const osc = ctx.createOscillator();
          const gain = ctx.createGain();
          gain.gain.value = 0.35;
          osc.frequency.value = 440;
          const dest = ctx.createMediaStreamDestination();
          dest.channelCount = channels;
          dest.channelCountMode = "explicit";
          osc.connect(gain).connect(dest);
          osc.start();
          await ctx.resume();
          sources.push({ ctx, osc });
          return dest.stream;
        };
      })()`,
      awaitPromise: true,
    }, offSession);

    // Restart capture against the 44100 Hz stereo stream (keep offscreen open by swapping via a second tab target).
    const { targetId: tab2 } = await cdp.send("Target.createTarget", { url: "about:blank" });
    const sub44Stereo = await hub.subscribe({ tab_id: "host-tab-44s", target_id: tab2, generation: 1 });
    await hub.unsubscribe(warmup.subscription_id);

    const frames44Stereo = [];
    const deadline1 = Date.now() + 5_000;
    while (frames44Stereo.length < 5 && Date.now() < deadline1) {
      const batch = await hub.next({ subscription_id: sub44Stereo.subscription_id, wait_ms: 1_000 });
      frames44Stereo.push(...batch.frames);
      if (batch.ended) break;
    }
    assert.equal(
      endedEvents.filter(e => e.target === tab2).length,
      0,
      `44100 Hz stereo capture must not fail with encoder_error, got ${JSON.stringify(endedEvents)}`,
    );
    assert.ok(frames44Stereo.length >= 5, `expected >= 5 Opus frames from 44100 Hz stereo stream, got ${frames44Stereo.length}`);
    assert.equal(frames44Stereo[0].sample_rate_hz, 48_000);
    assert.equal(frames44Stereo[0].channels, 2);

    // Verify captured Opus chunks decode cleanly with non-zero RMS in real WebCodecs AudioDecoder.
    const decodeCheck = await cdp.send("Runtime.evaluate", {
      expression: `(async () => {
        const frames = ${JSON.stringify(frames44Stereo.slice(0, 6).map(f => ({ ts: f.timestamp_us, dur: f.duration_us, sr: f.sample_rate_hz, ch: f.channels, b64: f.data_base64 })))};
        let decoded = 0, maxRms = 0, errs = [];
        const dec = new AudioDecoder({
          output: ad => {
            decoded++;
            const buf = new Float32Array(ad.numberOfFrames);
            ad.copyTo(buf, { planeIndex: 0, format: "f32-planar" });
            let sum = 0;
            for (let i = 0; i < buf.length; i++) sum += buf[i] * buf[i];
            maxRms = Math.max(maxRms, Math.sqrt(sum / buf.length));
            ad.close();
          },
          error: e => errs.push(String(e)),
        });
        dec.configure({ codec: "opus", sampleRate: frames[0].sr, numberOfChannels: frames[0].ch });
        for (const f of frames) {
          const bin = atob(f.b64);
          const u = new Uint8Array(bin.length);
          for (let i = 0; i < bin.length; i++) u[i] = bin.charCodeAt(i);
          dec.decode(new EncodedAudioChunk({ type: "key", timestamp: f.ts, duration: f.dur, data: u }));
        }
        await dec.flush();
        dec.close();
        return { decoded, maxRms, errs };
      })()`,
      awaitPromise: true,
      returnByValue: true,
    }, offSession);
    assert.deepEqual(decodeCheck.result.value.errs, []);
    assert.ok(decodeCheck.result.value.decoded >= 4, `expected >= 4 decoded frames, got ${decodeCheck.result.value.decoded}`);
    assert.ok(decodeCheck.result.value.maxRms > 0.05, `expected audible decoded RMS > 0.05, got ${decodeCheck.result.value.maxRms}`);

    // Now test 44100 Hz mono (1ch) capture as well.
    await cdp.send("Runtime.evaluate", { expression: `window.__testStreamMode = { sampleRate: 44100, channels: 1 };` }, offSession);
    const { targetId: tab3 } = await cdp.send("Target.createTarget", { url: "about:blank" });
    const sub44Mono = await hub.subscribe({ tab_id: "host-tab-44m", target_id: tab3, generation: 1 });
    await hub.unsubscribe(sub44Stereo.subscription_id);

    const frames44Mono = [];
    const deadline2 = Date.now() + 5_000;
    while (frames44Mono.length < 5 && Date.now() < deadline2) {
      const batch = await hub.next({ subscription_id: sub44Mono.subscription_id, wait_ms: 1_000 });
      frames44Mono.push(...batch.frames);
      if (batch.ended) break;
    }
    assert.equal(
      endedEvents.filter(e => e.target === tab3).length,
      0,
      `44100 Hz mono capture must not fail with encoder_error, got ${JSON.stringify(endedEvents)}`,
    );
    assert.ok(frames44Mono.length >= 5, `expected >= 5 Opus frames from 44100 Hz mono stream, got ${frames44Mono.length}`);
    assert.equal(frames44Mono[0].channels, 1);

    await cdp.send("Runtime.evaluate", {
      expression: `Promise.all((window.__testAudioSources || []).map(s => { try { s.osc.stop(); } catch {} return s.ctx.close().catch(() => {}); }))`,
      awaitPromise: true,
    }, offSession).catch(() => {});
    await hub.unsubscribe(sub44Mono.subscription_id);
  } finally {
    tabGroups?.close();
    cdp?.close();
    if (proc.exitCode === null && proc.signalCode === null) {
      const exited = new Promise(resolve => proc.once("exit", resolve));
      proc.kill("SIGKILL");
      await Promise.race([exited, new Promise(resolve => setTimeout(resolve, 2000))]);
    }
    await rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  }
});

test("Row 2272: real Chrome remote-only capture keeps host speakers silent and toggles host AudioContext live without stopping Opus", { timeout: 30_000 }, async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-browser-audio-r2272-"));
  const profile = path.join(root, "profile");
  const args = launchArguments(profile, true)
    .filter(arg => arg !== "--remote-debugging-pipe")
    .concat(["--remote-debugging-port=0", "--no-sandbox", "--disable-gpu"]);
  const proc = spawn(CHROME, args, { stdio: ["ignore", "pipe", "pipe"] });
  let stderr = "";
  let cdp = null;
  let observer = null;
  let tabGroups = null;
  try {
    const wsUrl = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`Chrome startup timeout: ${stderr}`)), 15_000);
      proc.stderr.on("data", chunk => {
        stderr += chunk.toString();
        const match = stderr.match(/DevTools listening on (ws:\/\/[^\s]+)/);
        if (match) { clearTimeout(timer); resolve(match[1]); }
      });
      proc.once("exit", code => { clearTimeout(timer); reject(new Error(`Chrome exited (${code}): ${stderr}`)); });
    });

    cdp = createWsCdp(wsUrl);
    await cdp.ready;
    observer = createWsCdp(wsUrl);
    await observer.ready;

    const hub = new BrowserAudioHub({
      startCapture: (target, { speaker } = {}) => tabGroups.startAudioCapture(target, speaker),
      setCaptureSpeaker: (target, speaker) => tabGroups.setAudioSpeaker(target, speaker),
      stopCapture: target => tabGroups.stopAudioCapture(target),
    });
    tabGroups = new ChromeTabGroups(cdp, () => {}, event => hub.onCaptureEvent(event));
    await tabGroups.load(await writeTabGroupsExtension(root));

    const { targetInfos } = await cdp.send("Target.getTargets");
    const page = targetInfos.find(t => t.type === "page");
    assert.ok(page, "initial page target must exist");
    const { sessionId: pageSession } = await cdp.send("Target.attachToTarget", { targetId: page.targetId, flatten: true });
    await cdp.send("Runtime.evaluate", {
      expression: `(() => {
        const ctx = new AudioContext();
        const osc = ctx.createOscillator();
        const gain = ctx.createGain();
        gain.gain.value = 0.35;
        osc.frequency.value = 440;
        osc.connect(gain).connect(ctx.destination);
        osc.start();
        window.__stop = () => { osc.stop(); return ctx.close(); };
        return ctx.resume().then(() => ctx.state);
      })()`,
      userGesture: true,
      awaitPromise: true,
      returnByValue: true,
    }, pageSession);

    // 1. Remote-only capture (speaker: false): Opus streams while zero host AudioContexts are created.
    const sub = await hub.subscribe({ tab_id: "host-tab-2272", target_id: page.targetId, generation: 1, speaker: false });
    const frames1 = [];
    const d1 = Date.now() + 5_000;
    while (frames1.length < 4 && Date.now() < d1) {
      const batch = await hub.next({ subscription_id: sub.subscription_id, wait_ms: 1_000 });
      frames1.push(...batch.frames);
    }
    assert.ok(frames1.length >= 4, `expected >= 4 Opus frames with speaker=false, got ${frames1.length}`);

    const offscreenUrl = `chrome-extension://${TAB_GROUPS_EXTENSION_ID}${TAB_AUDIO_OFFSCREEN_PATH}`;
    const offTarget = (await observer.send("Target.getTargets")).targetInfos.find(t => t.url === offscreenUrl);
    assert.ok(offTarget, "offscreen capture document must exist");
    const webAudioEvents = [];
    const { sessionId: offSession } = await observer.send("Target.attachToTarget", { targetId: offTarget.targetId, flatten: true });
    observer.subscribe(msg => {
      if (msg.sessionId === offSession && msg.method?.startsWith("WebAudio.")) {
        webAudioEvents.push(msg);
      }
    });
    await observer.send("WebAudio.enable", {}, offSession);
    await new Promise(resolve => setTimeout(resolve, 150));
    assert.equal(
      webAudioEvents.filter(e => e.method === "WebAudio.contextCreated").length,
      0,
      "remote-only capture must not create any host AudioContext",
    );

    // 2. Local viewer joins (speaker: true): host AudioContext connects live while Opus keeps streaming.
    assert.equal(await hub.setSpeaker(page.targetId, true), true);
    await new Promise(resolve => setTimeout(resolve, 200));
    assert.equal(webAudioEvents.filter(e => e.method === "WebAudio.contextCreated").length, 1);
    assert.ok(webAudioEvents.filter(e => e.method === "WebAudio.nodesConnected").length >= 1);
    const frames2 = [];
    const d2 = Date.now() + 5_000;
    while (frames2.length < 4 && Date.now() < d2) {
      const batch = await hub.next({ subscription_id: sub.subscription_id, wait_ms: 1_000 });
      frames2.push(...batch.frames);
    }
    assert.ok(frames2.length >= 4, "Opus frames must keep streaming after speaker=true");

    // 3. Local viewer leaves (speaker: false): host AudioContext closes live while Opus keeps streaming.
    assert.equal(await hub.setSpeaker(page.targetId, false), true);
    await new Promise(resolve => setTimeout(resolve, 200));
    assert.ok(
      webAudioEvents.some(e => e.method === "WebAudio.contextChanged" && e.params?.context?.contextState === "closed"),
      "speaker=false must close the host AudioContext",
    );
    assert.ok(webAudioEvents.filter(e => e.method === "WebAudio.nodesDisconnected").length >= 1);
    const frames3 = [];
    const d3 = Date.now() + 5_000;
    while (frames3.length < 4 && Date.now() < d3) {
      const batch = await hub.next({ subscription_id: sub.subscription_id, wait_ms: 1_000 });
      frames3.push(...batch.frames);
    }
    assert.ok(frames3.length >= 4, "Opus frames must keep streaming after speaker=false");

    await hub.unsubscribe(sub.subscription_id);
  } finally {
    tabGroups?.close();
    observer?.close();
    cdp?.close();
    if (proc.exitCode === null && proc.signalCode === null) {
      const exited = new Promise(resolve => proc.once("exit", resolve));
      proc.kill("SIGKILL");
      await Promise.race([exited, new Promise(resolve => setTimeout(resolve, 2000))]);
    }
    await rm(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 });
  }
});
