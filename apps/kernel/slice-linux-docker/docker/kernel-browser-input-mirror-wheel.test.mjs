// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3060 part 2: bounded, exact-distance coalesced asynchronous wheel dispatch
// for DOM-mirrored pages (ordering, teardown, and error reporting).
import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { inputHostTab } from "./kernel-browser-input.mjs";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";

function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function wheelFixture({ targetId = "t1", documentId = "doc1", onWheel } = {}) {
  let currentDoc = documentId;
  let open = true;
  const sent = [];
  const wheelAcks = [];
  const moveWaiters = new Set();
  const connection = {
    isOpen: () => open,
    send: (method, params) => {
      sent.push({ method, params });
      if (method === "Page.getFrameTree") {
        return Promise.resolve({ frameTree: { frame: { id: "f1", loaderId: currentDoc } } });
      }
      if (method === "Page.createIsolatedWorld") return Promise.resolve({ executionContextId: 7 });
      if (method === "Runtime.evaluate") return Promise.resolve({ result: { value: false } });
      if (method === "Page.getNavigationHistory") {
        return Promise.resolve({ currentIndex: 1, entries: [{ id: 1, url: "https://a.test" }, { id: 2, url: "https://b.test" }] });
      }
      if (method === "Target.getTargetInfo") {
        return Promise.resolve({ targetInfo: { targetId, url: "https://example.test", title: "Example" } });
      }
      if (method === "Input.dispatchMouseEvent" && params.type === "mouseWheel") {
        const ack = deferred();
        wheelAcks.push(ack);
        onWheel?.(wheelAcks.length);
        return ack.promise;
      }
      return Promise.resolve({});
    },
  };
  let frameEntry = { connection, sessionId: "s1", frame: { id: "f1", loaderId: currentDoc } };
  const browser = {
    currentPageFrame: tid => tid === targetId ? frameEntry : null,
    whenDocumentMoves: (tid, doc) => {
      const d = deferred();
      const entry = { tid, doc, resolve: d.resolve };
      moveWaiters.add(entry);
      return { promise: d.promise, cancel: () => moveWaiters.delete(entry) };
    },
    resolvePageTarget: async () => ({ connection, sessionId: "s1" }),
    inputCapture: { run: async (_c, _s, fn) => fn() },
  };
  const navigateTo = nextDoc => {
    currentDoc = nextDoc;
    frameEntry = { connection, sessionId: "s1", frame: { id: "f1", loaderId: currentDoc } };
    for (const w of [...moveWaiters]) {
      if (w.tid === targetId && w.doc !== nextDoc) {
        moveWaiters.delete(w);
        w.resolve();
      }
    }
  };
  const closeConnection = () => { open = false; };
  const tab = { target_id: targetId, document_id: documentId };
  return { browser, connection, tab, sent, wheelAcks, navigateTo, closeConnection };
}

test("Row 3060 part 2: caps unanswered wheel turns per tab and coalesces excess turns with exact distance", async () => {
  const { browser, tab, sent, wheelAcks } = wheelFixture();
  const mirrorScroll = (deltaY, deltaX = 0, x = 200, y = 300) => inputHostTab(
    browser,
    tab,
    { kind: "mirror", action: { kind: "scroll", node_id: "n1", x, y, delta_x: deltaX, delta_y: deltaY } },
    {
      asyncScroll: true,
      resolveMirror: async () => ({
        input: { kind: "scroll", x, y, delta_x: deltaX, delta_y: deltaY },
        fenced: true,
        guard: async () => {},
      }),
    },
  );

  // Send 10 rapid wheel turns at the same pointer position while Chrome has not acknowledged any yet.
  const deltas = [120, 120, 37, 83, 100, -20, 150, 50, 200, 60];
  const expectedTotalY = deltas.reduce((a, b) => a + b, 0);
  for (let i = 0; i < deltas.length; i++) {
    await mirrorScroll(deltas[i], i % 2 === 0 ? 5 : -2, 200, 300);
  }
  const expectedTotalX = deltas.reduce((acc, _d, i) => acc + (i % 2 === 0 ? 5 : -2), 0);

  const wheelEvents = () => sent.filter(e => e.method === "Input.dispatchMouseEvent" && e.params.type === "mouseWheel");
  // At most 2 unanswered wheel turns in-flight at once (no pile-up in Chrome's InputRouter).
  assert.equal(wheelEvents().length, 2, `expected at most 2 in-flight wheel turns, got ${wheelEvents().length}`);
  assert.deepEqual(wheelEvents().map(e => e.params.deltaY), [120, 120]);

  // Acknowledge both in-flight turns: the 8 coalesced turns drain as ONE single wheel turn.
  wheelAcks[0].resolve({});
  await new Promise(r => setImmediate(r));
  wheelAcks[1].resolve({});
  await new Promise(r => setImmediate(r));

  assert.equal(wheelEvents().length, 3, `expected 8 queued turns to coalesce into 1 dispatch, got ${wheelEvents().length} total`);
  assert.equal(wheelEvents().reduce((s, e) => s + e.params.deltaY, 0), expectedTotalY, "exact vertical distance preserved");
  assert.equal(wheelEvents().reduce((s, e) => s + e.params.deltaX, 0), expectedTotalX, "exact horizontal distance preserved");
  assert.equal(wheelEvents()[2].params.x, 200);
  assert.equal(wheelEvents()[2].params.y, 300);
  wheelAcks[2].resolve({});
  await new Promise(r => setImmediate(r));
});

