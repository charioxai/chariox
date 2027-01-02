// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2808: idle browser host must not wake 24 times/min in the dark via shownTimer + MirrorService.expiry.
import test from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";
import { MirrorService } from "./kernel-browser-mirror.mjs";

process.env.CHARIOX_KERNEL_BROWSER_MIRROR ??= "1";
process.env.CHARIOX_KERNEL_BROWSER_DISPLAY ??= "0";

function makeFixture(root, options = {}) {
  const pages = new Map();
  let next = 0;
  const sent = [];
  const connection = {
    isOpen: () => true,
    close: async () => {},
    subscribe: () => () => {},
    send: async (method, params = {}, session) => {
      sent.push({ method, params, session });
      if (method === "Target.getTargets") {
        return { targetInfos: [...pages].map(([targetId, tab]) => ({ targetId, type: "page", ...tab })) };
      }
      if (method === "Target.getTargetInfo") return { targetInfo: pages.get(params.targetId) };
      if (method === "Target.createTarget") {
        const id = `target-${++next}`;
        pages.set(id, { url: params.url });
        return { targetId: id };
      }
      if (method === "Target.attachToTarget") return { sessionId: `session-${params.targetId}` };
      if (method === "Target.closeTarget") {
        pages.delete(params.targetId);
        return {};
      }
      const target = session?.replace("session-", "");
      if (method === "Page.navigate" && pages.has(target)) {
        pages.set(target, { ...pages.get(target), url: params.url });
        return { frameId: "frame" };
      }
      if (method === "Page.getFrameTree") {
        return { frameTree: { frame: { id: "frame", url: "about:blank", loaderId: `doc-${target}` } } };
      }
      if (method === "Runtime.evaluate" && String(params.expression || "").includes("'popup")) {
        const id = `target-${++next}`;
        pages.set(id, { url: "about:blank" });
        return { result: { value: true } };
      }
      if (method === "Runtime.evaluate") {
        return { result: { value: { paused: 0, pausedAudible: 0, audioPlaying: 0, liveStreamPlaying: 0, remembered: 0 } } };
      }
      return {};
    },
  };
  const chromium = {
    child: null,
    start: async () => {
      chromium.child = { exitCode: null, signalCode: null };
      return "http://127.0.0.1:1";
    },
    stop: async () => {
      chromium.child = null;
    },
  };
  const browserFactory = () => ({
    connection,
    webBotAuth: { byTab: new Map() },
    ensureConnection: async () => connection,
    ensureTargetSession: async (_conn, target) => `session-${target}`,
    close: async () => {},
    reconcile: async () => ({
      tabs: [...pages].map(([target_id, tab]) => ({
        target_id,
        document_id: `doc-${target_id}`,
        title: "fixture",
        ...tab,
      })),
    }),
    manageTab: async ({ target_id }) => pages.delete(target_id),
    navigate: async ({ target_id, url }) => {
      pages.set(target_id, { url });
    },
    resolvePageTarget: async target => ({ connection, sessionId: `session-${target}` }),
    clearViewport: async () => {},
    inputCapture: { hold: async () => async () => {}, run: async (_c, _s, op) => op() },
  });
  return {
    host: new KernelBrowserHost(root, { chromium, browserFactory, ...options }),
    sent,
    pages,
    connection,
  };
}

