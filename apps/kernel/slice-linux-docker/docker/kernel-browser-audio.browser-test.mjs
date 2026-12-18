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