test("Row 3060 part 2: distinct wheel positions keep separate ordered turns so earlier scroll stays on its target", async () => {
  const { browser, tab, sent, wheelAcks } = wheelFixture();
  const scrollAt = (x, y, deltaY) => inputHostTab(
    browser,
    tab,
    { kind: "scroll", x, y, delta_x: 0, delta_y: deltaY },
    { asyncScroll: true },
  );

  // Fill the 2 in-flight slots over pane A.
  await scrollAt(120, 200, 100);
  await scrollAt(120, 200, 100);
  // Queue 120 px over pane A (coalesced 70 + 50), then move pointer to pane B and queue 90 px (40 + 50).
  await scrollAt(120, 200, 70);
  await scrollAt(120, 200, 50);
  await scrollAt(840, 420, 40);
  await scrollAt(840, 420, 50);

  const wheelEvents = () => sent.filter(e => e.method === "Input.dispatchMouseEvent" && e.params.type === "mouseWheel");
  assert.equal(wheelEvents().length, 2);

  while (wheelAcks.length > 0) {
    wheelAcks.shift().resolve({});
    await new Promise(r => setImmediate(r));
  }

  assert.deepEqual(
    wheelEvents().map(e => [e.params.x, e.params.y, e.params.deltaY]),
    [
      [120, 200, 100],
      [120, 200, 100],
      [120, 200, 120],
      [840, 420, 90],
    ],
    "pane A keeps its 120 px turn and pane B receives its own 90 px turn in order",
  );
});

test("Row 3060 part 2: coalescing splits bursts exceeding 10000 px without shortening or losing distance", async () => {
  const { browser, tab, sent, wheelAcks } = wheelFixture();
  const scroll = deltaY => inputHostTab(browser, tab, { kind: "scroll", x: 100, y: 100, delta_x: 0, delta_y: deltaY }, { asyncScroll: true });

  await scroll(100);
  await scroll(100);
  // Queue 15000 px across three turns while Chrome is busy.
  await scroll(6000);
  await scroll(6000);
  await scroll(3000);

  const wheelEvents = () => sent.filter(e => e.method === "Input.dispatchMouseEvent" && e.params.type === "mouseWheel");
  assert.equal(wheelEvents().length, 2);

  while (wheelAcks.length > 0) {
    const next = wheelAcks.shift();
    next.resolve({});
    await new Promise(r => setImmediate(r));
  }
  assert.equal(wheelEvents().reduce((s, e) => s + e.params.deltaY, 0), 15200, "zero pixels shortened or dropped");
  for (const e of wheelEvents()) {
    assert.ok(Math.abs(e.params.deltaY) <= 10000, `single dispatch stayed within schema bound: ${e.params.deltaY}`);
  }
});

