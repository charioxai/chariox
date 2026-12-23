import assert from "node:assert/strict";
import test from "node:test";
import { applyBrowserBar } from "./browser-controller-bar.mjs";

function fakeBrowser(windows, windowOfTarget) {
  const calls = [];
  return {
    calls,
    windows,
    connection: {
      async send(method, params) {
        calls.push([method, params]);
        if (method === "Browser.getWindowForTarget") {
          if (!(params.targetId in windowOfTarget)) throw new Error("No target with given id found");
          return { windowId: windowOfTarget[params.targetId] };
        }
        if (method === "Browser.getWindowBounds") return { bounds: { windowState: windows[params.windowId] } };
        if (method === "Browser.setWindowBounds") {
          windows[params.windowId] = params.bounds.windowState;
          return {};
        }
        throw new Error(`unexpected ${method}`);
      },
    },
  };
}

test("ordinary Tabs' windows are fullscreen while the bar is hidden; App view windows are left alone", async () => {
  const fake = fakeBrowser({ 1: "normal", 2: "maximized", 3: "fullscreen" }, { a: 1, b: 1, c: 2, app: 3 });
  const pages = ["a", "b", "c", "app", "gone"].map((targetId) => ({ targetId }));
  assert.equal(await applyBrowserBar(fake.connection, pages, new Set(["app"]), false), 2);
  assert.deepEqual(fake.windows, { 1: "fullscreen", 2: "fullscreen", 3: "fullscreen" });
  // Chromium leaves maximized through normal; one window holding two Tabs is set once.
  const sets = fake.calls.filter(([method]) => method === "Browser.setWindowBounds").map(([, p]) => [p.windowId, p.bounds.windowState]);
  assert.deepEqual(sets, [[1, "fullscreen"], [2, "normal"], [2, "fullscreen"]]);
});

test("showing the bar maximizes ordinary windows, and a window already right is not touched", async () => {
  const fake = fakeBrowser({ 1: "fullscreen", 2: "maximized", 3: "fullscreen" }, { a: 1, c: 2, app: 3 });
  await applyBrowserBar(fake.connection, [{ targetId: "a" }, { targetId: "c" }, { targetId: "app" }], new Set(["app"]), true);
  assert.deepEqual(fake.windows, { 1: "maximized", 2: "maximized", 3: "fullscreen" });
  assert.ok(!fake.calls.some(([method, p]) => method === "Browser.setWindowBounds" && p.windowId === 2));
});

test("a window shared with an App view keeps the App view's state", async () => {
  const fake = fakeBrowser({ 1: "fullscreen" }, { a: 1, app: 1 });
  assert.equal(await applyBrowserBar(fake.connection, [{ targetId: "a" }], new Set(["app"]), true), 0);
  assert.deepEqual(fake.windows, { 1: "fullscreen" });
});

test("a window that closes while the bar is applied is skipped, not an error", async () => {
  const fake = fakeBrowser({ 1: "normal" }, { a: 1, b: 2 });
  const send = fake.connection.send;
  fake.connection.send = async (method, params) => {
    if (method === "Browser.getWindowBounds" && params.windowId === 2) throw new Error("Browser window not found");
    return send(method, params);
  };
  assert.equal(await applyBrowserBar(fake.connection, [{ targetId: "a" }, { targetId: "b" }], new Set(), false), 2);
  assert.equal(fake.windows[1], "fullscreen");
});

test("a minimized window is set once it is restored", async () => {
  const fake = fakeBrowser({ 1: "minimized" }, { a: 1 });
  const applied = new Map();
  await applyBrowserBar(fake.connection, [{ targetId: "a" }], new Set(), false, applied);
  assert.equal(fake.windows[1], "minimized");
  assert.equal(applied.has(1), false);
  fake.windows[1] = "normal"; // Restored from the panel.
  await applyBrowserBar(fake.connection, [{ targetId: "a" }], new Set(), false, applied);
  assert.equal(fake.windows[1], "fullscreen");
});

test("a page's own fullscreen is kept on later reconciles; a bar change applies again", async () => {
  const fake = fakeBrowser({ 1: "normal" }, { a: 1 });
  const applied = new Map();
  await applyBrowserBar(fake.connection, [{ targetId: "a" }], new Set(), true, applied);
  assert.equal(fake.windows[1], "maximized");
  fake.windows[1] = "fullscreen"; // A video entered HTML fullscreen.
  await applyBrowserBar(fake.connection, [{ targetId: "a" }], new Set(), true, applied);
  assert.equal(fake.windows[1], "fullscreen", "the same bar state leaves the window alone");
  await applyBrowserBar(fake.connection, [{ targetId: "a" }], new Set(), false, applied);
  await applyBrowserBar(fake.connection, [{ targetId: "a" }], new Set(), true, applied);
  assert.equal(fake.windows[1], "maximized", "a changed bar state applies again");
  await applyBrowserBar(fake.connection, [], new Set(), true, applied);
  assert.equal(applied.size, 0, "closed windows are forgotten");
});

test("row 1449: transient window lookup failure preserves HTML fullscreen state and missing startup sessionId skips evaluate/detach", async () => {
  const fake = fakeBrowser({ 1: "normal" }, { a: 1 });
  const applied = new Map();
  await applyBrowserBar(fake.connection, [{ targetId: "a" }], new Set(), true, applied);
  assert.equal(fake.windows[1], "maximized");
  fake.windows[1] = "fullscreen"; // Page entered HTML fullscreen.

  // Transient Browser.getWindowForTarget failure must not wipe applied state and force the window out of fullscreen on the next reconcile.
  const origSend = fake.connection.send;
  let failOnce = true;
  fake.connection.send = async (method, params) => {
    if (method === "Browser.getWindowForTarget" && failOnce) {
      failOnce = false;
      throw new Error("transient CDP error");
    }
    return origSend(method, params);
  };
  await applyBrowserBar(fake.connection, [{ targetId: "a" }], new Set(), true, applied);
  await applyBrowserBar(fake.connection, [{ targetId: "a" }], new Set(), true, applied);
  assert.equal(fake.windows[1], "fullscreen", "transient lookup error must not evict applied state and break page fullscreen");

  // Missing sessionId from Target.attachToTarget on startup about:blank must not run Runtime.evaluate or Target.detachFromTarget.
  const startupCalls = [];
  const startupConn = {
    async send(method, params, sessionId) {
      startupCalls.push({ method, params, sessionId });
      if (method === "Target.attachToTarget") return {};
      if (method === "Browser.getWindowForTarget") return { windowId: 1 };
      if (method === "Browser.getWindowBounds") return { bounds: { windowState: "fullscreen" } };
      return {};
    },
  };
  await applyBrowserBar(startupConn, [{ targetId: "blank", url: "about:blank" }], new Set(), false);
  assert.equal(startupCalls.some((c) => c.method === "Runtime.evaluate"), false);
  assert.equal(startupCalls.some((c) => c.method === "Target.detachFromTarget"), false);
});
