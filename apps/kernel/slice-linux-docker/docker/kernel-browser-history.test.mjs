// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 664: focused unit tests for TabHistoryRegistry trimming, restoration, redaction, and edge cases.
import test from "node:test";
import assert from "node:assert/strict";
import vm from "node:vm";
import {
  HISTORY_ENTRY_LIMIT,
  TabHistoryRegistry,
  sanitizedHistoryUrl,
  FORM_DRAFT_FIELD_LIMIT,
  FORM_DRAFT_VALUE_LIMIT,
  FORM_DRAFT_TOTAL_BYTES,
  TabFormDraftRegistry,
  TabScrollPositionRegistry,
  sanitizeScrollPosition,
  buildScrollRestoreDocumentScript,
  buildRestoreScrollPositionExpression,
  CANCEL_SCROLL_RESTORE_EXPRESSION,
  isTransientDraftPageUrl,
  normalizeDraftUrl,
  isSensitiveFieldMeta,
} from "./kernel-browser-history.mjs";
import { BrowserHeaderState } from "./kernel-browser-header.mjs";

test("sanitizedHistoryUrl admits only clean HTTP(S) URLs without credentials, blocked schemes, or protected values", () => {
  assert.equal(sanitizedHistoryUrl("https://example.com/path?a=1"), "https://example.com/path?a=1");
  assert.equal(sanitizedHistoryUrl("http://127.0.0.1:8080/a#b"), "http://127.0.0.1:8080/a#b");
  assert.equal(sanitizedHistoryUrl("about:blank"), null);
  assert.equal(sanitizedHistoryUrl("chrome://settings/"), null);
  assert.equal(sanitizedHistoryUrl("file:///etc/passwd"), null);
  assert.equal(sanitizedHistoryUrl("javascript:alert(1)"), null);
  assert.equal(sanitizedHistoryUrl("https://user:pass@example.com/"), null);
  assert.equal(sanitizedHistoryUrl("https://api.qrserver.com/?data=secret-value-123", ["secret-value-123"]), null);
  assert.equal(sanitizedHistoryUrl("https://api.qrserver.com/?data=public-qr", ["secret-value-123"]), "https://api.qrserver.com/?data=public-qr");
});

test("trimInitialBlank suppresses synthetic about:blank before commit and resets Chrome history once target commits", () => {
  const registry = new TabHistoryRegistry();
  const sent = [];
  const connection = { send: async (method, params, sessionId) => { sent.push({ method, params, sessionId }); return {}; } };

  registry.noteTabCreated("tab-1", "https://example.com/a");
  // Before target URL commits, about:blank is still currentIndex 0.
  const pending = registry.observe("tab-1", {
    currentIndex: 0,
    entries: [{ id: 1, url: "about:blank" }],
  }, { connection, sessionId: "s1" });
  assert.equal(pending.can_go_back, false);
  assert.equal(pending.can_go_forward, false);
  assert.equal(sent.length, 0, "must not reset history before target commits");
  // Serializing while initial navigation is still in flight preserves the pending target URL.
  assert.deepEqual(registry.serialize("tab-1", "about:blank", []), {
    url: "https://example.com/a", back: [], forward: [],
  });

  // Once target URL commits, entry 1 (about:blank) is trimmed and Page.resetNavigationHistory is issued once.
  const committed = registry.observe("tab-1", {
    currentIndex: 1,
    entries: [{ id: 1, url: "about:blank" }, { id: 2, url: "https://example.com/a" }],
  }, { connection, sessionId: "s1" });
  assert.equal(committed.can_go_back, false);
  assert.equal(committed.can_go_forward, false);
  assert.deepEqual(sent, [{ method: "Page.resetNavigationHistory", params: {}, sessionId: "s1" }]);

  // Observing again before reset finishes does not spam Page.resetNavigationHistory.
  registry.observe("tab-1", {
    currentIndex: 1,
    entries: [{ id: 1, url: "about:blank" }, { id: 2, url: "https://example.com/a" }],
  }, { connection, sessionId: "s1" });
  assert.equal(sent.length, 1);
});

test("trimInitialBlank never calls Page.resetNavigationHistory when real live entries already exist, yet still hides about:blank", async () => {
  const registry = new TabHistoryRegistry();
  const sent = [];
  const connection = {
    send: async (method, params) => {
      sent.push({ method, params });
      if (method === "Page.getNavigationHistory") {
        return {
          currentIndex: 1,
          entries: [
            { id: 1, url: "about:blank" },
            { id: 2, url: "https://example.com/a" },
            { id: 3, url: "https://example.com/b" },
          ],
        };
      }
      return {};
    },
  };

  registry.noteTabCreated("tab-1", "https://example.com/a");
  // User already navigated from A -> B before the first observation ran!
  const observed = registry.observe("tab-1", {
    currentIndex: 2,
    entries: [
      { id: 1, url: "about:blank" },
      { id: 2, url: "https://example.com/a" },
      { id: 3, url: "https://example.com/b" },
    ],
  }, { connection, sessionId: "s1" });
  assert.equal(observed.can_go_back, true);
  assert.equal(observed.can_go_forward, false);
  assert.equal(sent.some(item => item.method === "Page.resetNavigationHistory"), false, "must not wipe real live entry A");

  // Once back on A (index 1), can_go_back is false (about:blank at index 0 is excluded) and BrowserBack is a no-op.
  const atA = registry.observe("tab-1", {
    currentIndex: 1,
    entries: [
      { id: 1, url: "about:blank" },
      { id: 2, url: "https://example.com/a" },
      { id: 3, url: "https://example.com/b" },
    ],
  }, { connection, sessionId: "s1" });
  assert.equal(atA.can_go_back, false);
  assert.equal(atA.can_go_forward, true);

  const dispatched = [];
  await registry.navigateHistory("tab-1", "back", {
    connection,
    sessionId: "s1",
    sendInput: async (method, params) => { dispatched.push({ method, params }); },
  });
  assert.deepEqual(dispatched, [], "BrowserBack must never navigate into synthetic about:blank");
});