test("Row 2808: KernelBrowserHost disarms shownTimer when stopped, 0-tab, or all tabs are frozen, and re-arms on wake/open", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-row2808-host-"));
  const { host } = makeFixture(root, {
    shownIdleMs: 30,
    unwatchedMediaPauseMs: 15,
    backgroundFreezeMs: 25,
    phoneShownIdleMs: 30,
    phoneUnwatchedMediaPauseMs: 15,
    phoneBackgroundFreezeMs: 25,
  });
  try {
    assert.equal(host.shownTimer, null, "newly constructed host with no browser must not arm shownTimer");
    assert.equal(host.mirror.expiry, null, "newly constructed host with no mirror streams must not arm MirrorService.expiry");

    await host.request({ op: "start" });
    assert.equal(host.tabs.size, 0);
    assert.equal(host.shownTimer, null, "started browser with 0 open tabs must not arm shownTimer");

    const opened = await host.request({ op: "open", url: "https://example.com/" });
    const tab = host.tabs.get(opened.tab_id);
    host.activeTarget = tab.target_id;
    assert.notEqual(host.shownTimer, null, "opening an active unfrozen tab must arm shownTimer");

    // Once the tab freezes in the dark and no audio capture is active, shownTimer disarms completely.
    host.usedAt = Date.now() - 10_000;
    host.tabUnwatchedAt.set(tab.tab_id, Date.now() - 10_000);
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(tab.target_id), true, "idle shown tab should freeze");
    assert.equal(host.shownTimer, null, "all-frozen idle browser with 0 audio captures must disarm shownTimer");

    // Waking the tab must immediately re-arm shownTimer so future idle sleep works again.
    await host.wakeTarget(tab.target_id);
    assert.equal(host.frozenTargets.has(tab.target_id), false);
    assert.notEqual(host.shownTimer, null, "waking a frozen tab must re-arm shownTimer");

    // Closing the last tab returns to 0 tabs -> shownTimer disarms again.
    await host.request({ op: "close", tab_id: tab.tab_id, generation: host.generation });
    assert.equal(host.tabs.size, 0);
    assert.equal(host.shownTimer, null, "closing the last tab must disarm shownTimer");

    // Opening a tab and stopping the browser must leave zero timers armed.
    await host.request({ op: "open", url: "https://example.org/" });
    assert.notEqual(host.shownTimer, null);
    await host.stop();
    assert.equal(host.shownTimer, null, "stop() must disarm shownTimer");
    assert.equal(host.mirror.expiry, null, "stop() must leave MirrorService.expiry disarmed");
  } finally {
    await host.stop().catch(() => {});
    clearInterval(host.shownTimer);
    clearInterval(host.mirror?.expiry);
    await rm(root, { recursive: true, force: true });
  }
});

test("Row 2808: MirrorService arms expiry timer only while streams exist and disarms when empty", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-row2808-mirror-"));
  const { host } = makeFixture(root);
  const service = new MirrorService(host);
  try {
    assert.equal(service.expiry, null, "MirrorService with 0 streams must not arm expiry interval");

    await host.request({ op: "start" });
    const opened = await host.request({ op: "open", url: "https://example.com/" });
    const sub = await service.subscribe(
      { op: "mirror_subscribe", tab_id: opened.tab_id, generation: host.generation, device_scale_factor: 1 },
      "terminal:phone",
    );
    assert.equal(service.streams.size, 1);
    assert.notEqual(service.expiry, null, "subscribing a mirror stream must arm expiry interval");

    // Dropping the last stream disarms expiry immediately.
    service.drop(sub.subscription_id);
    assert.equal(service.streams.size, 0);
    assert.equal(service.expiry, null, "dropping the last mirror stream must disarm expiry interval");

    // Re-subscribing and expiring also disarms expiry cleanly.
    const sub2 = await service.subscribe(
      { op: "mirror_subscribe", tab_id: opened.tab_id, generation: host.generation, device_scale_factor: 1 },
      "terminal:phone",
    );
    assert.notEqual(service.expiry, null);
    service.streams.get(sub2.subscription_id).expires = Date.now() - 1;
    service.expire();
    assert.equal(service.streams.size, 0);
    assert.equal(service.expiry, null, "expiring the last mirror stream must disarm expiry interval");
  } finally {
    service.clear();
    clearInterval(service.expiry);
    await host.stop().catch(() => {});
    clearInterval(host.shownTimer);
    clearInterval(host.mirror?.expiry);
    await rm(root, { recursive: true, force: true });
  }
});
