import assert from "node:assert/strict";
import test from "node:test";

import {
  BrowserCompatibilityError,
  navigateBrowser,
  waitForBrowserState,
} from "./browser-controller-compatibility.mjs";

test("legacy navigation stays document-bound and returns the new loader identity", async () => {
  const calls = [];
  const connection = {
    send: async (method, params, sessionId) => {
      calls.push({ method, params, sessionId });
      if (method === "Page.getFrameTree") {
        return { frameTree: { frame: { loaderId: "loader-a" } } };
      }
      return { loaderId: "loader-b" };
    },
  };

  const result = await navigateBrowser({
    connection,
    sessionId: "session-a",
    targetId: "target-a",
    documentId: "loader-a",
    url: "https://example.test/settings",
  });

  assert.deepEqual(result, {
    target_id: "target-a",
    document_id: "loader-b",
    url: "https://example.test/settings",
  });
  assert.deepEqual(calls[1], {
    method: "Page.navigate",
    params: { url: "https://example.test/settings" },
    sessionId: "session-a",
  });
});

test("legacy selector and idle waits poll the same persistent document", async () => {
  let now = 0;
  const evaluations = [];
  const values = [false, true, true];
  const connection = {
    send: async (method, params) => {
      if (method === "Page.getFrameTree") {
        return { frameTree: { frame: { loaderId: "loader-a" } } };
      }
      evaluations.push(params.expression);
      return { result: { value: values.shift() } };
    },
  };
  const common = {
    connection,
    sessionId: "session-a",
    targetId: "target-a",
    documentId: "loader-a",
    timeoutMs: 500,
    now: () => now,
    sleep: async (milliseconds) => {
      now += milliseconds;
    },
  };

  const selector = await waitForBrowserState({
    ...common,
    kind: "selector",
    selector: "#settings",
  });
  const idle = await waitForBrowserState({ ...common, kind: "idle" });

  assert.equal(selector.kind, "selector");
  assert.equal(selector.elapsed_ms, 50);
  assert.equal(idle.kind, "idle");
  assert.match(evaluations[0], /#settings/);
  assert.equal(evaluations.at(-1), "document.readyState === 'complete'");
});

test("legacy compatibility calls reject unsafe inputs and stale documents", async () => {
  const connection = {
    send: async () => ({ frameTree: { frame: { loaderId: "loader-new" } } }),
  };

  await assert.rejects(
    navigateBrowser({
      connection,
      sessionId: "session-a",
      targetId: "target-a",
      documentId: "loader-a",
      url: "file:///etc/passwd",
    }),
    (error) => error instanceof BrowserCompatibilityError && error.code === "browser_navigation_invalid",
  );
  await assert.rejects(
    waitForBrowserState({
      connection,
      sessionId: "session-a",
      targetId: "target-a",
      documentId: "loader-a",
      kind: "idle",
      timeoutMs: 500,
    }),
    (error) => error instanceof BrowserCompatibilityError && error.code === "stale_document_reference",
  );
});

test('MP-08/MP-10 Content-Disposition navigation starts a download and keeps the observed document', async () => {
  const connection={send:async method=>method==='Page.getFrameTree'?{frameTree:{frame:{loaderId:'current'}}}:{isDownload:true,errorText:'net::ERR_ABORTED'}};
  const result=await navigateBrowser({connection,sessionId:'s',targetId:'t',documentId:'current',url:'https://example.test/report'});
  assert.equal(result.download_started,true); assert.equal(result.document_id,'current');
});

test('a failed load that Chrome shows as an error page is the page now; an aborted load stays a failure', async () => {
  const connection = (committed) => {
    let navigated = false;
    return { send: async (method) => {
      if (method === 'Page.navigate') { navigated = true; return { loaderId: 'next', errorText: 'net::ERR_HTTP_RESPONSE_CODE_FAILURE' }; }
      return { frameTree: { frame: navigated ? committed : { loaderId: 'current' } } };
    } };
  };
  const navigate = (committed) => navigateBrowser({ connection: connection(committed), sessionId: 's', targetId: 't', documentId: 'current', url: 'https://example.test/status/500' });
  const page = await navigate({ loaderId: 'next', url: 'chrome-error://chromewebdata/', unreachableUrl: 'https://example.test/status/500' });
  assert.deepEqual(page, { target_id: 't', document_id: 'next', url: 'https://example.test/status/500' });
  await assert.rejects(
    navigate({ loaderId: 'current', url: 'https://example.test/' }),
    (error) => error instanceof BrowserCompatibilityError && error.code === 'browser_navigation_failed',
  );
});

test("row 1219: navigateBrowser accepts about:blank and rejects other about URLs and credentials", async () => {
  const calls = [];
  const connection = {
    send: async (method, params, sessionId) => {
      calls.push({ method, params, sessionId });
      if (method === "Page.getFrameTree") {
        return { frameTree: { frame: { loaderId: "loader-a" } } };
      }
      return { loaderId: "loader-blank" };
    },
  };

  const blank = await navigateBrowser({
    connection,
    sessionId: "session-a",
    targetId: "target-a",
    documentId: "loader-a",
    url: "about:blank",
  });
  assert.deepEqual(blank, {
    target_id: "target-a",
    document_id: "loader-blank",
    url: "about:blank",
  });
  assert.deepEqual(calls[1], {
    method: "Page.navigate",
    params: { url: "about:blank" },
    sessionId: "session-a",
  });

  for (const invalid of ["about:settings", "about:blank#frag", "javascript:alert(1)", "https://user:pass@example.test/"]) {
    await assert.rejects(
      navigateBrowser({
        connection,
        sessionId: "session-a",
        targetId: "target-a",
        documentId: "loader-a",
        url: invalid,
      }),
      (error) => error instanceof BrowserCompatibilityError && error.code === "browser_navigation_invalid",
      `expected browser_navigation_invalid for ${invalid}`,
    );
  }
});

test("row 1449: browser.wait honors AbortSignal end-to-end and assertCurrentDocument rejects empty documentId", async () => {
  const { BrowserCdpClient } = await import("./browser-controller-cdp.mjs");
  const { handleBrowserControllerRequest } = await import("./browser-controller.mjs");

  // Empty/undefined documentId must never match missing loaderId.
  const emptyLoaderConn = {
    send: async () => ({ frameTree: { frame: {} } }),
  };
  await assert.rejects(
    waitForBrowserState({
      connection: emptyLoaderConn,
      sessionId: "session-a",
      targetId: "target-a",
      documentId: undefined,
      kind: "idle",
      timeoutMs: 200,
    }),
    (error) => error instanceof BrowserCompatibilityError && error.code === "stale_document_reference",
  );

  // Real BrowserCdpClient.wait + handleBrowserControllerRequest("browser.wait") must cancel promptly during polling sleep.
  const connection = {
    send: async (method) => {
      if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: "loader-a" } } };
      if (method === "Runtime.evaluate") return { result: { value: false } };
      throw new Error(`unexpected ${method}`);
    },
  };
  const client = new BrowserCdpClient({ cdpPort: 0 });
  client.resolvePageTarget = async () => ({ connection, sessionId: "session-a" });
  const abort = new AbortController();
  setTimeout(() => abort.abort(), 30);
  const started = Date.now();
  const response = await handleBrowserControllerRequest(
    {
      id: 1,
      method: "browser.wait",
      params: { target_id: "target-a", document_id: "loader-a", kind: "idle", timeout_ms: 5000 },
    },
    { browser: client, signal: abort.signal },
  );
  const elapsed = Date.now() - started;
  assert.equal(response.ok, false);
  assert.equal(response.error.code, "browser_action_cancelled");
  assert(elapsed < 1000, `cancelled browser.wait should settle promptly, took ${elapsed}ms`);
});