test("restored back/forward stack handles rapid steps, rollback on navigation failure, and same-URL entries", async () => {
  const registry = new TabHistoryRegistry();
  registry.restoreTab("tab-1", {
    history_back: ["https://example.com/a", "https://example.com/b"],
    history_forward: ["https://example.com/d"],
  });
  registry.noteTabCreated("tab-1", "https://example.com/c");

  let rawHistory = {
    currentIndex: 1,
    entries: [{ id: 1, url: "about:blank" }, { id: 2, url: "https://example.com/c" }],
  };
  const connection = { send: async method => method === "Page.getNavigationHistory" ? rawHistory : {} };

  const initial = registry.observe("tab-1", rawHistory, { connection, sessionId: "s1" });
  assert.equal(initial.can_go_back, true);
  assert.equal(initial.can_go_forward, true);

  // If sendInput rejects BEFORE prepare (e.g. stale document fence), restored stacks stay untouched.
  await assert.rejects(
    registry.navigateHistory("tab-1", "back", {
      connection,
      sessionId: "s1",
      sendInput: async () => { throw new Error("stale_document_reference"); },
    }),
    /stale_document_reference/,
  );
  assert.deepEqual(registry.serialize("tab-1", "https://example.com/c"), {
    url: "https://example.com/c",
    back: ["https://example.com/a", "https://example.com/b"],
    forward: ["https://example.com/d"],
  });

  // If sendInput rejects AFTER prepare, stacks roll back cleanly.
  await assert.rejects(
    registry.navigateHistory("tab-1", "back", {
      connection,
      sessionId: "s1",
      sendInput: async (_method, _params, prepare) => {
        prepare();
        throw new Error("cdp_failed");
      },
    }),
    /cdp_failed/,
  );
  assert.deepEqual(registry.serialize("tab-1", "https://example.com/c"), {
    url: "https://example.com/c",
    back: ["https://example.com/a", "https://example.com/b"],
    forward: ["https://example.com/d"],
  });

  // Rapid back-to-back steps (even before observe() runs between them).
  const navigatedUrls = [];
  await registry.navigateHistory("tab-1", "back", {
    connection,
    sessionId: "s1",
    sendInput: async (method, params, prepare) => {
      assert.equal(method, "Page.navigate");
      prepare();
      navigatedUrls.push(params.url);
      rawHistory = {
        currentIndex: 2,
        entries: [...rawHistory.entries, { id: 3, url: params.url }],
      };
    },
  });
  await registry.navigateHistory("tab-1", "back", {
    connection,
    sessionId: "s1",
    sendInput: async (method, params, prepare) => {
      assert.equal(method, "Page.navigate");
      prepare();
      navigatedUrls.push(params.url);
      rawHistory = {
        currentIndex: 3,
        entries: [...rawHistory.entries, { id: 4, url: params.url }],
      };
    },
  });
  assert.deepEqual(navigatedUrls, ["https://example.com/b", "https://example.com/a"]);
  const afterBack2 = registry.observe("tab-1", rawHistory, { connection, sessionId: "s1" });
  assert.equal(afterBack2.can_go_back, false);
  assert.equal(afterBack2.can_go_forward, true);
  assert.deepEqual(registry.serialize("tab-1", "https://example.com/a"), {
    url: "https://example.com/a",
    back: [],
    forward: ["https://example.com/b", "https://example.com/c", "https://example.com/d"],
  });
});

test("deferred Web Bot Auth tab blocks history traversal until resumed and preserves saved history", async () => {
  const registry = new TabHistoryRegistry();
  registry.restoreTab("wba-1", {
    history_back: ["https://example.com/prev"],
    history_forward: ["https://example.com/next"],
  });
  registry.noteTabCreated("wba-1", "about:blank");

  const observed = registry.observe("wba-1", {
    currentIndex: 0,
    entries: [{ id: 1, url: "about:blank" }],
  }, { deferred: true });
  assert.equal(observed.can_go_back, false);
  assert.equal(observed.can_go_forward, false);

  const dispatched = [];
  await registry.navigateHistory("wba-1", "back", {
    connection: { send: async () => { throw new Error("must not query CDP while deferred"); } },
    sessionId: "s1",
    sendInput: async (...args) => dispatched.push(args),
    deferred: true,
  });
  assert.deepEqual(dispatched, []);
  assert.deepEqual(registry.serialize("wba-1", "https://example.com/cur"), {
    url: "https://example.com/cur",
    back: ["https://example.com/prev"],
    forward: ["https://example.com/next"],
  });
});

test("history persistence stays bounded to HISTORY_ENTRY_LIMIT and omits protected/invalid URLs", () => {
  const registry = new TabHistoryRegistry();
  const manyBack = Array.from({ length: 80 }, (_, index) => `https://example.com/b/${index}`);
  const manyForward = Array.from({ length: 40 }, (_, index) => `https://example.com/f/${index}`);
  manyBack.splice(75, 0, "https://example.com/leak?token=vault-secret-999", "chrome://settings/");
  registry.restoreTab("tab-cap", { history_back: manyBack, history_forward: manyForward });

  const serialized = registry.serialize("tab-cap", "https://example.com/current", ["vault-secret-999"]);
  assert.ok(serialized.back.length + serialized.forward.length <= HISTORY_ENTRY_LIMIT);
  assert.equal(serialized.back.some(url => url.includes("vault-secret-999") || url.startsWith("chrome:")), false);
  assert.equal(serialized.back.at(-1), "https://example.com/b/79");
  assert.equal(serialized.forward[0], "https://example.com/f/0");
});

test("serialize() during an in-flight pendingStep with a non-blank current URL persists the pending target without duplicating the previous page", async () => {
  const registry = new TabHistoryRegistry();
  registry.restoreTab("tab-1", {
    history_back: ["https://example.com/a", "https://example.com/b"],
    history_forward: ["https://example.com/d"],
  });
  registry.noteTabCreated("tab-1", "https://example.com/c");

  const rawHistory = {
    currentIndex: 1,
    entries: [{ id: 1, url: "about:blank" }, { id: 2, url: "https://example.com/c" }],
  };
  const connection = { send: async method => method === "Page.getNavigationHistory" ? rawHistory : {} };
  registry.observe("tab-1", rawHistory, { connection, sessionId: "s1" });

  // Dispatch Back into restored B, but B has not committed yet so tab.url is still C (non-blank).
  await registry.navigateHistory("tab-1", "back", {
    connection,
    sessionId: "s1",
    sendInput: async (method, params, prepare) => {
      assert.equal(method, "Page.navigate");
      assert.equal(params.url, "https://example.com/b");
      prepare();
      return { frameId: "frame-1", loaderId: "loader-b" };
    },
  });

  // Serializing while pendingStep is in flight must persist B (not duplicate C).
  assert.deepEqual(registry.serialize("tab-1", "https://example.com/c", []), {
    url: "https://example.com/b",
    back: ["https://example.com/a"],
    forward: ["https://example.com/c", "https://example.com/d"],
  });
  // Protected pending target still scrubs to about:blank (MD-5) rather than duplicating C.
  assert.deepEqual(registry.serialize("tab-1", "https://example.com/c", ["example.com/b"]), {
    url: "about:blank",
    back: ["https://example.com/a"],
    forward: ["https://example.com/c", "https://example.com/d"],
  });

  // Keep the about:blank guard for trimInitialBlank when no pendingStep is active.
  registry.noteTabCreated("tab-2", "https://example.com/initial");
  assert.deepEqual(registry.serialize("tab-2", "https://example.com/already-navigated", []), {
    url: "https://example.com/already-navigated",
    back: [],
    forward: [],
  });
});

