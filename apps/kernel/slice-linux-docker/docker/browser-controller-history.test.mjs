import assert from "node:assert/strict";
import test from "node:test";

import { navigateBrowserHistory } from "./browser-controller-history.mjs";

test("same-document back/forward matches CDP urlFragment against history entry URL and returns full URL", async () => {
  const entries = [
    { id: 1, url: "https://example.com/docs" },
    { id: 2, url: "https://example.com/docs#intro" },
    { id: 3, url: "https://example.com/docs#api" },
  ];
  let currentIndex = 2;
  let frame = { loaderId: "doc-1", url: "https://example.com/docs", urlFragment: "#api" };

  const connection = {
    async send(method, params) {
      if (method === "Page.getFrameTree") return { frameTree: { frame } };
      if (method === "Page.getNavigationHistory") return { currentIndex, entries };
      if (method === "Page.navigateToHistoryEntry") {
        currentIndex = entries.findIndex((entry) => entry.id === params.entryId);
        const hashIndex = entries[currentIndex].url.indexOf("#");
        frame = hashIndex >= 0
          ? {
              loaderId: "doc-1",
              url: entries[currentIndex].url.slice(0, hashIndex),
              urlFragment: entries[currentIndex].url.slice(hashIndex),
            }
          : { loaderId: "doc-1", url: entries[currentIndex].url };
        return {};
      }
      throw new Error(`unexpected ${method}`);
    },
  };

  let clock = 0;
  const backToIntro = await navigateBrowserHistory({
    connection,
    sessionId: "sess-1",
    targetId: "target-1",
    documentId: "doc-1",
    action: "back",
    timeoutMs: 200,
    now: () => clock,
    sleep: async (ms) => { clock += ms; },
  });
  assert.deepEqual(backToIntro, {
    target_id: "target-1",
    document_id: "doc-1",
    action: "back",
    url: "https://example.com/docs#intro",
  });
  assert.equal(clock, 0, "should resolve on the first poll without timing out");

  const forwardToApi = await navigateBrowserHistory({
    connection,
    sessionId: "sess-1",
    targetId: "target-1",
    documentId: "doc-1",
    action: "forward",
    timeoutMs: 200,
    now: () => clock,
    sleep: async (ms) => { clock += ms; },
  });
  assert.deepEqual(forwardToApi, {
    target_id: "target-1",
    document_id: "doc-1",
    action: "forward",
    url: "https://example.com/docs#api",
  });
});

test("cross-document back navigation preserves urlFragment on returned URL", async () => {
  let loaderId = "doc-2";
  let frame = { loaderId, url: "https://example.com/other" };
  const connection = {
    async send(method) {
      if (method === "Page.getFrameTree") return { frameTree: { frame } };
      if (method === "Page.getNavigationHistory") {
        return {
          currentIndex: 1,
          entries: [
            { id: 1, url: "https://example.com/wiki#history" },
            { id: 2, url: "https://example.com/other" },
          ],
        };
      }
      if (method === "Page.navigateToHistoryEntry") {
        loaderId = "doc-3";
        frame = { loaderId, url: "https://example.com/wiki", urlFragment: "#history" };
        return {};
      }
      throw new Error(`unexpected ${method}`);
    },
  };

  const result = await navigateBrowserHistory({
    connection,
    sessionId: "sess-1",
    targetId: "target-1",
    documentId: "doc-2",
    action: "back",
    timeoutMs: 200,
  });
  assert.deepEqual(result, {
    target_id: "target-1",
    document_id: "doc-3",
    action: "back",
    url: "https://example.com/wiki#history",
  });
});

test("cancellation while the dispatched reload is still loading keeps its physical result", async () => {
  const controller = new AbortController();
  let loaderId = "doc-1";
  let reloads = 0;
  const connection = {
    async send(method) {
      if (method === "Page.getFrameTree") {
        return { frameTree: { frame: { loaderId, url: "https://example.com/slow" } } };
      }
      if (method === "Page.reload") {
        reloads += 1;
        return {};
      }
      throw new Error(`unexpected ${method}`);
    },
  };

  const result = await navigateBrowserHistory({
    connection,
    sessionId: "sess-1",
    targetId: "target-1",
    documentId: "doc-1",
    action: "reload",
    signal: controller.signal,
    timeoutMs: 5_000,
    sleep: async () => {
      if (controller.signal.aborted) loaderId = "doc-2";
      controller.abort();
    },
  });
  assert.deepEqual(result, {
    target_id: "target-1",
    document_id: "doc-2",
    action: "reload",
    url: "https://example.com/slow",
  });
  assert.equal(reloads, 1);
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
