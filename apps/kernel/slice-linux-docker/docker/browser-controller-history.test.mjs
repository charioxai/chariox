// Row 1449: verify navigateBrowserHistory honors AbortSignal during its poll loop and inter-poll waits.
import test from "node:test";
import assert from "node:assert/strict";
import { navigateBrowserHistory } from "./browser-controller-history.mjs";

test("Row 1449: cancelling signal during navigateBrowserHistory poll loop aborts immediately instead of polling until timeout", async () => {
  const controller = new AbortController();
  let frameTreeCalls = 0;
  let nowMs = 0;
  const connection = {
    async send(method) {
      if (method === "Page.getFrameTree") {
        frameTreeCalls++;
        if (frameTreeCalls === 2) controller.abort();
        return { frameTree: { frame: { loaderId: "doc-1", url: "https://example.test/a" } } };
      }
      return {};
    },
  };

  await assert.rejects(
    () => navigateBrowserHistory({
      connection,
      sessionId: "s1",
      targetId: "t1",
      documentId: "doc-1",
      action: "reload",
      signal: controller.signal,
      timeoutMs: 5_000,
      now: () => nowMs,
      sleep: async (ms) => { nowMs += ms; },
    }),
    { code: "browser_action_cancelled" },
  );
  assert.equal(frameTreeCalls, 2, "must stop polling CDP immediately once aborted");
});

test("Row 1449: cancelling signal during default inter-poll sleep wakes immediately without waiting for timer", async () => {
  const controller = new AbortController();
  let frameTreeCalls = 0;
  const connection = {
    async send(method) {
      if (method === "Page.getFrameTree") {
        frameTreeCalls++;
        if (frameTreeCalls === 2) setTimeout(() => controller.abort(), 5);
        return { frameTree: { frame: { loaderId: "doc-1", url: "https://example.test/a" } } };
      }
      return {};
    },
  };

  const startedAt = performance.now();
  await assert.rejects(
    () => navigateBrowserHistory({
      connection,
      sessionId: "s1",
      targetId: "t1",
      documentId: "doc-1",
      action: "reload",
      signal: controller.signal,
      timeoutMs: 5_000,
    }),
    { code: "browser_action_cancelled" },
  );
  assert.ok(performance.now() - startedAt < 250, "abort must wake poll wait well before 5s timeout");
});

test("Row 1449: cancelling signal during assertCurrentDocument skips Page.getNavigationHistory", async () => {
  const controller = new AbortController();
  const methods = [];
  const connection = {
    async send(method) {
      methods.push(method);
      if (method === "Page.getFrameTree") {
        controller.abort();
        return { frameTree: { frame: { loaderId: "doc-1", url: "https://example.test/a" } } };
      }
      return { currentIndex: 1, entries: [{ id: 1, url: "https://example.test/prev" }, { id: 2, url: "https://example.test/a" }] };
    },
  };

  await assert.rejects(
    () => navigateBrowserHistory({
      connection,
      sessionId: "s1",
      targetId: "t1",
      documentId: "doc-1",
      action: "back",
      signal: controller.signal,
    }),
    { code: "browser_action_cancelled" },
  );
  assert.deepEqual(methods, ["Page.getFrameTree"]);
});

test("Row 1449: navigateBrowserHistory reload and same-document back succeed cleanly", async () => {
  // Reload producing a new loaderId.
  {
    let polls = 0;
    const connection = {
      async send(method) {
        if (method === "Page.getFrameTree") {
          polls++;
          return { frameTree: { frame: { loaderId: polls >= 3 ? "doc-2" : "doc-1", url: "https://example.test/a" } } };
        }
        return {};
      },
    };
    const res = await navigateBrowserHistory({
      connection,
      sessionId: "s1",
      targetId: "t1",
      documentId: "doc-1",
      action: "reload",
      signal: new AbortController().signal,
      sleep: async () => {},
    });
    assert.deepEqual(res, { target_id: "t1", document_id: "doc-2", action: "reload", url: "https://example.test/a" });
  }

  // Same-document back reaching expected history entry.
  {
    let navigated = false;
    const connection = {
      async send(method) {
        if (method === "Page.getFrameTree") {
          return { frameTree: { frame: { loaderId: "doc-1", url: navigated ? "https://example.test/a#1" : "https://example.test/a#2" } } };
        }
        if (method === "Page.getNavigationHistory") {
          return {
            currentIndex: navigated ? 0 : 1,
            entries: [
              { id: 10, url: "https://example.test/a#1" },
              { id: 11, url: "https://example.test/a#2" },
            ],
          };
        }
        if (method === "Page.navigateToHistoryEntry") {
          navigated = true;
          return {};
        }
        return {};
      },
    };
    const res = await navigateBrowserHistory({
      connection,
      sessionId: "s1",
      targetId: "t1",
      documentId: "doc-1",
      action: "back",
      signal: new AbortController().signal,
      sleep: async () => {},
    });
    assert.deepEqual(res, { target_id: "t1", document_id: "doc-1", action: "back", url: "https://example.test/a#1" });
  }
});