test("sameUrl restored-history step preserves live tracking and forward stack for both currentRaw.id === priorMaxEntryId and currentRaw.id < priorMaxEntryId", async () => {
  // Case 1: currentRaw.id === priorMaxEntryId (e.g. A restored with back=[A], forward=[D]).
  {
    const registry = new TabHistoryRegistry();
    const sent = [];
    registry.restoreTab("tab-eq", {
      history_back: ["https://example.com/a"],
      history_forward: ["https://example.com/d"],
    });
    registry.noteTabCreated("tab-eq", "https://example.com/a");

    let rawHistory = {
      currentIndex: 1,
      entries: [{ id: 1, url: "about:blank" }, { id: 2, url: "https://example.com/a" }],
    };
    const connection = {
      send: async (method, params) => {
        sent.push({ method, params });
        if (method === "Page.getNavigationHistory") return rawHistory;
        return {};
      },
    };
    registry.observe("tab-eq", rawHistory, { connection, sessionId: "s1" });
    sent.length = 0;

    // Step back into same-URL restored A; Chromium reuses entry id: 2.
    await registry.navigateHistory("tab-eq", "back", {
      connection,
      sessionId: "s1",
      sendInput: async (method, params, prepare) => {
        assert.equal(method, "Page.navigate");
        assert.equal(params.url, "https://example.com/a");
        prepare();
        return { frameId: "frame-1" };
      },
    });
    const afterSameBack = registry.observe("tab-eq", rawHistory, { connection, sessionId: "s1" });
    assert.equal(afterSameBack.can_go_back, false);
    assert.equal(afterSameBack.can_go_forward, true);
    assert.deepEqual(registry.serialize("tab-eq", "https://example.com/a"), {
      url: "https://example.com/a",
      back: [],
      forward: ["https://example.com/a", "https://example.com/d"],
    });
    assert.equal(sent.filter(item => item.method === "Page.resetNavigationHistory").length, 1);

    // Subsequent live navigation A -> E keeps A as a live back entry and clears restored forward.
    rawHistory = {
      currentIndex: 1,
      entries: [{ id: 2, url: "https://example.com/a" }, { id: 3, url: "https://example.com/e" }],
    };
    const afterNewNav = registry.observe("tab-eq", rawHistory, { connection, sessionId: "s1" });
    assert.equal(afterNewNav.can_go_back, true);
    assert.equal(afterNewNav.can_go_forward, false);
    assert.deepEqual(registry.serialize("tab-eq", "https://example.com/e"), {
      url: "https://example.com/e",
      back: ["https://example.com/a"],
      forward: [],
    });
  }

  // Case 2: currentRaw.id < priorMaxEntryId (entries: [{id:2, A}, {id:3, B}], currentIndex: 0, Back into restored [A]).
  {
    const registry = new TabHistoryRegistry();
    const sent = [];
    registry.restoreTab("tab-lt", {
      history_back: ["https://example.com/a"],
      history_forward: [],
    });
    registry.noteTabCreated("tab-lt", "https://example.com/a");

    let rawHistory = {
      currentIndex: 0,
      entries: [{ id: 2, url: "https://example.com/a" }, { id: 3, url: "https://example.com/b" }],
    };
    const connection = {
      send: async (method, params) => {
        sent.push({ method, params });
        if (method === "Page.getNavigationHistory") return rawHistory;
        return {};
      },
    };
    const before = registry.observe("tab-lt", rawHistory, { connection, sessionId: "s1" });
    assert.equal(before.can_go_back, true);
    assert.equal(before.can_go_forward, true);
    sent.length = 0;

    // Back into restored A while stale live forward entry id: 3 (B) is still in rawHistory.
    await registry.navigateHistory("tab-lt", "back", {
      connection,
      sessionId: "s1",
      sendInput: async (method, params, prepare) => {
        assert.equal(method, "Page.navigate");
        assert.equal(params.url, "https://example.com/a");
        prepare();
        return { frameId: "frame-1" };
      },
    });
    const afterSameBack = registry.observe("tab-lt", rawHistory, { connection, sessionId: "s1" });
    assert.equal(afterSameBack.can_go_back, false);
    assert.equal(afterSameBack.can_go_forward, true);
    assert.ok(registry.tabs.get("tab-lt").live, "entry.live must not remain wedged at null");
    assert.deepEqual(registry.tabs.get("tab-lt").live.entries, [{ id: 2, url: "https://example.com/a" }]);
    assert.deepEqual(registry.serialize("tab-lt", "https://example.com/a"), {
      url: "https://example.com/a",
      back: [],
      forward: ["https://example.com/a", "https://example.com/b"],
    });
    assert.equal(sent.filter(item => item.method === "Page.resetNavigationHistory").length, 1);

    // Pressing Forward before Chrome processes resetNavigationHistory must step into restored A (NOT jump to stale live id:3 B).
    const forwarded = [];
    await registry.navigateHistory("tab-lt", "forward", {
      connection,
      sessionId: "s1",
      sendInput: async (method, params, prepare) => {
        prepare?.();
        forwarded.push({ method, params });
        return { frameId: "frame-1" };
      },
    });
    assert.deepEqual(forwarded, [{ method: "Page.navigate", params: { url: "https://example.com/a" } }]);
    const afterForward1 = registry.observe("tab-lt", rawHistory, { connection, sessionId: "s1" });
    assert.equal(afterForward1.can_go_back, true);
    assert.equal(afterForward1.can_go_forward, true);
    assert.deepEqual(registry.serialize("tab-lt", "https://example.com/a"), {
      url: "https://example.com/a",
      back: ["https://example.com/a"],
      forward: ["https://example.com/b"],
    });

    // Navigating to a brand-new URL C (id: 4) keeps isolated entry A (id: 2) as live back and truncates restored forward.
    rawHistory = {
      currentIndex: 1,
      entries: [{ id: 2, url: "https://example.com/a" }, { id: 4, url: "https://example.com/c" }],
    };
    const afterNewNav = registry.observe("tab-lt", rawHistory, { connection, sessionId: "s1" });
    assert.equal(afterNewNav.can_go_back, true);
    assert.equal(afterNewNav.can_go_forward, false);
    assert.deepEqual(registry.serialize("tab-lt", "https://example.com/c"), {
      url: "https://example.com/c",
      back: ["https://example.com/a", "https://example.com/a"],
      forward: [],
    });
  }
});

