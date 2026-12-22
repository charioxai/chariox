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

test("navigateBrowserHistory aborts promptly inside the polling loop when signal is cancelled", async () => {
  const controller = new AbortController();
  let polls = 0;
  const connection = {
    async send(method) {
      if (method === "Page.getFrameTree") {
        polls += 1;
        return { frameTree: { frame: { loaderId: "doc-1", url: "https://example.com/slow" } } };
      }
      if (method === "Page.reload") return {};
      throw new Error(`unexpected ${method}`);
    },
  };

  await assert.rejects(
    () =>
      navigateBrowserHistory({
        connection,
        sessionId: "sess-1",
        targetId: "target-1",
        documentId: "doc-1",
        action: "reload",
        signal: controller.signal,
        timeoutMs: 5_000,
        sleep: async () => { controller.abort(); },
      }),
    (error) => error?.code === "browser_action_cancelled",
  );
  assert.equal(polls, 2, "initial check + single poll before abort");
});