test("Row 3060 part 2: click, key, and drag flush coalesced wheel turns before dispatching in order", async () => {
  for (const action of [
    { label: "click", input: { kind: "click", x: 50, y: 60 }, expectedTail: ["mousePressed", "mouseReleased"] },
    {
      label: "mirror_click",
      input: { kind: "mirror", action: { kind: "click", node_id: "n2", x: 50, y: 60 } },
      resolveMirror: async () => ({ input: { kind: "click", x: 50, y: 60 }, fenced: true, guard: async () => {} }),
      expectedTail: ["mousePressed", "mouseReleased"],
    },
    { label: "key", input: { kind: "key", key: "Enter" }, expectedTail: ["keyDown", "keyUp"] },
    { label: "drag", input: { kind: "drag", x: 10, y: 20, to_x: 80, to_y: 90 }, expectedTail: ["mousePressed", "mouseMoved", "mouseReleased"] },
  ]) {
    const { browser, tab, sent, wheelAcks } = wheelFixture();
    await inputHostTab(browser, tab, { kind: "scroll", x: 50, y: 60, delta_x: 0, delta_y: 120 }, { asyncScroll: true });
    await inputHostTab(browser, tab, { kind: "scroll", x: 50, y: 60, delta_x: 0, delta_y: 120 }, { asyncScroll: true });
    await inputHostTab(browser, tab, { kind: "scroll", x: 50, y: 60, delta_x: 0, delta_y: 80 }, { asyncScroll: true });
    await inputHostTab(browser, tab, { kind: "scroll", x: 50, y: 60, delta_x: 0, delta_y: 40 }, { asyncScroll: true });

    // Only 2 wheel events sent so far; 120 px coalesced pending.
    assert.equal(sent.filter(e => e.params?.type === "mouseWheel").length, 2, action.label);

    // Send barrier input while wheel1 & wheel2 ACKs are still pending (also verify nativeClick/nativeKey do not overtake CDP wheel).
    let nativeCalled = 0;
    await inputHostTab(browser, tab, action.input, {
      ...(action.resolveMirror ? { resolveMirror: action.resolveMirror } : {}),
      nativeClick: () => { nativeCalled++; return true; },
      nativeKey: () => { nativeCalled++; return true; },
    });
    assert.equal(nativeCalled, 0, `${action.label}: native XTest must not overtake in-flight CDP wheel`);

    const types = sent.filter(e => e.method.startsWith("Input.")).map(e => e.params.type);
    const wheelIndices = types.map((t, i) => t === "mouseWheel" ? i : -1).filter(i => i >= 0);
    assert.equal(wheelIndices.length, 3, `${action.label}: coalesced wheel turn flushed`);
    const firstNonWheel = types.findIndex(t => t !== "mouseWheel");
    assert.ok(firstNonWheel > wheelIndices.at(-1), `${action.label}: barrier arrived strictly after all wheel turns (${JSON.stringify(types)})`);
    assert.equal(
      sent.filter(e => e.params?.type === "mouseWheel").reduce((s, e) => s + e.params.deltaY, 0),
      360,
      `${action.label}: full wheel distance delivered before barrier`,
    );
    for (const tailType of action.expectedTail) assert.ok(types.includes(tailType), `${action.label}: ${tailType}`);

    for (const ack of wheelAcks) ack.resolve({});
    await new Promise(r => setImmediate(r));
  }
});