test("navigateHistory rolls back uncommitted errors and downloads, but keeps shifted stacks when Chrome commits an error page", async () => {
  const registry = new TabHistoryRegistry();
  registry.restoreTab("tab-1", {
    history_back: ["https://example.com/a", "https://example.com/b"],
    history_forward: ["https://example.com/d"],
  });
  registry.noteTabCreated("tab-1", "https://example.com/c");

  let rawHistory = {
    currentIndex: 1,
    entries: [{ id: 1, url: "about:blank" }, { id: 2, url: "https://example.com/c" }],
  };
  let frameTree = { frame: { loaderId: "loader-c" } };
  const connection = {
    send: async method => {
      if (method === "Page.getNavigationHistory") return rawHistory;
      if (method === "Page.getFrameTree") return { frameTree };
      return {};
    },
  };
  registry.observe("tab-1", rawHistory, { connection, sessionId: "s1" });

  // Case 1: beforeunload cancellation returns errorText: "net::ERR_ABORTED" without committing.
  await registry.navigateHistory("tab-1", "back", {
    connection,
    sessionId: "s1",
    sendInput: async (_method, _params, prepare) => {
      prepare();
      return { frameId: "frame-1", errorText: "net::ERR_ABORTED" };
    },
  });
  assert.equal(registry.tabs.get("tab-1").pendingStep, null, "pendingStep must be cleared on ERR_ABORTED rollback");
  assert.deepEqual(registry.serialize("tab-1", "https://example.com/c"), {
    url: "https://example.com/c",
    back: ["https://example.com/a", "https://example.com/b"],
    forward: ["https://example.com/d"],
  });

  // Case 2: download URL returns errorText + isDownload.
  await registry.navigateHistory("tab-1", "forward", {
    connection,
    sessionId: "s1",
    sendInput: async (_method, _params, prepare) => {
      prepare();
      return { frameId: "frame-1", errorText: "net::ERR_ABORTED", isDownload: true };
    },
  });
  assert.equal(registry.tabs.get("tab-1").pendingStep, null);
  assert.deepEqual(registry.serialize("tab-1", "https://example.com/c"), {
    url: "https://example.com/c",
    back: ["https://example.com/a", "https://example.com/b"],
    forward: ["https://example.com/d"],
  });

  // Case 3: non-aborted errorText that did NOT commit (neither a new history entry nor a matching error frame) still rolls back.
  await registry.navigateHistory("tab-1", "back", {
    connection,
    sessionId: "s1",
    sendInput: async (_method, _params, prepare) => {
      prepare();
      return { frameId: "frame-1", loaderId: "loader-uncommitted", errorText: "net::ERR_BLOCKED_BY_CLIENT" };
    },
  });
  assert.equal(registry.tabs.get("tab-1").pendingStep, null);
  assert.deepEqual(registry.serialize("tab-1", "https://example.com/c"), {
    url: "https://example.com/c",
    back: ["https://example.com/a", "https://example.com/b"],
    forward: ["https://example.com/d"],
  });

  // Case 4: failed load (net::ERR_CONNECTION_REFUSED) where Chrome commits an error page as a new history entry (id: 3).
  await registry.navigateHistory("tab-1", "back", {
    connection,
    sessionId: "s1",
    sendInput: async (_method, params, prepare) => {
      assert.equal(params.url, "https://example.com/b");
      prepare();
      rawHistory = {
        currentIndex: 2,
        entries: [
          { id: 1, url: "about:blank" },
          { id: 2, url: "https://example.com/c" },
          { id: 3, url: "https://example.com/b" },
        ],
      };
      frameTree = { frame: { loaderId: "loader-b-err", unreachableUrl: "https://example.com/b" } };
      return { frameId: "frame-1", loaderId: "loader-b-err", errorText: "net::ERR_CONNECTION_REFUSED" };
    },
  });
  const afterErrorCommit = registry.observe("tab-1", rawHistory, { connection, sessionId: "s1" });
  assert.equal(afterErrorCommit.can_go_back, true);
  assert.equal(afterErrorCommit.can_go_forward, true, "Forward must remain enabled into C after committed error page on B");
  assert.deepEqual(registry.serialize("tab-1", "https://example.com/b"), {
    url: "https://example.com/b",
    back: ["https://example.com/a"],
    forward: ["https://example.com/c", "https://example.com/d"],
  });

  // Case 5: same-URL error page commit in-place (id unchanged, frameTree reports matching loaderId + unreachableUrl).
  const sameRegistry = new TabHistoryRegistry();
  sameRegistry.restoreTab("tab-same", {
    history_back: ["https://example.com/c"],
    history_forward: [],
  });
  sameRegistry.noteTabCreated("tab-same", "https://example.com/c");
  const sameHistory = {
    currentIndex: 0,
    entries: [{ id: 2, url: "https://example.com/c" }],
  };
  let sameFrameTree = { frame: { loaderId: "loader-c1" } };
  const sameConn = {
    send: async method => {
      if (method === "Page.getNavigationHistory") return sameHistory;
      if (method === "Page.getFrameTree") return { frameTree: sameFrameTree };
      return {};
    },
  };
  sameRegistry.observe("tab-same", sameHistory, { connection: sameConn, sessionId: "s1" });
  await sameRegistry.navigateHistory("tab-same", "back", {
    connection: sameConn,
    sessionId: "s1",
    sendInput: async (_method, _params, prepare) => {
      prepare();
      sameFrameTree = { frame: { loaderId: "loader-c-err", unreachableUrl: "https://example.com/c" } };
      return { frameId: "frame-1", loaderId: "loader-c-err", errorText: "net::ERR_NAME_NOT_RESOLVED" };
    },
  });
  const afterSameError = sameRegistry.observe("tab-same", sameHistory, { connection: sameConn, sessionId: "s1" });
  assert.equal(afterSameError.can_go_back, false);
  assert.equal(afterSameError.can_go_forward, true);
  assert.deepEqual(sameRegistry.serialize("tab-same", "https://example.com/c"), {
    url: "https://example.com/c",
    back: [],
    forward: ["https://example.com/c"],
  });
});

test("BrowserHeaderState ignores late Page.getNavigationHistory replies from retired documents", async () => {
  const registry = new TabHistoryRegistry();
  let headerChanged = 0;
  let historyChanged = 0;
  const header = new BrowserHeaderState(() => { headerChanged++; }, {
    tabHistory: registry,
    onHistoryChanged: () => { historyChanged++; },
  });

  const staleReply = Promise.withResolvers();
  let calls = 0;
  const browser = {
    resolvePageTarget: async () => ({
      sessionId: "s1",
      connection: {
        send: async method => {
          if (method !== "Page.getNavigationHistory") return {};
          calls++;
          if (calls === 1) return staleReply.promise;
          return {
            currentIndex: 1,
            entries: [
              { id: 1, url: "https://example.com/a" },
              { id: 2, url: "https://example.com/b" },
            ],
          };
        },
      },
    }),
  };

  const doc1 = { tab_id: "tab-1", target_id: "t1", document_id: "doc-1", url: "https://example.com/a" };
  const doc2 = { tab_id: "tab-1", target_id: "t1", document_id: "doc-2", url: "https://example.com/b" };

  // Start history read on doc-1 (held open).
  header.update([doc1], "tab-1", browser);
  const staleHistoryPromise = header.history("tab-1");
  await new Promise(resolve => setImmediate(resolve));

  // Advance to doc-2 and let its history read finish first.
  header.update([doc2], "tab-1", browser);
  await header.history("tab-1");
  assert.equal(header.read(doc2).can_go_back, true);
  assert.deepEqual(registry.serialize("tab-1", "https://example.com/b"), {
    url: "https://example.com/b",
    back: ["https://example.com/a"],
    forward: [],
  });

  const historyChangedBeforeStale = historyChanged;
  const headerChangedBeforeStale = headerChanged;

  // Now deliver the late reply from retired doc-1.
  staleReply.resolve({
    currentIndex: 0,
    entries: [{ id: 1, url: "https://example.com/a" }],
  });
  await staleHistoryPromise;

  assert.equal(historyChanged, historyChangedBeforeStale, "retired document reply must not trigger onHistoryChanged");
  assert.equal(headerChanged, headerChangedBeforeStale, "retired document reply must not commit header state");
  assert.equal(header.read(doc2).can_go_back, true);
  assert.deepEqual(registry.serialize("tab-1", "https://example.com/b"), {
    url: "https://example.com/b",
    back: ["https://example.com/a"],
    forward: [],
  });
});

test("Row 1449: slow favicon download never blocks BrowserHeaderState history refresh after invalidate()", async () => {
  let headerChanged = 0;
  const header = new BrowserHeaderState(() => { headerChanged++; });
  let historyCalls = 0;
  let faviconCalls = 0;
  const faviconGate = Promise.withResolvers();
  const browser = {
    historyRevisionByTarget: new Map([["t1", 1]]),
    resolvePageTarget: async () => ({
      sessionId: "s1",
      connection: {
        send: async method => {
          if (method !== "Page.getNavigationHistory") return {};
          historyCalls++;
          if (historyCalls === 1) {
            return { currentIndex: 0, entries: [{ id: 1, url: "https://example.com/a" }] };
          }
          return {
            currentIndex: 1,
            entries: [
              { id: 1, url: "https://example.com/a" },
              { id: 2, url: "https://example.com/a#step2" },
            ],
          };
        },
      },
    }),
  };
  const groups = {
    favicon: async () => {
      faviconCalls++;
      return faviconGate.promise;
    },
  };
  const tab = { tab_id: "tab-1", target_id: "t1", document_id: "doc-1", url: "https://example.com/a" };

  // First update starts both history (fast) and favicon (hung).
  header.update([tab], "tab-1", browser, groups);
  await header.history("tab-1");
  assert.equal(historyCalls, 1);
  assert.equal(faviconCalls, 1);
  assert.equal(header.read(tab).can_go_back, false);

  // History changes on the same document (pushState / invalidate) while favicon is STILL pending!
  header.invalidate("tab-1");
  header.update([tab], "tab-1", browser, groups);
  await header.history("tab-1");
  assert.equal(historyCalls, 2, "history refresh must not be blocked by slow favicon");
  assert.equal(faviconCalls, 1, "in-flight favicon must not be duplicated by history refresh");
  assert.equal(header.read(tab).can_go_back, true, "updated back availability committed while favicon still pending");

  // Favicon finally resolves and commits without losing updated history state.
  faviconGate.resolve("iVBORw0KGgo=");
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));
  assert.equal(header.read(tab).favicon_png_base64, "iVBORw0KGgo=");
  assert.equal(header.read(tab).can_go_back, true);
  assert.ok(headerChanged >= 2);
});