test("Row 3060 part 2: leaving, navigating, or closing a page drops queued wheel turns", async () => {
  // Case 1: document navigates while coalesced turns are pending.
  {
    const { browser, tab, sent, wheelAcks, navigateTo } = wheelFixture();
    await inputHostTab(browser, tab, { kind: "scroll", x: 10, y: 10, delta_x: 0, delta_y: 120 }, { asyncScroll: true });
    await inputHostTab(browser, tab, { kind: "scroll", x: 10, y: 10, delta_x: 0, delta_y: 120 }, { asyncScroll: true });
    await inputHostTab(browser, tab, { kind: "scroll", x: 10, y: 10, delta_x: 0, delta_y: 500 }, { asyncScroll: true });

    navigateTo("doc2");
    wheelAcks[0].resolve({});
    wheelAcks[1].resolve({});
    await new Promise(r => setImmediate(r));

    const wheels = sent.filter(e => e.params?.type === "mouseWheel");
    assert.equal(wheels.length, 2, "navigated document must not receive queued wheel turns from previous page");
  }

  // Case 2: tab closes (isDocumentCurrent returns false / connection closes) while coalesced turns are pending.
  {
    const { browser, tab, sent, wheelAcks, closeConnection } = wheelFixture();
    let tabOpen = true;
    const opts = { asyncScroll: true, isDocumentCurrent: () => tabOpen };
    await inputHostTab(browser, tab, { kind: "scroll", x: 10, y: 10, delta_x: 0, delta_y: 120 }, opts);
    await inputHostTab(browser, tab, { kind: "scroll", x: 10, y: 10, delta_x: 0, delta_y: 120 }, opts);
    await inputHostTab(browser, tab, { kind: "scroll", x: 10, y: 10, delta_x: 0, delta_y: 400 }, opts);

    tabOpen = false;
    closeConnection();
    wheelAcks[0].resolve({});
    wheelAcks[1].resolve({});
    await new Promise(r => setImmediate(r));

    assert.equal(sent.filter(e => e.params?.type === "mouseWheel").length, 2, "closed tab must drop queued wheel turns");
  }

  // Case 3: BrowserBack drops queued wheel turns instead of flushing them to the leaving page.
  {
    const { browser, tab, sent, wheelAcks } = wheelFixture();
    await inputHostTab(browser, tab, { kind: "scroll", x: 10, y: 10, delta_x: 0, delta_y: 120 }, { asyncScroll: true });
    await inputHostTab(browser, tab, { kind: "scroll", x: 10, y: 10, delta_x: 0, delta_y: 120 }, { asyncScroll: true });
    await inputHostTab(browser, tab, { kind: "scroll", x: 10, y: 10, delta_x: 0, delta_y: 300 }, { asyncScroll: true });

    await inputHostTab(browser, tab, { kind: "key", key: "BrowserBack" });
    wheelAcks[0].resolve({});
    wheelAcks[1].resolve({});
    await new Promise(r => setImmediate(r));

    assert.equal(sent.filter(e => e.params?.type === "mouseWheel").length, 2, "BrowserBack drops pending wheel turns");
  }
});

test("Row 3060 part 2: rejected wheel CDP acknowledgement is noted rather than swallowed", async () => {
  const { browser, tab, sent, wheelAcks } = wheelFixture();
  const noted = [];
  const opts = { asyncScroll: true, onWheelError: (err, info) => noted.push({ err, info }) };

  await inputHostTab(browser, tab, { kind: "scroll", x: 10, y: 20, delta_x: 0, delta_y: 120 }, opts);
  await inputHostTab(browser, tab, { kind: "scroll", x: 10, y: 20, delta_x: 0, delta_y: 120 }, opts);
  await inputHostTab(browser, tab, { kind: "scroll", x: 10, y: 20, delta_x: 0, delta_y: 240 }, opts);

  const boom = Object.assign(new Error("Input.dispatchMouseEvent failed"), { code: "browser_cdp_timeout" });
  wheelAcks[0].reject(boom);
  await new Promise(r => setImmediate(r));

  assert.equal(noted.length, 1, "wheel ACK error must be reported via onWheelError");
  assert.equal(noted[0].err, boom);
  assert.equal(noted[0].info.target_id, "t1");
  assert.equal(noted[0].info.document_id, "doc1");

  // Because inFlight decremented after error on a live document, the coalesced turn still drains cleanly.
  assert.equal(sent.filter(e => e.params?.type === "mouseWheel").length, 3);
  wheelAcks[1].resolve({});
  wheelAcks[2].resolve({});
  await new Promise(r => setImmediate(r));
});