test("Row 1449: transient history error after revision bump does not wipe committed hints", async () => {
  const header = new BrowserHeaderState(() => {});
  const rev = new Map([["t1", 1]]);
  const staleErr = Promise.withResolvers();
  let calls = 0;
  const browser = {
    historyRevisionByTarget: rev,
    resolvePageTarget: async () => ({
      sessionId: "s1",
      connection: {
        send: async method => {
          if (method !== "Page.getNavigationHistory") return {};
          calls++;
          if (calls === 1) {
            return {
              currentIndex: 1,
              entries: [
                { id: 1, url: "https://example.com/a" },
                { id: 2, url: "https://example.com/b" },
              ],
            };
          }
          return staleErr.promise;
        },
      },
    }),
  };
  const tab = { tab_id: "tab-1", target_id: "t1", document_id: "doc-1", url: "https://example.com/b" };
  header.update([tab], "tab-1", browser);
  await header.history("tab-1");
  assert.equal(header.read(tab).can_go_back, true);

  // Trigger a second read that fails AFTER historyRevisionByTarget bumped.
  header.invalidate("tab-1");
  header.update([tab], "tab-1", browser);
  const failing = header.history("tab-1");
  rev.set("t1", 2);
  staleErr.reject(new Error("transient mid-navigation error"));
  await failing;
  assert.equal(calls, 2, "second history check ran immediately after invalidate");
  assert.equal(header.read(tab).can_go_back, true, "stale revision rejection must not wipe committed can_go_back");
});

test("Row 1449: TabHistoryRegistry does not clobber explicit navigation on aborted back step and retries failed reset", async () => {
  const registry = new TabHistoryRegistry();
  registry.restoreTab("tab-race", {
    history_back: ["https://example.com/old"],
    history_forward: ["https://example.com/fwd"],
  });
  registry.noteTabCreated("tab-race", "https://example.com/current");
  const initialHistory = {
    currentIndex: 1,
    entries: [
      { id: 1, url: "about:blank" },
      { id: 2, url: "https://example.com/current" },
    ],
  };

  let resetCalls = 0;
  let failReset = true;
  const conn = {
    send: async method => {
      if (method === "Page.resetNavigationHistory") {
        resetCalls++;
        if (failReset) throw new Error("transient CDP error");
      }
      if (method === "Page.getNavigationHistory") return initialHistory;
      return {};
    },
  };

  registry.observe("tab-race", initialHistory, { connection: conn, sessionId: "s1" });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(resetCalls, 1);

  failReset = false;
  registry.observe("tab-race", initialHistory, { connection: conn, sessionId: "s1" });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(resetCalls, 2, "failed Page.resetNavigationHistory must be retried on next observe");

  await registry.navigateHistory("tab-race", "back", {
    connection: conn,
    sessionId: "s1",
    sendInput: async (_method, _params, prepare) => {
      prepare();
      // User starts an explicit navigation while the restored back step is still in flight,
      // causing Chromium to abort the back step with net::ERR_ABORTED.
      registry.noteExplicitNavigate("tab-race", { trimInitialBlank: true, targetUrl: "https://example.com/typed" });
      return { frameId: "frame-1", loaderId: "loader-aborted", errorText: "net::ERR_ABORTED" };
    },
  });

  assert.deepEqual(registry.serialize("tab-race", "about:blank"), {
    url: "https://example.com/typed",
    back: [],
    forward: [],
  });
});

const history = { currentIndex: 1, entries: [{ id: 1, url: "https://example.com/a" }, { id: 2, url: "https://example.com/b" }] };
const settled = () => new Promise(resolve => setImmediate(resolve));
/** A viewer that reads the state again only when it is told that something changed. */
function viewerOf(tab) {
  const revisions = new Map([[tab.target_id, 1]]);
  const reads = [];
  const browser = {
    historyRevisionByTarget: revisions,
    resolvePageTarget: async () => ({
      sessionId: "s1",
      connection: { send: () => { const read = Promise.withResolvers(); reads.push(read); return read.promise; } },
    }),
  };
  const header = new BrowserHeaderState(() => header.update([tab], tab.tab_id, browser));
  header.update([tab], tab.tab_id, browser);
  return { header, reads, revisions, update: () => header.update([tab], tab.tab_id, browser) };
}

for (const [what, settle] of [
  ["Chrome refuses while it puts the page in place", ({ reads }) => reads[0].reject(new Error("Page.getNavigationHistory: Not attached to an active page"))],
  ["a change retires the answer", ({ reads, revisions }) => { revisions.set("t1", 2); reads[0].resolve(history); }],
  ["a change retires the refusal", ({ reads, revisions }) => { revisions.set("t1", 2); reads[0].reject(new Error("page is navigating")); }],
]) {
  test(`Row 2003: the history is asked for again without another event when ${what}`, async t => {
    t.mock.timers.enable({ apis: ["setTimeout"] });
    const tab = { tab_id: "tab-1", target_id: "t1", document_id: "doc-1", url: "https://example.com/b" };
    const viewer = viewerOf(tab);
    await settled();
    settle(viewer);
    await settled();
    t.mock.timers.tick(50);
    await settled();
    assert.equal(viewer.reads.length, 2, "the history was asked for again");
    viewer.reads[1].resolve(history);
    await settled();
    assert.equal(viewer.header.read(tab).can_go_back, true);
    t.mock.timers.tick(60_000);
    await settled();
    assert.equal(viewer.reads.length, 2, "an accepted answer asks nothing more");
  });
}

test("Row 2003: a page that keeps refusing its history is asked ever less often, also after other events", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  // The header spaces its questions by this clock.
  let now = 0;
  t.mock.method(performance, "now", () => now);
  const tab = { tab_id: "tab-1", target_id: "t1", document_id: "doc-1", url: "https://example.com/b" };
  const viewer = viewerOf(tab);
  const refuseFor = async (ms, event = () => {}) => {
    const before = viewer.reads.length;
    for (const end = now + ms; now < end;) {
      await settled();
      viewer.reads.at(-1).reject(new Error("Not attached to an active page"));
      await settled();
      now += 50;
      t.mock.timers.tick(50);
      if (now % 1_000 === 0) event();
    }
    return viewer.reads.length - before;
  };
  const alone = await refuseFor(60_000);
  assert.ok(alone < 25, `${alone} reads in a minute`);
  await refuseFor(20_000, () => viewer.update());
  const afterwards = await refuseFor(60_000);
  assert.ok(afterwards <= 13, `${afterwards} reads in the minute after other events`);
});