test("Row 3060 part 2: KernelBrowserHost enables bounded async wheel on DOM-mirrored viewer scrolls and notes ack errors", async () => {
  const root = mkdtempSync(join(tmpdir(), "chariox-mirror-wheel-"));
  const agentDispatch = deferred();
  const { browser, connection, sent, wheelAcks } = wheelFixture({
    targetId: "target-m", documentId: "doc-m",
    onWheel: count => { if (count === 6) agentDispatch.resolve(); },
  });
  browser.connection = connection;
  const host = new KernelBrowserHost(root, {
    chromium: { stop: async () => {}, desktop: null, child: { exitCode: null, signalCode: null }, connection },
  });
  try {
    const hostTab = { tab_id: "tab-m", target_id: "target-m", document_id: "doc-m", url: "https://example.test", title: "Example" };
    host.browser = browser;
    host.generation = 1;
    host.tabs.set("tab-m", hostTab);
    host.activeTarget = "target-m";
    host.tabGroups = { cachedActive: () => "target-m" };
    host.layouts.set("tab-m", { width: 1280, height: 800 });
    host.observedDocuments.set("viewer-1", new Map([["tab-m", "doc-m"]]));
    host.mirror.streams.set("sub-1", { tab_id: "tab-m", scope: "viewer-1", navigationPreview: false });
    host.mirror.resolveInput = async (_tab, input) => ({
      input: { kind: "scroll", x: input.action.x, y: input.action.y, delta_x: input.action.delta_x, delta_y: input.action.delta_y },
      fenced: true,
      guard: async () => {},
    });
    const timings = [];
    host.timing = (stage) => { timings.push(stage); };
    host.timing.event = () => {};
    host.reconcile = async () => host.tabState();

    const cmd = (deltaY) => ({
      op: "input",
      generation: 1,
      tab_id: "tab-m",
      document_id: "doc-m",
      observed_by: "viewer-1",
      input: { kind: "mirror", sequence: 1, document_id: "doc-m", action: { kind: "scroll", node_id: "n1", x: 100, y: 100, delta_x: 0, delta_y: deltaY } },
    });

    const within = (promise, ms) => Promise.race([
      promise,
      new Promise((_r, rej) => setTimeout(() => rej(new Error(`timed out after ${ms}ms waiting for mirror wheel`)), ms)),
    ]);

    // All 3 mirrored viewer wheel commands return immediately without waiting for Chrome's slow wheel ACK.
    await within(host.requestNow(cmd(120)), 100);
    await within(host.requestNow(cmd(120)), 100);
    await within(host.requestNow(cmd(180)), 100);

    assert.equal(sent.filter(e => e.params?.type === "mouseWheel").length, 2, "KernelBrowserHost caps in-flight mirror wheels at 2");

    // Rejecting an in-flight wheel ACK is recorded in host.timing (not swallowed).
    wheelAcks[0].reject(Object.assign(new Error("Input.dispatchMouseEvent failed"), { code: "browser_cdp_timeout" }));
    await new Promise(r => setImmediate(r));
    assert.ok(timings.some(s => s.startsWith("wheel_ack_error")), `expected wheel_ack_error timing, got ${JSON.stringify(timings)}`);

    // Drain remaining ACKs.
    wheelAcks[1].resolve({});
    wheelAcks[2].resolve({});
    await new Promise(r => setImmediate(r));
    assert.equal(sent.filter(e => e.params?.type === "mouseWheel").reduce((s, e) => s + e.params.deltaY, 0), 420);

    // Committed navigation drops pending coalesced turns cleanly via host.noteCommittedDocument.
    await within(host.requestNow(cmd(100)), 100);
    await within(host.requestNow(cmd(100)), 100);
    await within(host.requestNow(cmd(300)), 100);
    host.noteCommittedDocument("target-m", "doc-m-2", "https://example.test/next");
    wheelAcks[3].resolve({});
    wheelAcks[4].resolve({});
    await new Promise(r => setImmediate(r));
    assert.equal(sent.filter(e => e.params?.type === "mouseWheel").length, 5, "navigation commit drops queued wheel turns");

    // Agent scroll on a tab still awaits Chrome's ACK synchronously.
    host.tabs.set("tab-m", { ...hostTab, document_id: "doc-m" });
    let agentDone = false;
    const agentPromise = host.requestNow({
      op: "input",
      generation: 1,
      tab_id: "tab-m",
      document_id: "doc-m",
      observed_by: "agent-1",
      _agent_input: true,
      input: { kind: "scroll", x: 100, y: 100, delta_x: 0, delta_y: 120 },
    }).then(() => { agentDone = true; });
    // A navigation can still be writing tab state when the next input arrives.
    await within(Promise.race([agentDispatch.promise, agentPromise]), 1000);
    await new Promise(r => setImmediate(r));
    assert.equal(agentDone, false, "agent scroll must still await CDP acknowledgement");
    wheelAcks[5].resolve({});
    await agentPromise;
    assert.equal(agentDone, true);
  } finally {
    host.busyInputs?.stop?.();
    rmSync(root, { recursive: true, force: true });
  }
});