test("Row 2520: normalizeDraftUrl strips hash and rejects non-HTTP(S), credentials, blocked, and protected URLs", () => {
  assert.equal(normalizeDraftUrl("https://example.com/compose?draft=1#top"), "https://example.com/compose?draft=1");
  assert.equal(normalizeDraftUrl("http://127.0.0.1:8080/form#s1"), "http://127.0.0.1:8080/form");
  assert.equal(normalizeDraftUrl("about:blank"), null);
  assert.equal(normalizeDraftUrl("file:///tmp/form.html"), null);
  assert.equal(normalizeDraftUrl("https://user:pass@example.com/form"), null);
  assert.equal(normalizeDraftUrl("https://example.com/?token=vault-secret-99", ["vault-secret-99"]), null);
});

test("Row 2520: isSensitiveFieldMeta allows normal text fields and rejects password, OTP, payment, and secret fields", () => {
  for (const ok of [
    { tag: "textarea", type: "", name: "body", id: "comment-body", autocomplete: "", ariaLabel: "Reply", placeholder: "Write your opinion" },
    { tag: "input", type: "text", name: "subject", id: "topic", autocomplete: "off", ariaLabel: "Subject", placeholder: "Shipping note" },
    { tag: "input", type: "email", name: "contact_email", id: "email", autocomplete: "email", ariaLabel: "", placeholder: "" },
    { tag: "input", type: "search", name: "q", id: "search", autocomplete: "", ariaLabel: "", placeholder: "Spin search" },
  ]) {
    assert.equal(isSensitiveFieldMeta(ok), false, `expected allowed: ${JSON.stringify(ok)}`);
  }
  for (const blocked of [
    { tag: "input", type: "password", name: "p", id: "p", autocomplete: "", ariaLabel: "", placeholder: "" },
    { tag: "input", type: "hidden", name: "x", id: "x", autocomplete: "", ariaLabel: "", placeholder: "" },
    { tag: "input", type: "checkbox", name: "c", id: "c", autocomplete: "", ariaLabel: "", placeholder: "" },
    { tag: "input", type: "text", name: "code", id: "code", autocomplete: "one-time-code", ariaLabel: "", placeholder: "" },
    { tag: "input", type: "text", name: "n", id: "n", autocomplete: "section-pay cc-number", ariaLabel: "", placeholder: "" },
    { tag: "input", type: "text", name: "cvv", id: "cvv", autocomplete: "", ariaLabel: "", placeholder: "" },
    { tag: "input", type: "text", name: "userPassword", id: "u", autocomplete: "", ariaLabel: "", placeholder: "" },
    { tag: "input", type: "text", name: "api_key", id: "k", autocomplete: "", ariaLabel: "", placeholder: "" },
    { tag: "input", type: "text", name: "x", id: "otpCode", autocomplete: "", ariaLabel: "", placeholder: "" },
    { tag: "input", type: "text", name: "x", id: "x", autocomplete: "", ariaLabel: "Recovery code", placeholder: "" },
    { tag: "input", type: "text", name: "pin", id: "p", autocomplete: "", ariaLabel: "", placeholder: "" },
    { tag: "textarea", type: "", name: "seed_phrase", id: "s", autocomplete: "", ariaLabel: "", placeholder: "" },
  ]) {
    assert.equal(isSensitiveFieldMeta(blocked), true, `expected blocked: ${JSON.stringify(blocked)}`);
  }
});

test("Row 2520: TabFormDraftRegistry filters secrets, bounds sizes, tracks reloads/navigations, and purges on redact/sign_out_site", () => {
  const reg = new TabFormDraftRegistry();
  const url = "https://mail.example.com/compose?id=7#frag";
  const changed = reg.observe("host-tab-1", url, [
    { tag: "input", type: "text", id: "subj", name: "subject", formIndex: 0, index: 0, defaultValue: "", value: "Half-written subject" },
    { tag: "textarea", type: "", id: "body", name: "body", formIndex: 0, index: 0, defaultValue: "", value: "Draft body text" },
    { tag: "input", type: "password", id: "pw", name: "password", formIndex: 0, index: 0, defaultValue: "", value: "hunter2" },
    { tag: "input", type: "text", id: "note", name: "note", formIndex: 0, index: 0, defaultValue: "", value: "contains vault-tok-42 inside" },
  ], { documentId: "doc-1", protectedValues: ["vault-tok-42"] });
  assert.equal(changed, true);

  const saved = reg.serialize("host-tab-1", "https://mail.example.com/compose?id=7", ["vault-tok-42"]);
  assert.equal(saved.url, "https://mail.example.com/compose?id=7");
  assert.equal(saved.fields.length, 2);
  assert.deepEqual(saved.fields.map(f => [f.id, f.value]), [
    ["subj", "Half-written subject"],
    ["body", "Draft body text"],
  ]);

  // Retroactive Vault protection strips newly protected values immediately.
  assert.equal(reg.redact(["Half-written subject"]), true);
  assert.deepEqual(reg.serialize("host-tab-1", url, ["Half-written subject"]).fields.map(f => f.id), ["body"]);

  // Restore into a fresh registry across restart.
  const restarted = new TabFormDraftRegistry();
  restarted.restoreTab("host-tab-1", { form_draft: reg.serialize("host-tab-1", url, ["Half-written subject"]) });
  assert.ok(restarted.pendingFor("host-tab-1"));
  // Transient about:blank during startup must NOT wipe the pending draft.
  restarted.noteLiveTab("host-tab-1", "about:blank", "doc-blank");
  assert.ok(restarted.pendingFor("host-tab-1"));
  assert.ok(restarted.serialize("host-tab-1", "https://mail.example.com/compose?id=7", []));
  // Mark restored on doc-2: stays persisted for a second crash on doc-2, but manual reload (doc-3) clears it.
  restarted.markRestored("host-tab-1", "doc-2");
  assert.equal(restarted.pendingFor("host-tab-1"), null);
  assert.ok(restarted.serialize("host-tab-1", url, []));
  restarted.noteLiveTab("host-tab-1", url, "doc-3");
  assert.equal(restarted.serialize("host-tab-1", url, []), null, "manual reload clears applied draft");

  // Sign-out clears matching site and subdomains only.
  reg.observe("host-tab-2", "https://other.org/form", [
    { tag: "textarea", type: "", id: "t", name: "t", formIndex: -1, index: 0, defaultValue: "", value: "keep me" },
  ], { documentId: "doc-o", protectedValues: [] });
  assert.equal(reg.clearSite("example.com"), true);
  assert.equal(reg.serialize("host-tab-1", url, []), null);
  assert.equal(reg.serialize("host-tab-2", "https://other.org/form", []).fields[0].value, "keep me");

  // Bounds enforcement: caps field count and total bytes.
  const many = Array.from({ length: FORM_DRAFT_FIELD_LIMIT + 10 }, (_, i) => ({
    tag: "textarea", type: "", id: `f${i}`, name: `f${i}`, formIndex: -1, index: i, defaultValue: "", value: "x".repeat(FORM_DRAFT_VALUE_LIMIT + 50),
  }));
  reg.observe("host-tab-3", "https://other.org/big", many, { documentId: "doc-b", protectedValues: [] });
  const bounded = reg.serialize("host-tab-3", "https://other.org/big", []);
  assert.ok(bounded.fields.length <= FORM_DRAFT_FIELD_LIMIT);
  const totalLen = bounded.fields.reduce((n, f) => n + f.value.length + f.defaultValue.length, 0);
  assert.ok(totalLen <= FORM_DRAFT_TOTAL_BYTES, `totalLen ${totalLen} <= ${FORM_DRAFT_TOTAL_BYTES}`);
});

test("Row 2520: partial restore keeps unmatched fields pending until they mount and drops only missing fields on exhaustion", () => {
  const reg = new TabFormDraftRegistry();
  const url = "https://mail.example.com/compose";
  const fields = [
    { tag: "input", type: "text", id: "subject", name: "subject", formIndex: 0, index: 0, defaultValue: "", value: "Async subject" },
    { tag: "textarea", type: "", id: "lateBody", name: "lateBody", formIndex: 0, index: 0, defaultValue: "", value: "Mounted later" },
  ];
  assert.equal(reg.restoreTab("host-tab-1", { form_draft: { url, fields } }), true);
  assert.deepEqual(reg.pendingFor("host-tab-1").indices, [0, 1]);

  // First pass matches only field 0 (subject); field 1 stays pending and serialize still keeps both fields.
  assert.equal(reg.markFieldsRestored("host-tab-1", [0], "doc-1"), false);
  assert.deepEqual(reg.pendingFor("host-tab-1").fields.map(f => f.id), ["lateBody"]);
  assert.deepEqual(reg.pendingFor("host-tab-1").indices, [1]);
  assert.deepEqual(reg.serialize("host-tab-1", url, []).fields.map(f => f.id), ["subject", "lateBody"]);

  // Second pass matches field 1 (lateBody); pending queue empties cleanly.
  assert.equal(reg.markFieldsRestored("host-tab-1", [1], "doc-1"), true);
  assert.equal(reg.pendingFor("host-tab-1"), null);
  assert.deepEqual(reg.serialize("host-tab-1", url, []).fields.map(f => f.id), ["subject", "lateBody"]);

  // Observing live DOM while field 1 is still pending updates/clears field 0 without losing pending field 1.
  const regMid = new TabFormDraftRegistry();
  regMid.restoreTab("host-tab-mid", { form_draft: { url, fields } });
  regMid.markFieldsRestored("host-tab-mid", [0], "doc-m");
  regMid.observe("host-tab-mid", url, [], { documentId: "doc-m", protectedValues: [] });
  assert.deepEqual(regMid.serialize("host-tab-mid", url, []).fields.map(f => f.id), ["lateBody"]);
  assert.deepEqual(regMid.pendingFor("host-tab-mid").fields.map(f => f.id), ["lateBody"]);

  // If a late field never mounts and retry budget ends, clearPendingRestore keeps only matched fields.
  const reg2 = new TabFormDraftRegistry();
  reg2.restoreTab("host-tab-2", { form_draft: { url, fields } });
  reg2.markFieldsRestored("host-tab-2", [0], "doc-2");
  reg2.clearPendingRestore("host-tab-2");
  assert.equal(reg2.pendingFor("host-tab-2"), null);
  assert.deepEqual(reg2.serialize("host-tab-2", url, []).fields.map(f => f.id), ["subject"]);
});

test("Row 3068: TabScrollPositionRegistry persists non-zero reading place, preserves across explicit reload, redacts Vault URLs, and drops on address change or sign_out_site", () => {
  assert.equal(isTransientDraftPageUrl("about:blank"), true);
  assert.equal(isTransientDraftPageUrl("chrome-error://chromewebdata/"), true);
  assert.equal(isTransientDraftPageUrl("https://reading.example.com/a"), false);
  assert.equal(sanitizeScrollPosition({ x: 0, y: 0 }), null);
  assert.equal(sanitizeScrollPosition({ x: -5, y: 0 }), null);
  assert.deepEqual(sanitizeScrollPosition({ x: 12.4, y: 1800.6 }), { x: 12, y: 1801 });

  const reg = new TabScrollPositionRegistry();
  const url = "https://reading.example.com/article?id=9#sec2";
  assert.equal(reg.observe("host-tab-1", url, { x: 0, y: 1800 }, { protectedValues: ["tok-secret"] }), true);
  assert.deepEqual(reg.serialize("host-tab-1", "https://reading.example.com/article?id=9", ["tok-secret"]), {
    url: "https://reading.example.com/article?id=9",
    x: 0,
    y: 1800,
  });

  // Explicit reload on same URL keeps scroll position; chrome-error and about:blank also keep it.
  assert.equal(reg.noteLiveTab("host-tab-1", "https://reading.example.com/article?id=9"), false);
  assert.equal(reg.noteLiveTab("host-tab-1", "chrome-error://chromewebdata/"), false);
  assert.equal(reg.noteLiveTab("host-tab-1", "about:blank"), false);
  assert.deepEqual(reg.serialize("host-tab-1", url, []), { url: "https://reading.example.com/article?id=9", x: 0, y: 1800 });

  // Restore into fresh registry across restart.
  const restarted = new TabScrollPositionRegistry();
  assert.equal(restarted.restoreTab("host-tab-1", { scroll_position: reg.serialize("host-tab-1", url, []) }), true);
  assert.deepEqual(restarted.pendingFor("host-tab-1"), { url: "https://reading.example.com/article?id=9", x: 0, y: 1800 });
  // Navigating to a different address drops it.
  assert.equal(restarted.noteLiveTab("host-tab-1", "https://reading.example.com/other"), true);
  assert.equal(restarted.pendingFor("host-tab-1"), null);

  // Vault-protected URL is excluded & redacted; sign_out_site clears matching domain only.
  assert.equal(reg.observe("host-tab-secret", "https://reading.example.com/?k=vault-secret-9", { x: 0, y: 500 }, { protectedValues: ["vault-secret-9"] }), false);
  assert.equal(reg.observe("host-tab-2", "https://other.org/long", { x: 0, y: 900 }), true);
  assert.equal(reg.clearSite("example.com"), true);
  assert.equal(reg.serialize("host-tab-1", url, []), null);
  assert.deepEqual(reg.serialize("host-tab-2", "https://other.org/long", []), { url: "https://other.org/long", x: 0, y: 900 });

  // Scrolling back to top (0, 0) clears the saved entry.
  assert.equal(reg.observe("host-tab-2", "https://other.org/long", { x: 0, y: 0 }), true);
  assert.equal(reg.serialize("host-tab-2", "https://other.org/long", []), null);
});

test("Row 3068: document-start scroll restore script runs in isolated world, never touches history.scrollRestoration, applies at most one movement on multi-step growth and endless lists, and yields to user scroll", () => {
  const url = "https://reading.example.com/long";
  const makeEnv = ({ scrollHeight = 4000, readyState = "interactive", isIframe = false, onScroll = null } = {}) => {
    const winListeners = new Map();
    const docListeners = new Map();
    let scrollRestorationWrites = 0;
    const scrollCalls = [];
    const history = {
      _sr: "auto",
      get scrollRestoration() { return this._sr; },
      set scrollRestoration(v) { scrollRestorationWrites++; this._sr = v; },
    };
    const docEl = { scrollWidth: 1280, scrollHeight, clientWidth: 1280, clientHeight: 800, scrollLeft: 0, scrollTop: 0 };
    const win = {
      location: { href: url },
      history,
      innerWidth: 1280,
      innerHeight: 800,
      scrollX: 0,
      scrollY: 0,
      scrollTo(opts) {
        const left = typeof opts === "object" ? opts.left : opts;
        const top = typeof opts === "object" ? opts.top : arguments[1];
        const maxX = Math.max(0, docEl.scrollWidth - win.innerWidth);
        const maxY = Math.max(0, docEl.scrollHeight - win.innerHeight);
        win.scrollX = Math.min(maxX, Math.max(0, Math.round(left || 0)));
        win.scrollY = Math.min(maxY, Math.max(0, Math.round(top || 0)));
        docEl.scrollLeft = win.scrollX;
        docEl.scrollTop = win.scrollY;
        scrollCalls.push({ x: win.scrollX, y: win.scrollY });
        onScroll?.({ x: win.scrollX, y: win.scrollY, maxY, docEl });
      },
      addEventListener(type, fn) { (winListeners.get(type) ?? winListeners.set(type, new Set()).get(type)).add(fn); },
      removeEventListener(type, fn) { winListeners.get(type)?.delete(fn); },
      dispatch(type, ev = {}) { for (const fn of [...(winListeners.get(type) ?? [])]) fn({ type, ...ev }); },
    };
    win.window = win;
    win.top = isIframe ? {} : win;
    const document = {
      readyState,
      scrollingElement: docEl,
      documentElement: docEl,
      body: docEl,
      addEventListener(type, fn) { (docListeners.get(type) ?? docListeners.set(type, new Set()).get(type)).add(fn); },
      removeEventListener(type, fn) { docListeners.get(type)?.delete(fn); },
      dispatch(type) { for (const fn of [...(docListeners.get(type) ?? [])]) fn({ type }); },
    };
    let resizeCb = null;
    class FakeResizeObserver {
      constructor(cb) { resizeCb = cb; }
      observe() {}
      disconnect() { resizeCb = null; }
    }
    const ctx = vm.createContext({
      window: win,
      document,
      location: win.location,
      URL,
      ResizeObserver: FakeResizeObserver,
      setTimeout,
      clearTimeout,
    });
    ctx.globalThis = ctx;
    return { ctx, win, document, docEl, scrollCalls, getScrollRestorationWrites: () => scrollRestorationWrites, triggerResize: () => resizeCb?.() };
  };

  // 1. Multi-step growing page (800 -> 1400 -> 2000 -> 4000px): ZERO intermediate jumps, ONE single movement to 1800px; history.scrollRestoration untouched!
  const env1 = makeEnv({ scrollHeight: 800, readyState: "interactive" });
  vm.runInContext(buildScrollRestoreDocumentScript({ url, x: 0, y: 1800 }), env1.ctx);
  assert.equal(env1.scrollCalls.length, 0, "must not scroll while height is below target");
  env1.docEl.scrollHeight = 1400;
  env1.triggerResize();
  assert.equal(env1.scrollCalls.length, 0, "must not jump to 600px on intermediate step 1");
  env1.docEl.scrollHeight = 2000;
  env1.triggerResize();
  assert.equal(env1.scrollCalls.length, 0, "must not jump to 1200px on intermediate step 2");
  env1.docEl.scrollHeight = 4000;
  env1.triggerResize();
  assert.deepEqual(env1.scrollCalls, [{ x: 0, y: 1800 }], "must apply exactly ONE scroll movement directly to 1800px");
  assert.equal(env1.getScrollRestorationWrites(), 0, "must never write history.scrollRestoration");
  const probe1 = vm.runInContext(buildRestoreScrollPositionExpression({ url, x: 0, y: 1800 }), env1.ctx);
  assert.equal(probe1.status, "applied");

  // 2. Endless list (starts at 1500px / maxY=700, target=3000; scrolling near bottom appends more pages):
  // goes as far as the page is long ONCE and stops — NEVER chains page after page!
  let appendedPages = 0;
  const envEndless = makeEnv({
    scrollHeight: 1500,
    readyState: "complete",
    onScroll: ({ y, maxY, docEl }) => {
      if (y >= maxY - 50) {
        appendedPages++;
        docEl.scrollHeight += 1500;
      }
    },
  });
  vm.runInContext(buildScrollRestoreDocumentScript({ url, x: 0, y: 3000 }), envEndless.ctx);
  assert.equal(envEndless.scrollCalls.length, 0, "does not prematurely scroll mid-load");
  // Once settled, allowClamp=true scrolls ONCE to maxY=700 and stops, even though Page 2 appended!
  const clamped = vm.runInContext(buildRestoreScrollPositionExpression({ url, x: 0, y: 3000 }, { allowClamp: true }), envEndless.ctx);
  assert.equal(clamped.status, "applied");
  assert.equal(clamped.clamped, true);
  assert.deepEqual(envEndless.scrollCalls, [{ x: 0, y: 700 }], "endless list gets at most ONE scroll to initial bottom");
  envEndless.triggerResize();
  const afterAppend = vm.runInContext(buildRestoreScrollPositionExpression({ url, x: 0, y: 3000 }, { allowClamp: true }), envEndless.ctx);
  assert.equal(afterAppend.status, "applied");
  assert.equal(envEndless.scrollCalls.length, 1, "must NOT chase page 2 / page 3 on an endless list");
  assert.equal(appendedPages, 1, "must not trigger additional endless-list page fetches");

  // 3. Fallback path (no document-start script installed): growing -> applied, or clamped -> applied on follow-up probe (never self-cancels as user_scrolled!).
  const envFb = makeEnv({ scrollHeight: 1500, readyState: "complete" });
  const fbGrow = vm.runInContext(buildRestoreScrollPositionExpression({ url, x: 0, y: 3000 }, { allowClamp: false }), envFb.ctx);
  assert.equal(fbGrow.status, "growing");
  assert.equal(envFb.scrollCalls.length, 0);
  const fbClamp = vm.runInContext(buildRestoreScrollPositionExpression({ url, x: 0, y: 3000 }, { allowClamp: true }), envFb.ctx);
  assert.equal(fbClamp.status, "applied");
  assert.equal(fbClamp.y, 700);
  const fbFollowup = vm.runInContext(buildRestoreScrollPositionExpression({ url, x: 0, y: 3000 }, { allowClamp: true }), envFb.ctx);
  assert.equal(fbFollowup.status, "applied", "fallback follow-up probe must recognize its own clamped scroll instead of returning user_scrolled");

  // 4. Person already scrolled (wheel or scrollY moved away) -> cancels immediately and never yanks back!
  const env2 = makeEnv({ scrollHeight: 1400, readyState: "interactive" });
  vm.runInContext(buildScrollRestoreDocumentScript({ url, x: 0, y: 1800 }), env2.ctx);
  env2.win.dispatch("wheel");
  env2.docEl.scrollHeight = 4000;
  env2.win.scrollTo({ left: 0, top: 200 });
  env2.triggerResize();
  assert.equal(env2.win.scrollY, 200, "must never fight a person after wheel input");
  const probe2 = vm.runInContext(buildRestoreScrollPositionExpression({ url, x: 0, y: 1800 }), env2.ctx);
  assert.equal(probe2.status, "cancelled");

  // 5. Host-side cancel expression cancels in-page restore state cleanly.
  const env3 = makeEnv({ scrollHeight: 1400, readyState: "interactive" });
  vm.runInContext(buildScrollRestoreDocumentScript({ url, x: 0, y: 1800 }), env3.ctx);
  vm.runInContext(CANCEL_SCROLL_RESTORE_EXPRESSION, env3.ctx);
  env3.docEl.scrollHeight = 4000;
  env3.triggerResize();
  assert.equal(env3.win.scrollY, 0, "host cancel stops further automatic scroll restoration");

  // 6. Child iframe does not apply top-level scroll restore.
  const env4 = makeEnv({ scrollHeight: 4000, readyState: "complete", isIframe: true });
  vm.runInContext(buildScrollRestoreDocumentScript({ url, x: 0, y: 1800 }), env4.ctx);
  assert.equal(env4.win.scrollY, 0, "iframe must not inherit top-frame scroll restore");
});
